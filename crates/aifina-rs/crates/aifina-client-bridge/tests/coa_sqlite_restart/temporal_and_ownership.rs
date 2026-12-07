//! SQLite native host checks for bitemporal July-1 profile splitting (June posting preserved),
//! `bookScope` mismatch rejection on supersede, base currency mismatch rejection, and
//! extra-dimension ownership enforcement (`ITEM` / `WAREHOUSE`).

use aifina_client_bridge::api::*;
use aifina_core::{CommandReceiptId, OrgId, PrefixedUlid, canonicalize_jcs_string};
use aifina_ledger::domain::coa::AccountVersion;
use serde_json::{Value, json};

use super::MGMT_JCS;

async fn send_cmd(
    init: &InitializedLocalCore,
    org: &OrgId,
    key: &str,
    idem: &str,
    body: &Value,
) -> Result<(String, bool), String> {
    let env = CommandEnvelopeDto {
        cmd_id: CommandReceiptId::generate().to_string(),
        idempotency_key: idem.to_owned(),
        org_id: org.to_string(),
        command_type: key.to_owned(),
        payload_jcs: canonicalize_jcs_string(body).map_err(|e| e.to_string())?,
        expected_version: None,
        actor_proof: None,
    };
    dispatch_command(&init.core, env)
        .await
        .map(|r| (r.cmd_receipt_id, r.idempotency_replayed))
        .map_err(|e| format!("{}: {}", e.code, e.detail))
}

async fn read_view(
    init: &InitializedLocalCore,
    key: &str,
    filters: &Value,
) -> Result<Value, String> {
    let raw = query_metadata(
        &init.core,
        key.to_owned(),
        canonicalize_jcs_string(filters).map_err(|e| e.to_string())?,
    )
    .await
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    serde_json::from_str::<Value>(&raw).map_err(|e| e.to_string())
}

pub(super) async fn seed_dim_targets(
    init: &InitializedLocalCore,
    org: &OrgId,
    itm: &PrefixedUlid,
    whs: &PrefixedUlid,
) -> Result<(), String> {
    for (kind, ext, id, idem) in [
        ("ITEM", "sku-sq-1", itm, "coa-sq-reg-itm-0001"),
        ("WAREHOUSE", "whs-sq-1", whs, "coa-sq-reg-whs-0001"),
    ] {
        send_cmd(
            init,
            org,
            "org.identity.register",
            idem,
            &json!({
                "id": PrefixedUlid::generate("lnk").map_err(|e| e.to_string())?,
                "externalSystem": "FLEXCRM",
                "entityKind": kind,
                "externalId": ext,
                "externalBigintId": null,
                "internalId": id,
                "validFrom": 1000,
                "validTo": null
            }),
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn exercise(
    init: &InitializedLocalCore,
    org: &OrgId,
    owned_itm: &PrefixedUlid,
    owned_whs: &PrefixedUlid,
    rsbu_51: &AccountVersion,
) -> Result<(), String> {
    // 1. Import changed MGMT profile v2 effective 2026-07-01; June posting must still validate!
    let mut v2: Value = serde_json::from_str(MGMT_JCS).map_err(|e| e.to_string())?;
    v2["profileVersion"] = json!(
        v2["profileVersion"]
            .as_i64()
            .ok_or("missing profile version")?
            + 1
    );
    if let Some(arr) = v2["accounts"].as_array_mut() {
        for acc in arr.iter_mut() {
            if acc["code"] == "M.VAT_REC" {
                acc["nameI18n"]["en"] = json!("Recoverable VAT (H2 Policy)");
            }
        }
    }
    let v2_jcs = canonicalize_jcs_string(&v2).map_err(|e| e.to_string())?;
    send_cmd(
        init,
        org,
        "coa.profile.bootstrap",
        "coa-sq-boot-mgmt-v2-july",
        &json!({"profileJcs": v2_jcs, "currency": "USD", "effectiveOn": "2026-07-01"}),
    )
    .await?;

    let known_after = 4_000_000_000_000_i64;
    let june_v: AccountVersion = serde_json::from_value(
        read_view(
            init,
            "coa.account.as_of",
            &json!({"bookScope": "MGMT", "code": "M.VAT_REC", "slice": {"validOn": "2026-06-15", "knownAtMs": known_after}}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(june_v.valid.valid_from.to_string(), "2026-01-01");
    assert_eq!(
        june_v.valid.valid_to.map(|d| d.to_string()).as_deref(),
        Some("2026-07-01")
    );
    assert!(june_v.name_i18n_jcs.contains("Recoverable VAT"));
    assert!(!june_v.name_i18n_jcs.contains("H2 Policy"));

    let july_v: AccountVersion = serde_json::from_value(
        read_view(
            init,
            "coa.account.as_of",
            &json!({"bookScope": "MGMT", "code": "M.VAT_REC", "slice": {"validOn": "2026-07-15", "knownAtMs": known_after}}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(july_v.valid.valid_from.to_string(), "2026-07-01");
    assert!(july_v.valid.valid_to.is_none());
    assert!(july_v.name_i18n_jcs.contains("H2 Policy"));

    // June posting validated AFTER the July 1 import MUST succeed against the June slice!
    send_cmd(
        init,
        org,
        "coa.entry.validate",
        "coa-sq-june-post-after-july",
        &json!({
            "bookCode": "MGMT",
            "occurredOn": "2026-06-15",
            "legs": [
                {"accountVersionId": june_v.id, "side": "debit", "amount": {"currency":"USD","minor":"500"}, "baseAmount": {"currency":"USD","minor":"500"}},
                {"accountVersionId": june_v.id, "side": "credit", "amount": {"currency":"USD","minor":"500"}, "baseAmount": {"currency":"USD","minor":"500"}}
            ]
        }),
    )
    .await?;

    // 2. Mismatched bookScope on supersede (MGMT for RSBU account 51) MUST fail!
    let bad_scope = send_cmd(
        init,
        org,
        "coa.account.version.supersede",
        "coa-sq-bad-scope-sup-0001",
        &json!({
            "accountId": rsbu_51.account_id,
            "previousVersionId": rsbu_51.id,
            "code": rsbu_51.code,
            "bookScope": "MGMT",
            "nameI18n": {"en": "Spoofed MGMT"},
            "parentPath": rsbu_51.parent_path,
            "accountClass": "balance",
            "accountKind": "active",
            "isPostable": true,
            "fxRevalMode": "none",
            "deferredTaxCategory": "excluded",
            "valid": {"validFrom": "2026-01-01", "validTo": null}
        }),
    )
    .await
    .err()
    .ok_or("expected book_scope_mismatch on supersede")?;
    assert!(
        bad_scope.contains("aifina.ledger.book_scope_mismatch"),
        "{bad_scope}"
    );

    // 3. Mixed base currencies (100 USD debit vs 100 EUR credit) MUST fail!
    let mixed_ccy = send_cmd(
        init,
        org,
        "coa.entry.validate",
        "coa-sq-mixed-base-ccy-0001",
        &json!({
            "bookCode": "MGMT",
            "occurredOn": "2026-07-15",
            "legs": [
                {"accountVersionId": july_v.id, "side": "debit", "amount": {"currency":"USD","minor":"100"}, "baseAmount": {"currency":"USD","minor":"100"}},
                {"accountVersionId": july_v.id, "side": "credit", "amount": {"currency":"EUR","minor":"100"}, "baseAmount": {"currency":"EUR","minor":"100"}}
            ]
        }),
    )
    .await
    .err()
    .ok_or("expected base_currency_mismatch")?;
    assert!(
        mixed_ccy.contains("aifina.ledger.base_currency_mismatch"),
        "{mixed_ccy}"
    );

    // 4. Foreign / unowned extra dimension ITEM rejected on BOTH intern and entry validation!
    let foreign_itm = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let foreign_intern = send_cmd(
        init,
        org,
        "coa.dimension_set.intern",
        "coa-sq-foreign-item-intern",
        &json!({"dimensions": [{"dimTypeCode": "ITEM", "targetUlid": foreign_itm}]}),
    )
    .await
    .err()
    .ok_or("expected foreign ITEM rejection on intern")?;
    assert!(
        foreign_intern.contains("ERR_FOREIGN_DIMENSION_TARGET"),
        "{foreign_intern}"
    );

    let inv_v: AccountVersion = serde_json::from_value(
        read_view(
            init,
            "coa.account.as_of",
            &json!({"bookScope": "MGMT", "code": "M.INV", "slice": {"validOn": "2026-07-15", "knownAtMs": known_after}}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    let foreign_entry = send_cmd(
        init,
        org,
        "coa.entry.validate",
        "coa-sq-foreign-item-entry",
        &json!({
            "bookCode": "MGMT",
            "occurredOn": "2026-07-15",
            "legs": [
                {"accountVersionId": inv_v.id, "side": "debit", "amount": {"currency":"USD","minor":"200"}, "baseAmount": {"currency":"USD","minor":"200"}, "extraDims": {"ITEM": foreign_itm, "WAREHOUSE": owned_whs}},
                {"accountVersionId": july_v.id, "side": "credit", "amount": {"currency":"USD","minor":"200"}, "baseAmount": {"currency":"USD","minor":"200"}}
            ]
        }),
    )
    .await
    .err()
    .ok_or("expected foreign ITEM rejection on entry validate")?;
    assert!(
        foreign_entry.contains("ERR_FOREIGN_DIMENSION_TARGET"),
        "{foreign_entry}"
    );

    // Owned ITEM + WAREHOUSE succeeds!
    send_cmd(
        init,
        org,
        "coa.entry.validate",
        "coa-sq-owned-item-entry",
        &json!({
            "bookCode": "MGMT",
            "occurredOn": "2026-07-15",
            "legs": [
                {"accountVersionId": inv_v.id, "side": "debit", "amount": {"currency":"USD","minor":"200"}, "baseAmount": {"currency":"USD","minor":"200"}, "extraDims": {"ITEM": owned_itm, "WAREHOUSE": owned_whs}},
                {"accountVersionId": july_v.id, "side": "credit", "amount": {"currency":"USD","minor":"200"}, "baseAmount": {"currency":"USD","minor":"200"}}
            ]
        }),
    )
    .await?;
    Ok(())
}
