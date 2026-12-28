//! Schema and persisted value expectations independent of both drivers.
use super::bank_day::*;
pub(super) const TABLES: [(&str, i64); 5] = [
    ("bnk_statement_import", 10),
    ("bnk_statement_tx", 8),
    ("bnk_daily_balance", 4),
    ("bnk_cat_rule", 1),
    ("bnk_payment_order_58n", 2),
];
pub(super) const CHECKS: [(&str, &str); 7] = [
    (
        "UPDATE bnk_payment_order_58n SET payer_kpp_102='770501001' WHERE order_kind='BUDGET_ENP_58N'",
        "23514",
    ),
    (
        "UPDATE bnk_payment_order_58n SET account_id='pay_01J00000000000000000000099'",
        "23503",
    ),
    (
        "UPDATE bnk_statement_tx SET status='PENDING_HOLD' WHERE journal_entry_id IS NOT NULL",
        "23514",
    ),
    (
        "UPDATE bnk_statement_tx SET import_id='pay_01J00000000000000000000099'",
        "23503",
    ),
    ("UPDATE bnk_daily_balance SET variance_minor=1", "23514"),
    (
        "UPDATE bnk_daily_balance SET account_id='pay_01J00000000000000000000099' WHERE currency_code='RUB'",
        "23503",
    ),
    ("UPDATE bnk_cat_rule SET priority=61", "23514"),
];

pub(super) const AUDIT:&str="SELECT
    (SELECT count(*) FROM bnk_daily_balance WHERE org_id=$1 AND status='RECONCILED' AND variance_minor=0 AND movement_variance_minor=0 AND
    (currency_code='RUB' AND account_id='pay_01J00000000000000000000051' AND closing_minor=88510000 AND gl_closing_minor=88510000 AND
       (balance_date='2026-04-14' AND opening_minor=100000000 AND inflow_minor=10000 AND outflow_minor=11500000 OR
        balance_date='2026-04-15' AND opening_minor=88510000 AND inflow_minor=0 AND outflow_minor=0)
     OR currency_code='USD' AND balance_date IN ('2026-04-14','2026-04-15') AND opening_minor=0 AND closing_minor=0 AND gl_closing_minor=0)),
    (SELECT count(*) FROM doc_draft_entry d JOIN bnk_statement_tx t ON t.id=d.deal_fingerprint AND t.org_id=d.org_id
    WHERE d.org_id=$1 AND d.status='DRAFT' AND d.source='BANK_STATEMENT' AND d.journal_entry_id IS NULL AND t.provider_tx_id='credit' AND t.purpose_taint_source='BANK_MEMO'),
    (SELECT count(*) FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id WHERE e.org_id=$1),
    (SELECT count(*) FROM bnk_sync_job WHERE org_id=$1 AND job_kind='STATEMENT' AND state='DONE')";
pub(super) const POSTED:&str="SELECT e.book_code || '/' || da.code || '/' || ca.code || '/' || d.currency || '/' || CAST(d.amount_minor AS TEXT)
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.entry_id=e.id AND s.org_id=e.org_id
 JOIN fin_journal_line d ON d.entry_id=e.id AND d.org_id=e.org_id AND d.side='debit'
 JOIN fin_journal_line c ON c.entry_id=e.id AND c.org_id=e.org_id AND c.side='credit' AND c.amount_minor=d.amount_minor AND c.currency=d.currency
 JOIN fin_account_version da ON da.id=d.account_version_id AND da.org_id=e.org_id
 JOIN fin_account_version ca ON ca.id=c.account_version_id AND ca.org_id=e.org_id
 WHERE e.org_id=$1 AND e.economic_date='2026-04-14' ORDER BY 1";
pub(super) const EXPECT: [&str; 8] = [
    "MGMT/51/76.19/RUB/10000",
    "MGMT/60.01/51/RUB/5000000",
    "MGMT/60.01/51/RUB/5000000",
    "MGMT/71.01/51/RUB/1500000",
    "RSBU/51/76.19/RUB/10000",
    "RSBU/60.01/51/RUB/5000000",
    "RSBU/60.01/51/RUB/5000000",
    "RSBU/71.01/51/RUB/1500000",
];

pub(super) fn history(org: &str, tenant: &str) -> String {
    format!("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;
    INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
    VALUES('{org}','{tenant}',1,'History','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');{}",parents(org))
}

pub(super) fn unique_columns(name: &str) -> Vec<&'static str> {
    let mut expected = vec!["org_id,id"];
    match name {
        "bnk_statement_tx" => expected.extend([
            "org_id,account_id,dedup_slot_key",
            "org_id,account_id,provider_tx_id",
            "org_id,account_id,sbp_trx_id",
        ]),
        "bnk_statement_import" => {
            expected.extend(["org_id,account_id,id", "org_id,account_id,source_sha256"])
        }
        "bnk_daily_balance" => expected.push("org_id,account_id,balance_date,currency_code"),
        "bnk_cat_rule" => expected.push("org_id,rule_code"),
        _ => (),
    }
    expected.sort();
    expected
}

pub(super) const IDENTITIES: &str = "
    SELECT id || '/' || source_sha256 FROM bnk_statement_import WHERE org_id=$1
    UNION ALL SELECT id || '/' || import_id || '/' || dedup_slot_key || '/' || coalesce(journal_entry_id,'') FROM bnk_statement_tx WHERE org_id=$1
    UNION ALL SELECT id || '/' || balance_date FROM bnk_daily_balance WHERE org_id=$1
    UNION ALL SELECT id || '/' || rule_code FROM bnk_cat_rule WHERE org_id=$1
    UNION ALL SELECT id || '/' || order_jcs FROM bnk_payment_order_58n WHERE org_id=$1
      AND state='DRAFT' AND currency_code='RUB' AND account_id='pay_01J00000000000000000000051'
      AND ((order_kind='COMMERCIAL' AND amount_minor=701)
        OR (order_kind='BUDGET_ENP_58N' AND amount_minor=1250050 AND payer_status_101='01'
          AND payer_kpp_102='0' AND payee_kpp_103='770701001' AND purpose_24='ЕНП'))
    UNION ALL SELECT id || '/' || deal_fingerprint FROM doc_draft_entry WHERE org_id=$1 AND source='BANK_STATEMENT'
    UNION ALL SELECT id FROM fin_journal_entry WHERE org_id=$1 ORDER BY 1";

pub(super) fn check_ids(first: &mut Option<Vec<String>>, current: Vec<String>) {
    // 10 imports, 8 movements, 4 balances, 1 rule, 2 orders, 1 draft, 10 sealed entries.
    assert_eq!(current.len(), 36);
    if let Some(expected) = first {
        assert_eq!(&current, expected);
    } else {
        *first = Some(current);
    }
}

pub(super) const IMPORT_PROBE: &str = "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
    VALUES($1,'pay_01J00000000000000000000096',$2,'eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee','2026-04-14',$3)";
pub(super) const BAD_IMPORTS: [(&str, &str, &str); 2] = [
    (BANK, "2026-04-13", "23514"),
    ("pay_01J00000000000000000000099", "2026-04-14", "23503"),
];
