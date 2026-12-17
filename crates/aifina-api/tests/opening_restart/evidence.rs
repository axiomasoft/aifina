//! Literal donor controls, independent of the mapping and posting code.
use super::{
    donor::RUN,
    projection::{Check, digest},
};
use serde_json::Value;
use std::process::Command;

pub(super) const CONTROLS:&str="SELECT v.code||':'||l.side||':'||l.currency||':'||sum(l.amount_minor)||':'||sum(l.base_amount_minor)
 FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
 JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 WHERE l.org_id=$1 AND e.occurred_on='2025-12-31' AND l.book_code='RSBU'
 GROUP BY v.code,l.side,l.currency
 UNION ALL SELECT 'settlement:'||i.item_kind||':'||i.currency||':'||i.open_amount_minor||':'||i.party_id||':'||i.contract_id||':'||i.source_document_id
 FROM fin_open_item i WHERE i.org_id=$1
 UNION ALL SELECT 'advance:'||l.currency_code||':'||l.orig_vat_minor||':'||l.open_vat_minor||':'||v.number||':'||v.invoice_date||':'||v.gross_minor||':'||v.vat_minor
 FROM ru_vat_advance_ledger l JOIN ru_vat_invoice v ON v.org_id=l.org_id AND v.id=l.vat_invoice_id AND v.counterparty_id=l.party_id WHERE l.org_id=$1
 UNION ALL SELECT 'vat_terms:'||t.context_snapshot_jcs FROM tax_event t JOIN ru_vat_invoice v ON v.org_id=t.org_id AND t.id=v.tax_event_id
 WHERE v.org_id=$1 AND v.number='AV-15'
 UNION ALL SELECT 'inventory:'||currency||':'||cost_minor||':'||qty_micro||':'||warehouse_id||':'||item_id FROM inv_cost_lot WHERE org_id=$1
 UNION ALL SELECT 'paid:'||t.currency_code||':'||t.gross_tot_minor||':'||t.paid_cum_minor||':'||t.input_vat_minor||':'||t.sold_qty_cum_micro||':'||t.recognized_net_cum_minor
 FROM ru_usn_kudir_lot_lattice t JOIN inv_cost_lot l ON l.org_id=t.org_id AND l.id=t.root_cost_lot_id AND l.item_id=t.item_variant_id AND l.qty_micro=t.qty_rec_micro WHERE t.org_id=$1
 UNION ALL SELECT 'asset:'||a.currency_code||':'||r.opening_minor||':'||r.life_months||':'||r.salvage_minor||':'||r.asset_id FROM fa_asset_revision r JOIN fa_asset a ON a.org_id=r.org_id AND a.id=r.asset_id WHERE r.org_id=$1
 UNION ALL SELECT 'pay:'||currency||':'||base_minor||':'||month_start||':'||employment_id FROM hr_avg_earnings_12m WHERE org_id=$1
 UNION ALL SELECT 'equity:'||value_minor||':'||period_year FROM tax_payer_state WHERE org_id=$1 AND metric_key='opening_equity'
 UNION ALL SELECT 'seeds:'||count(DISTINCT role) FROM imp_subledger_opening WHERE org_id=$1 AND seeds_jcs<>'[]'
 UNION ALL SELECT 'unmapped:'||count(*) FROM imp_onec_osv_staging WHERE org_id=$1 AND account_code='000.UNM'";
pub(super) const SHIPPED:&str="SELECT 'link:'||invoice_date||':'||line_5b_advance_sf_jcs FROM ru_vat_invoice WHERE org_id=$1 AND number='SHIP-19'
 UNION ALL SELECT 'balance:'||open_vat_minor FROM ru_vat_advance_ledger WHERE org_id=$1
 UNION ALL SELECT 'credit:'||l.base_amount_minor FROM fin_journal_line l
 JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
 JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
 WHERE l.org_id=$1 AND e.occurred_on='2026-01-19' AND l.book_code='RSBU' AND l.side='credit' AND a.code='76.АВ'";

pub(super) fn check(mut rows: Vec<String>, shipped: bool) -> Check {
    rows.sort();
    if shipped {
        assert_eq!(
            rows,
            [
                "balance:0",
                "credit:2000000",
                r#"link:2026-01-19:[{"advanceSfDate":"2025-12-15","advanceSfNo":"AV-15"}]"#
            ]
        );
    } else {
        let terms = rows.pop().ok_or("missing tax event")?;
        let snapshot: Value =
            serde_json::from_str(terms.strip_prefix("vat_terms:").ok_or("missing terms")?)?;
        let leg = &snapshot[3]["legs"][0];
        let rule = &snapshot[2][leg["rule_id"].as_str().ok_or("missing committed rule")?];
        assert_eq!(rule["rate_num"], 20);
        assert_eq!(rule["rate_den"], 120);
        assert_eq!(
            leg["tax"],
            serde_json::json!({"currency":"RUB","minor":"2000000"})
        );
        assert_eq!(
            rows,
            [
                "000.BAL:credit:RUB:10000000:10000000",
                "000.BAL:credit:USD:1000000:90000000",
                "000.BAL:debit:RUB:100000000:100000000",
                "01:debit:RUB:5000000:5000000",
                "41.01:debit:RUB:3000000:3000000",
                "52:debit:USD:1000000:90000000",
                "62.02:credit:RUB:12000000:12000000",
                "70:credit:RUB:1000000:1000000",
                "76.АВ:debit:RUB:2000000:2000000",
                "84:credit:RUB:87000000:87000000",
                "advance:RUB:2000000:2000000:AV-15:2025-12-15:12000000:2000000",
                "asset:RUB:5000000:48:100000:ast_01J00000000000000000000020",
                "equity:87000000:2025",
                "inventory:RUB:3000000:5000000:whs_01J00000000000000000000013:itm_01J00000000000000000000014",
                "paid:RUB:3000000:1450000:500000:0:0",
                "pay:RUB:1000000:2025-12-01:emp_01J00000000000000000000019",
                "seeds:7",
                "settlement:AR_ADVANCE:RUB:12000000:pty_01J00000000000000000000421:cnt_01J00000000000000000000421:doc_01J00000000000000000000423",
                "unmapped:0"
            ]
        );
    }
    Ok(())
}

pub(super) async fn certificate(
    report: &Value,
    read: impl AsyncFn(&str) -> Check<Vec<u8>>,
) -> Check {
    assert_eq!(report["status"], "RECONCILED");
    let r = &report["result"];
    let bytes = read(r["jcs"].as_str().ok_or("missing JCS")?).await?;
    assert_eq!(digest(&bytes), r["jcs"]);
    let evidence: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(aifina_core::canonicalize_jcs_bytes(&r["evidence"])?, bytes);
    assert_eq!(evidence["openingDate"], "2025-12-31");
    assert_eq!(evidence["runId"], RUN);
    assert_eq!(
        evidence["historicFx"]["52"]["quote"]["rateNano"],
        90_000_000_000_i64
    );
    for gate in ["gate1", "gate2", "gate3"] {
        assert_eq!(evidence["gates"][gate]["passed"], true);
    }
    let pdf = read(r["pdf"].as_str().ok_or("missing PDF")?).await?;
    assert_eq!(digest(&pdf), r["pdf"]);
    let file = tempfile::Builder::new().suffix(".pdf").tempfile()?;
    std::fs::write(file.path(), pdf)?;
    let text = Command::new("pdftotext")
        .arg(file.path())
        .arg("-")
        .output()
        .map_err(|e| format!("pdftotext failed to start: {e}"))?;
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout)?;
    assert!(
        text.contains("76.АВ")
            && text.contains("Opening reconciliation")
            && text.contains(RUN)
            && text.contains("2025-12-31"),
        "{text}"
    );
    if let Some(exe) = std::env::var_os("VERAPDF") {
        let output = Command::new(exe)
            .args(["--format", "text", "--flavour", "2u"])
            .arg(file.path())
            .output()?;
        assert!(
            output.status.success() && output.stdout.starts_with(b"PASS"),
            "{output:?}"
        );
        eprintln!("{}", String::from_utf8(output.stdout)?);
    } else {
        eprintln!("PDF/A-2u conformance remains open without VERAPDF");
    }
    Ok(())
}
