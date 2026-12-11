use super::eaeu::{QUEUE_TABLE, STATEMENT_TABLE};
use crate::{DualDbDdlCompiler, baseline_table_specs};

#[test]
fn eaeu_dual_db_schema_and_rls() -> Result<(), Box<dyn std::error::Error>> {
    let baseline = baseline_table_specs();
    let find = |name: &str| {
        baseline
            .iter()
            .find(|t| t.name == name)
            .ok_or_else(|| format!("{name} missing from production baseline"))
    };
    let q = find(QUEUE_TABLE)?;
    let s = find(STATEMENT_TABLE)?;
    for (spec, guards) in [
        (
            q,
            [
                "mkt_eaeu_queue_line_uq",
                "(org_id, report_line_id)",
                "mkt_eaeu_queue_sla_idx",
                "(org_id, status, sla_due_on)",
                "FOREIGN KEY (org_id) REFERENCES core_organization (id)",
                "FOREIGN KEY (org_id, report_line_id) REFERENCES mkt_seller_report_line (org_id, id)",
                "eaeu_country_code IN ('BY','KZ','AM','KG')",
                "compliance_track IN ('MP_BUYOUT_DOMESTIC_UPD','DIRECT_EXPORT_FTS_STATFORM_0VAT','DIRECT_EXPORT_B2C_ART147','EAEU_IMPORT_INDIRECT_TAX_1151088')",
                "status IN ('PENDING','EXEMPT_FILED_BY_MP','SUBMITTED','CONFIRMED_0VAT','PENDING_CANCELLATION_ON_RETURN','EXPIRED_RECALC_22VAT')",
                "status = 'EXEMPT_FILED_BY_MP' AND fts_statform_10wd_due_on IS NULL AND upd_7d_due_on IS NOT NULL",
                "fts_statform_10wd_due_on IS NOT NULL AND vat_0pct_180d_confirm_due IS NOT NULL AND upd_7d_due_on IS NULL",
                "knd1151088_due_on IS NOT NULL AND fts_statform_10wd_due_on IS NOT NULL AND upd_7d_due_on IS NULL",
                "status <> 'PENDING_CANCELLATION_ON_RETURN' OR length(trim(coalesce(supersedes_fts_reg_no, ''))) > 0",
            ]
            .as_slice(),
        ),
        (
            s,
            [
                "mkt_eaeu_165nk_queue_uq",
                "(org_id, queue_id)",
                "mkt_eaeu_165nk_line_uq",
                "(org_id, report_line_id)",
                "FOREIGN KEY (org_id) REFERENCES core_organization (id)",
                "FOREIGN KEY (org_id, queue_id) REFERENCES mkt_eaeu_customs_stat_queue (org_id, id)",
                "FOREIGN KEY (org_id, report_line_id) REFERENCES mkt_seller_report_line (org_id, id)",
                "status IN ('PENDING_180D','CONFIRMED_0VAT','EXPIRED_RECALC_22VAT')",
                "CHECK (confirm_due_on > shipment_date)",
                "status <> 'CONFIRMED_0VAT'",
                "status <> 'EXPIRED_RECALC_22VAT'",
            ]
            .as_slice(),
        ),
    ] {
        let pg = DualDbDdlCompiler::compile_pg19(spec)?;
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
            spec.name
        )));
        assert!(sqlite.contains(") STRICT;"));
        for guard in guards {
            assert!(pg.contains(guard), "pg {} missing: {guard}", spec.name);
            assert!(
                sqlite.contains(guard),
                "sqlite {} missing: {guard}",
                spec.name
            );
        }
    }
    Ok(())
}
