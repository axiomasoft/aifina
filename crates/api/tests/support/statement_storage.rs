//! Driver-independent, literal storage expectations after the bank delivery schedule.
pub(super) const COUNTS: [(&str, i64); 4] = [
    ("bnk_statement_import", 15),
    ("bnk_statement_tx", 10),
    ("bnk_daily_balance", 4),
    ("bnk_cat_rule", 1),
];
pub(super) const MISSING_CREDIT:&str="SELECT count(*) FROM bnk_daily_balance WHERE org_id=$1 AND balance_date='2026-04-14'
 AND currency_code='RUB' AND opening_minor=100000000 AND inflow_minor=10000 AND outflow_minor=11500000
 AND closing_minor=88510000 AND gl_closing_minor=88500000 AND movement_variance_minor=0 AND variance_minor=10000 AND status='GAP_DETECTED'";

pub(super) const LINKS:&str="SELECT t.provider_tx_id||'/'||CAST(t.occurrence_seq AS TEXT)||'/'||CAST(t.amount_minor AS TEXT)
 FROM bnk_statement_tx t
 JOIN agt_idempotency_records r ON (r.org_id,r.step_id,r.entry_id)=(t.org_id,t.id,t.journal_entry_id)
 JOIN cmd_receipt c ON (c.org_id,c.id)=(t.org_id,r.receipt_id) AND c.status='COMPLETED'
 JOIN fin_entry_seal s ON (s.org_id,s.entry_id)=(t.org_id,t.journal_entry_id)
 JOIN fin_journal_line l ON (l.org_id,l.entry_id)=(s.org_id,s.entry_id) AND l.side='debit' AND l.amount_minor=t.amount_minor AND l.currency=t.currency_code
 WHERE t.org_id=$1 AND r.lease_status='executed' AND r.direction='execute' AND t.status='POSTED_SETTLED'
 AND t.dedup_slot_key=t.econ_fp_sha256||':'||CAST(t.occurrence_seq AS TEXT)
 AND (SELECT used_minor FROM agt_autonomy_grants WHERE org_id=$1)=10000000 ORDER BY 1";
pub(super) const EXPECT_LINKS: [&str; 2] = ["142-A/0/5000000", "142-B/1/5000000"];

pub(super) const DUPLICATES: [&str; 3] = [
    "UPDATE bnk_statement_tx SET provider_tx_id='142-A' WHERE provider_tx_id='142-B'",
    "UPDATE bnk_statement_tx SET sbp_trx_id='rail' WHERE provider_tx_id IN ('142-A','142-B')",
    "UPDATE bnk_statement_tx SET dedup_slot_key=(SELECT dedup_slot_key FROM bnk_statement_tx WHERE provider_tx_id='142-A') WHERE provider_tx_id='142-B'",
];
pub(super) const MUTABLE: &str = "UPDATE bnk_statement_tx SET provider_tx_id='000142',provider_tx_id_mutable=TRUE,sbp_trx_id=NULL WHERE provider_tx_id IN ('142-A','142-B')";
pub(super) const WRONG_ACCOUNT: &str = "UPDATE bnk_statement_tx SET import_id=(SELECT import_id FROM bnk_statement_tx WHERE provider_tx_id='A') WHERE provider_tx_id='142-A'";
pub(super) const RESTRICT:&str="INSERT INTO treasury_shield_incident(org_id,id,statement_tx_id,reason,category,status)
 SELECT org_id,'pay_01J00000000000000000000951',id,'restricted','IGK_EXTERNAL_VIOLATION','OPEN' FROM bnk_statement_tx WHERE org_id=$1 AND provider_tx_id='overnight'";
pub(super) const RESTRICTED: &str = "aifina.treasury.earmarked_igk_violation";
pub(super) const OVERNIGHT: &str =
    "SELECT id FROM bnk_statement_tx WHERE org_id=$1 AND provider_tx_id='overnight'";
pub(super) const EXPIRED: &str = "SELECT count(*) FROM bnk_statement_tx WHERE org_id=$1 AND provider_tx_id='expired' AND status='EXPIRED_HOLD' AND journal_entry_id IS NULL";

pub(super) fn identities(prior: &mut Option<Vec<String>>, rows: Vec<String>) {
    // Imports, movements, balances, rule, unposted credit draft and sealed entries.
    assert_eq!(rows.len(), 41);
    if let Some(expected) = prior {
        assert_eq!(&rows, expected);
    } else {
        *prior = Some(rows);
    }
}

pub(super) const INDEXES: [&str; 3] = ["bnk_tx_provider_uq", "bnk_tx_rail_uq", "bnk_tx_slot_uq"];

pub(super) fn violations() -> impl Iterator<Item = (&'static str, &'static str)> {
    super::bank_catalog::CHECKS[2..]
        .iter()
        .copied()
        .chain([(WRONG_ACCOUNT, "23503")])
        .chain(DUPLICATES.map(|sql| (sql, "23505")))
}
