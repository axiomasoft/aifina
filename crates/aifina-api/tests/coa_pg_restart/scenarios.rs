//! 94n profile completeness, FSBU 4/2023 p.12 expanded balance, and negative port validation checks
//! for `coa_pg_restart`.

use std::collections::BTreeMap;

use aifina_core::{CurrencyCode, Money, PartyId, PrefixedUlid, TenantCtx};
use aifina_ledger::domain::coa::{AccountPolicyValidator, AccountVersion, ContractAccountBalance};
use aifina_store_pg::{PgPool, PgSemanticQuery};
use serde_json::{Value, json};

use super::{dispatch, query};

#[allow(clippy::too_many_arguments)]
pub(super) async fn verify_94n_and_negative_ports(
    admin: &PgPool,
    bus: &crate::pg_session::SessionBus,
    reads: &PgSemanticQuery,
    ctx_a: &TenantCtx,
    party_a: &PartyId,
    contract_a: &PrefixedUlid,
    contract_b: &PrefixedUlid,
) -> Result<AccountVersion, String> {
    let now_slice = json!({"validOn": "2026-06-01", "knownAtMs": 4_000_000_000_000_i64});
    let tb_rows = query(
        reads,
        ctx_a,
        "coa.trial_balance.accounts",
        json!({"bookScope": "RSBU", "slice": now_slice}),
    )
    .await?;
    let tb_versions: Vec<AccountVersion> =
        serde_json::from_value(tb_rows).map_err(|e| e.to_string())?;
    assert!(
        tb_versions.iter().all(|v| v.code != "000.OB"),
        "000.OB bridge must be hidden in trial balance projection"
    );
    let by_code: BTreeMap<&str, &AccountVersion> =
        tb_versions.iter().map(|v| (v.code.as_str(), v)).collect();
    for syn in ["60", "62", "76", "90", "91", "99", "01", "50", "68"] {
        let av = by_code
            .get(syn)
            .ok_or_else(|| format!("missing synthetic {syn}"))?;
        assert!(!av.is_postable, "group {syn} must have is_postable=false");
    }
    for req_code in [
        "60.01", "60.02", "62.01", "62.02", "76.АВ", "76.ВА", "68.90", "68.90.R", "68.90.P", "001",
        "002.01", "002.02", "012",
    ] {
        let av = by_code
            .get(req_code)
            .ok_or_else(|| format!("missing leaf {req_code}"))?;
        assert!(av.is_postable, "leaf {req_code} must be postable");
    }
    let bridge_v: AccountVersion = serde_json::from_value(
        query(
            reads,
            ctx_a,
            "coa.account.as_of",
            json!({"bookScope": "RSBU", "code": "000.OB", "slice": now_slice}),
        )
        .await?,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(bridge_v.code, "000.OB");

    // FSBU 4/2023 p.12 expanded balance: Contract A Dr 62.01=500_000; Contract B Cr 62.02=122_000 + Dr 76.АВ=22_000
    // => Line 1230 = 500_000, Line 1520 = 100_000; also verify 76.ВА credit balance on advance issued!
    let rub = CurrencyCode::parse("RUB").map_err(|e| e.to_string())?;
    let a6201 = by_code["62.01"];
    let a6202 = by_code["62.02"];
    let a76av = by_code["76.АВ"];
    let a6002 = by_code["60.02"];
    let a76va = by_code["76.ВА"];
    let c_b = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    let report = AccountPolicyValidator::compute_expanded_settlement_balances(&[
        ContractAccountBalance {
            party_id: party_a.clone(),
            contract_id: contract_a.clone(),
            account_code: a6201.code.clone(),
            account_kind: a6201.account_kind,
            reporting_role: a6201.reporting_role,
            disallow_negative_balance: a6201.disallow_negative_balance,
            debit_total: Money::new(500_000, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
        },
        ContractAccountBalance {
            party_id: party_a.clone(),
            contract_id: c_b.clone(),
            account_code: a6202.code.clone(),
            account_kind: a6202.account_kind,
            reporting_role: a6202.reporting_role,
            disallow_negative_balance: a6202.disallow_negative_balance,
            debit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(122_000, rub).map_err(|e| e.to_string())?,
        },
        ContractAccountBalance {
            party_id: party_a.clone(),
            contract_id: c_b,
            account_code: a76av.code.clone(),
            account_kind: a76av.account_kind,
            reporting_role: a76av.reporting_role,
            disallow_negative_balance: a76av.disallow_negative_balance,
            debit_total: Money::new(22_000, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
        },
    ])
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    assert_eq!(
        report.totals_by_currency[0].receivables_total.minor,
        500_000
    );
    assert_eq!(report.totals_by_currency[0].payables_total.minor, 100_000);

    // Advance issued credit 76.ВА normal-side check (Dr 60.02 = 122_000, Cr 76.ВА = 22_000 => 100_000).
    let c_adv = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    let adv_rep = AccountPolicyValidator::compute_expanded_settlement_balances(&[
        ContractAccountBalance {
            party_id: party_a.clone(),
            contract_id: c_adv.clone(),
            account_code: a6002.code.clone(),
            account_kind: a6002.account_kind,
            reporting_role: a6002.reporting_role,
            disallow_negative_balance: a6002.disallow_negative_balance,
            debit_total: Money::new(122_000, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
        },
        ContractAccountBalance {
            party_id: party_a.clone(),
            contract_id: c_adv,
            account_code: a76va.code.clone(),
            account_kind: a76va.account_kind,
            reporting_role: a76va.reporting_role,
            disallow_negative_balance: a76va.disallow_negative_balance,
            debit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(22_000, rub).map_err(|e| e.to_string())?,
        },
    ])
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    assert_eq!(
        adv_rep.totals_by_currency[0].receivables_total.minor,
        100_000
    );

    // Negative port validation: synthetic posting (60, 62, 76, 90, 99), missing subkonto on 62.01,
    // foreign contract_id from org B, and rollback verification (outbox count unchanged!).
    let outbox_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx_a.org_id.as_str())
            .fetch_one(admin)
            .await
            .map_err(|e| e.to_string())?;
    let a51 = by_code["51"];
    for syn in ["60", "62", "76", "90", "99"] {
        let err = dispatch(
            bus,
            ctx_a,
            "coa.entry.validate",
            &format!("coa-neg-syn-{syn}-0001"),
            json!({
                "bookCode": "RSBU",
                "occurredOn": "2026-06-01",
                "legs": [
                    {"accountVersionId": by_code[syn].id, "side": "debit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}},
                    {"accountVersionId": a51.id, "side": "credit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}}
                ]
            }),
        )
        .await
        .err()
        .ok_or_else(|| format!("expected synthetic rejection for {syn}"))?;
        assert!(
            err.contains("aifina.ledger.synthetic_account_posting"),
            "{err}"
        );
    }
    let missing_sub = dispatch(
        bus,
        ctx_a,
        "coa.entry.validate",
        "coa-neg-missing-subkonto-01",
        json!({
            "bookCode": "RSBU",
            "occurredOn": "2026-06-01",
            "legs": [
                {"accountVersionId": a6201.id, "side": "debit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}},
                {"accountVersionId": a51.id, "side": "credit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}}
            ]
        }),
    )
    .await
    .err()
    .ok_or("expected ERR_MISSING_REQUIRED_SUBKONTO")?;
    assert!(
        missing_sub.contains("ERR_MISSING_REQUIRED_SUBKONTO"),
        "{missing_sub}"
    );

    let foreign_cnt = dispatch(
        bus,
        ctx_a,
        "coa.entry.validate",
        "coa-neg-foreign-contract-01",
        json!({
            "bookCode": "RSBU",
            "occurredOn": "2026-06-01",
            "legs": [
                {"accountVersionId": a6201.id, "side": "debit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}, "hotSlots": {"partyId": party_a, "contractId": contract_b}},
                {"accountVersionId": a51.id, "side": "credit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}}
            ]
        }),
    )
    .await
    .err()
    .ok_or("expected foreign contract rejection")?;
    assert!(
        foreign_cnt.contains("ERR_FOREIGN_DIMENSION_TARGET"),
        "{foreign_cnt}"
    );

    // Stale/superseded account version rejected after supersede!
    let next_51_id = PrefixedUlid::generate("acv").map_err(|e| e.to_string())?;
    let (_, _, sup_res) = dispatch(
        bus,
        ctx_a,
        "coa.account.version.supersede",
        "coa-supersede-51-0001",
        json!({
            "accountId": a51.account_id,
            "newVersionId": next_51_id,
            "previousVersionId": a51.id,
            "code": a51.code,
            "bookScope": "RSBU",
            "nameI18n": {"en": "Settlement Bank Accounts v2"},
            "parentPath": a51.parent_path,
            "accountClass": "balance",
            "accountKind": "active",
            "isPostable": true,
            "disallowNegativeBalance": false,
            "isTaxTracked": false,
            "fxRevalMode": "none",
            "deferredTaxCategory": "excluded",
            "subkontoSchema": {"requiredDims": [], "turnoversOnly": false},
            "reportingRole": "none",
            "valid": {"validFrom": "2026-01-01", "validTo": null}
        }),
    )
    .await?;
    let new_51: AccountVersion = serde_json::from_value(sup_res).map_err(|e| e.to_string())?;
    assert_eq!(new_51.id, next_51_id);

    // Using superseded a51.id now fails with ERR_ACCOUNT_VERSION_NOT_EFFECTIVE!
    let stale_err = dispatch(
        bus,
        ctx_a,
        "coa.entry.validate",
        "coa-neg-stale-version-01",
        json!({
            "bookCode": "RSBU",
            "occurredOn": "2026-06-01",
            "legs": [
                {"accountVersionId": a51.id, "side": "debit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}},
                {"accountVersionId": new_51.id, "side": "credit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}}
            ]
        }),
    )
    .await
    .err()
    .ok_or("expected stale version rejection")?;
    assert!(
        stale_err.contains("ERR_ACCOUNT_VERSION_NOT_EFFECTIVE"),
        "{stale_err}"
    );

    let outbox_after_err: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx_a.org_id.as_str())
            .fetch_one(admin)
            .await
            .map_err(|e| e.to_string())?;
    // Only the single successful supersede added 1 outbox row; all 8 failed commands added 0!
    assert_eq!(
        outbox_before + 1,
        outbox_after_err,
        "failed commands must roll back outbox effects"
    );
    let _ = Value::Null;
    Ok(new_51)
}

pub(super) async fn seed_settlement_refs(
    admin: &PgPool,
    ctx: &TenantCtx,
    party_id: &PartyId,
    contract_id: &PrefixedUlid,
) -> Result<(), String> {
    let mut tx = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000002', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.party_party (id, org_id, created_at, kind, is_folder, hierarchy_path, name, name_sort_key, ext, is_active)
         VALUES ($1, $2, 1000, 'org', FALSE, '/', 'Buyer LLC', 'buyer llc', '{}', TRUE) ON CONFLICT DO NOTHING",
    )
    .bind(party_id.as_str())
    .bind(ctx.org_id.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.cat_contract (id, org_id, created_at, party_id, contract_number, contract_date, currency, is_active)
         VALUES ($1, $2, 1000, $3, 'CNT-01', '2026-01-01', 'RUB', TRUE) ON CONFLICT DO NOTHING",
    )
    .bind(contract_id.as_str())
    .bind(ctx.org_id.as_str())
    .bind(party_id.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}
