//! Shared independent oracles for the two persisted command hosts.
use super::{Test, seed::*};
use aifina_core::{OrgId, PaymentId};
use aifina_store_sqlite::engines::bank::acquiring::RECONCILE;
use aifina_testkit::document_scenario::Call;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
#[path = "../../../aifina-xml-xsd/tests/support/register.rs"]
mod register;
use register::{HEADER, ROW};

pub(super) fn provisional() -> Call {
    // Of the three open shifts, only 39000 + 48800 makes the deposited 87800.
    Call::new(
        RECONCILE,
        "subset",
        json!({"accountId":ACCOUNT,"settlementTxId":statement(3),"receipts":[
            receipt(1,"2026-04-10",40000,39000,"0001"),
            receipt(2,"2026-04-11",7000,6800,"0002"),
            receipt(3,"2026-04-12",50000,48800,"0003")
        ]}),
    )
}
pub(super) fn ambiguous() -> Call {
    Call::new(
        RECONCILE,
        "ambiguous",
        json!({"accountId":ACCOUNT,"settlementTxId":statement(4),"receipts":[
            receipt(4,"2026-04-11",90000,87800,"0004"),
            receipt(5,"2026-04-12",90000,87800,"0005")
        ]}),
    )
}

pub(super) fn finalize(key: &str) -> Call {
    let data = format!("{HEADER}\n{ROW}\n2026-04-13,S3,0003,50000,1200,RUB,true\n");
    upload(key, "CSV", data.as_bytes())
}
pub(super) fn changed(key: &str) -> Call {
    let data = format!("{HEADER}\n{ROW}\n2026-04-13,replacement,0003,50000,1200,RUB,true\n");
    upload(key, "CSV", data.as_bytes())
}
fn upload(key: &str, fmt: &str, bytes: &[u8]) -> Call {
    Call::new(
        RECONCILE,
        key,
        json!({"accountId":ACCOUNT,"settlementTxId":statement(3),
        "file":{"format":fmt,"fileBase64":STANDARD.encode(bytes)}}),
    )
}
pub(super) fn malformed() -> Test<Vec<Call>> {
    let duplicate = format!("{HEADER}\n{ROW}\n{ROW}");
    let mut cases = Vec::new();
    for (tag, fmt, bytes) in [
        ("duplicate", "CSV", duplicate.into_bytes()),
        ("sheets", "XLSX", register::book(2, "", "40000", "A1:G2")?),
        (
            "missing",
            "XLSX",
            register::book(1, "E2", "40000", "A1:G2")?,
        ),
        (
            "decimal",
            "XLSX",
            register::book(1, "", "40000.01", "A1:G2")?,
        ),
        ("span", "XLSX", register::book(1, "", "40000", "A1:G71429")?),
        ("unpacked", "XLSX", register::padded(134217729)?),
    ] {
        let mut call = upload(tag, fmt, &bytes);
        call.body["receipts"] = json!([receipt(6, "2026-04-10", 40000, 39000, "0006")]);
        cases.push(call);
    }
    Ok(cases)
}

pub(super) fn expect_view(data: &Value, id: &str, status: &str) -> Test {
    let (tx, gross, fee) = match status {
        "SUBSET_SUM_PROVISIONAL" => (3, 0, 0),
        "DISCREPANCY_HOLD" => (4, 0, 0),
        "RECONCILED" => (3, 90000, 2200),
        _ => return Err("unknown batch state".into()),
    };
    let _: PaymentId = id.parse()?;
    assert_eq!(data["aggregateId"], id);
    assert_eq!(data["settlementTxId"], statement(tx).as_str());
    assert_eq!(data["status"], status);
    assert_eq!(data["journalEntryId"].is_string(), tx == 3);
    for (field, minor) in [
        ("grossIncome", gross),
        ("fee", fee),
        ("feeVat", 0),
        ("payout", 87800),
        ("carryOut", 0),
        ("refunds", 0),
    ] {
        assert_eq!(data[field], money(minor), "{field}");
    }
    Ok(())
}

pub(super) const TABLES: [(&str, i64); 3] = [
    ("bnk_acquiring_batch", 2),
    ("bnk_acquiring_receipt", 5),
    ("bnk_acquiring_slip", 2),
];
pub(super) const INVALID: &str = "aifina.bank.invalid_acquiring_registry";
pub(super) const REJECTED: &str = "aifina.bank.invalid_request";
pub(super) const FAILURE: &str = "aifina.ledger.storage_error";
pub(super) const PROVISIONAL: &str = "SUBSET_SUM_PROVISIONAL";
pub(super) const HOLD: &str = "DISCREPANCY_HOLD";
pub(super) const FINAL: &str = "RECONCILED";

// Check persisted facts independently of the projection. Every predicate is scoped
// to the same org even on the single-writer offline host.
pub(super) fn effects(org: &OrgId, done: bool) -> Vec<(String, i64)> {
    let n = i64::from(done);
    let mut checks=vec![
        (format!("SELECT count(*) FROM bnk_acquiring_batch WHERE org_id='{org}'"),1+n),
        (format!("SELECT count(*) FROM bnk_acquiring_receipt WHERE org_id='{org}'"),3+2*n),
        (format!("SELECT count(*) FROM bnk_acquiring_slip WHERE org_id='{org}'"),2*n),
        (format!("SELECT count(*) FROM bnk_acquiring_batch WHERE org_id='{org}' AND status='DISCREPANCY_HOLD' AND journal_entry_id IS NULL AND fee_entry_id IS NULL AND registry_hash IS NULL"),n),
        (format!("SELECT count(*) FROM bnk_acquiring_batch b JOIN bnk_statement_tx t ON t.org_id=b.org_id AND t.id=b.settlement_tx_id AND t.journal_entry_id=b.journal_entry_id
            WHERE b.org_id='{org}' AND t.id='{}' AND b.net_minor=87800 AND t.amount_minor=87800 AND b.currency_code='RUB' AND {}",statement(3),
            if done {"b.status='RECONCILED' AND b.gross_minor=90000 AND b.fee_entry_id IS NOT NULL AND length(b.registry_hash)=64 AND b.fee_gross_minor=2200 AND b.fee_net_minor=2200 AND b.fee_vat_minor=0 AND b.channel_kind='SBP_NSPK_EXEMPT'"}
            else {"b.status='SUBSET_SUM_PROVISIONAL' AND b.fee_entry_id IS NULL AND b.registry_hash IS NULL AND b.fee_gross_minor=0"}),1),
        (format!("SELECT count(*) FROM bnk_acquiring_receipt WHERE org_id='{org}' AND batch_id IS NOT NULL"),2),
        (format!("SELECT count(*) FROM bnk_acquiring_receipt WHERE org_id='{org}' AND batch_id IS NULL AND network_id='0002'"),1),
    ];
    for (reference, slip, gross, net, fee) in [
        ("0001", "S1", 40000, 39000, 1000),
        ("0003", "S3", 50000, 48800, 1200),
    ] {
        checks.push((format!("SELECT count(*) FROM bnk_acquiring_receipt r JOIN bnk_acquiring_batch b ON b.org_id=r.org_id AND b.id=r.batch_id WHERE r.org_id='{org}' AND r.network_id='{reference}' AND r.gross_minor={gross} AND r.expected_minor={net} AND b.settlement_tx_id='{}'",statement(3)),1));
        checks.push((format!("SELECT count(*) FROM bnk_acquiring_slip s JOIN bnk_acquiring_receipt r ON r.org_id=s.org_id AND r.id=s.receipt_id AND r.batch_id=s.batch_id
         WHERE s.org_id='{org}' AND s.network_id=r.network_id AND r.network_id='{reference}' AND s.provider_slip_id='{slip}' AND s.is_sbp AND s.gross_minor={gross} AND s.net_minor={net} AND s.fee_net_minor={fee} AND s.fee_vat_minor=0"),n));
    }
    for (debit, entry, amount, count) in [
        ("51", "journal_entry_id", 87800, 1),
        ("91.02", "fee_entry_id", 1000, n),
        ("91.02", "fee_entry_id", 1200, n),
    ] {
        let from = format!(
            "FROM fin_journal_corr_pair p
         JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
         JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
         JOIN fin_entry_seal e ON e.org_id=p.org_id AND e.entry_id=p.entry_id
         WHERE p.org_id='{org}' AND p.book_code='RSBU' AND d.code='{debit}' AND c.code='57.03'"
        );
        checks.push((
            format!("SELECT count(*) {from}"),
            if debit == "51" { 1 } else { 2 * n },
        ));
        checks.push((format!("SELECT count(*) {from} AND p.base_amount_minor={amount} AND p.entry_id IN (SELECT {entry} FROM bnk_acquiring_batch WHERE org_id='{org}')"),count));
    }
    checks
}
