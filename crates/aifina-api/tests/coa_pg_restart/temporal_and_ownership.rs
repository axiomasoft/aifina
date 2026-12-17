//! PG 19 verification of July-1 bitemporal profile splitting (June posting preserved),
//! `bookScope` mismatch rejection on supersede, base currency mismatch rejection, wire `Money`
//! receipt format on `coa.entry.validate`, and cross-tenant extra-dimension ownership enforcement.

use aifina_core::{PrefixedUlid, TenantCtx, canonicalize_jcs_string};
use aifina_ledger::domain::coa::AccountVersion;
use aifina_store_pg::PgSemanticQuery;
use serde_json::{Value, json};

use super::{MGMT_JCS, dispatch, query};

pub(super) async fn seed_dim_targets(
    bus: &crate::pg_session::SessionBus,
    ctx_a: &TenantCtx,
    ctx_b: &TenantCtx,
    itm_a: &PrefixedUlid,
    whs_a: &PrefixedUlid,
    itm_b: &PrefixedUlid,
    whs_b: &PrefixedUlid,
) -> Result<(), String> {
    for (ctx, kind, ext, id, idem) in [
        (ctx_a, "ITEM", "sku-a-1", itm_a, "coa-reg-itm-a"),
        (ctx_a, "WAREHOUSE", "whs-a-1", whs_a, "coa-reg-whs-a"),
        (ctx_b, "ITEM", "sku-b-1", itm_b, "coa-reg-itm-b"),
        (ctx_b, "WAREHOUSE", "whs-b-1", whs_b, "coa-reg-whs-b"),
    ] {
        dispatch(
            bus,
            ctx,
            "org.identity.register",
            idem,
            json!({
                "id": PrefixedUlid::generate("lnk").map_err(|e| e.to_string())?,
                "externalSystem": "EXT_CRM",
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn exercise(
    bus: &crate::pg_session::SessionBus,
    reads: &PgSemanticQuery,
    ctx_a: &TenantCtx,
    itm_a: &PrefixedUlid,
    whs_a: &PrefixedUlid,
    itm_b: &PrefixedUlid,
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
    dispatch(
        bus,
        ctx_a,
        "coa.profile.bootstrap",
        "coa-pg-boot-mgmt-v2-july",
        json!({"profileJcs": v2_jcs, "currency": "USD", "effectiveOn": "2026-07-01"}),
    )
    .await?;
    let (_, _, reimport) = dispatch(
        bus,
        ctx_a,
        "coa.profile.bootstrap",
        "coa-pg-boot-mgmt-v2-july-repeat",
        json!({"profileJcs": v2_jcs, "currency": "USD", "effectiveOn": "2026-07-01"}),
    )
    .await?;
    assert_eq!(reimport["versionsAppended"], 0);

    let known_after = 4_000_000_000_000_i64;
    let june_v: AccountVersion = serde_json::from_value(
        query(
            reads,
            ctx_a,
            "coa.account.as_of",
            json!({"bookScope": "MGMT", "code": "M.VAT_REC", "slice": {"validOn": "2026-06-15", "knownAtMs": known_after}}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(june_v.valid.valid_from.to_string(), "2026-01-01");
    assert_eq!(
        june_v.valid.valid_to.map(|d| d.to_string()).as_deref(),
        Some("2026-07-01")
    );
    assert!(!june_v.name_i18n_jcs.contains("H2 Policy"));

    let july_v: AccountVersion = serde_json::from_value(
        query(
            reads,
            ctx_a,
            "coa.account.as_of",
            json!({"bookScope": "MGMT", "code": "M.VAT_REC", "slice": {"validOn": "2026-07-15", "knownAtMs": known_after}}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(july_v.valid.valid_from.to_string(), "2026-07-01");
    assert!(july_v.valid.valid_to.is_none());
    assert!(july_v.name_i18n_jcs.contains("H2 Policy"));

    // June posting validated AFTER the July 1 import MUST succeed AND return wire Money objects!
    let (_, _, june_summary) = dispatch(
        bus,
        ctx_a,
        "coa.entry.validate",
        "coa-pg-june-post-after-july",
        json!({
            "bookCode": "MGMT",
            "occurredOn": "2026-06-15",
            "legs": [
                {"accountVersionId": june_v.id, "side": "debit", "amount": {"currency":"USD","minor":"500"}, "baseAmount": {"currency":"USD","minor":"500"}},
                {"accountVersionId": june_v.id, "side": "credit", "amount": {"currency":"USD","minor":"500"}, "baseAmount": {"currency":"USD","minor":"500"}}
            ]
        }),
    )
    .await?;
    assert_eq!(
        june_summary["balanceTurnover"],
        json!({"currency": "USD", "minor": "500"})
    );
    assert_eq!(
        june_summary["offBalanceTurnover"],
        json!({"currency": "USD", "minor": "0"})
    );
    assert!(june_summary["balanceTurnover"]["minor"].is_string());
    assert!(june_summary["offBalanceTurnover"]["minor"].is_string());

    // 2. Supplying MGMT bookScope when superseding an RSBU identity MUST fail!
    let bad_scope = dispatch(
        bus,
        ctx_a,
        "coa.account.version.supersede",
        "coa-pg-bad-scope-sup-0001",
        json!({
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
    let still_51: AccountVersion = serde_json::from_value(
        query(
            reads,
            ctx_a,
            "coa.account.as_of",
            json!({"bookScope": "RSBU", "code": "51", "slice": {"validOn": "2026-06-15", "knownAtMs": known_after}}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(still_51.id, rsbu_51.id);
    assert_eq!(still_51.book_scope.as_str(), "RSBU");

    // 3. Mixed base currencies (100 USD debit vs 100 EUR credit) MUST fail!
    let mixed_ccy = dispatch(
        bus,
        ctx_a,
        "coa.entry.validate",
        "coa-pg-mixed-base-ccy-0001",
        json!({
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

    // 4. Org B's ITEM rejected in BOTH coa.dimension_set.intern AND coa.entry.validate for Org A!
    let foreign_intern = dispatch(
        bus,
        ctx_a,
        "coa.dimension_set.intern",
        "coa-pg-foreign-item-intern",
        json!({"dimensions": [{"dimTypeCode": "ITEM", "targetUlid": itm_b}]}),
    )
    .await
    .err()
    .ok_or("expected foreign ITEM rejection on intern")?;
    assert!(
        foreign_intern.contains("ERR_FOREIGN_DIMENSION_TARGET"),
        "{foreign_intern}"
    );

    let inv_v: AccountVersion = serde_json::from_value(
        query(
            reads,
            ctx_a,
            "coa.account.as_of",
            json!({"bookScope": "MGMT", "code": "M.INV", "slice": {"validOn": "2026-07-15", "knownAtMs": known_after}}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    let foreign_entry = dispatch(
        bus,
        ctx_a,
        "coa.entry.validate",
        "coa-pg-foreign-item-entry",
        json!({
            "bookCode": "MGMT",
            "occurredOn": "2026-07-15",
            "legs": [
                {"accountVersionId": inv_v.id, "side": "debit", "amount": {"currency":"USD","minor":"200"}, "baseAmount": {"currency":"USD","minor":"200"}, "extraDims": {"ITEM": itm_b, "WAREHOUSE": whs_a}},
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

    // Org A's own ITEM + WAREHOUSE succeeds!
    let (_, _, owned_summary) = dispatch(
        bus,
        ctx_a,
        "coa.entry.validate",
        "coa-pg-owned-item-entry",
        json!({
            "bookCode": "MGMT",
            "occurredOn": "2026-07-15",
            "legs": [
                {"accountVersionId": inv_v.id, "side": "debit", "amount": {"currency":"USD","minor":"200"}, "baseAmount": {"currency":"USD","minor":"200"}, "extraDims": {"ITEM": itm_a, "WAREHOUSE": whs_a}},
                {"accountVersionId": july_v.id, "side": "credit", "amount": {"currency":"USD","minor":"200"}, "baseAmount": {"currency":"USD","minor":"200"}}
            ]
        }),
    )
    .await?;
    assert_eq!(
        owned_summary["balanceTurnover"],
        json!({"currency": "USD", "minor": "200"})
    );
    Ok(())
}
