use super::*;
use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

#[test]
fn dual_db_guards() -> Result<(), SchemaGenError> {
    let specs = tables();
    assert_eq!(specs.len(), 7);
    let baseline = baseline_table_specs();
    for spec in specs {
        assert!(baseline.contains(&spec));
        let pg = DualDbDdlCompiler::compile_pg19(&spec)?;
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
            spec.name
        )));
        assert!(sqlite.contains(") STRICT;"));
        let guards: &[&str] = match spec.name {
            ACCOUNT => &[
                "(org_id, profile, external_cabinet_id)",
                "REFERENCES cat_contract (org_id, id)",
            ],
            REPORT => &[
                "(org_id, seller_cabinet_id, external_report_id)",
                "REFERENCES doc_header (org_id, id)",
                "CHECK (reconciliation_delta_minor = control_for_pay_minor - calculated_lines_net_minor)",
                "CHECK (posting_status <> 'POSTED' OR reconciliation_delta_minor = 0)",
            ],
            LINE => &[
                "(org_id, seller_cabinet_id, line_fingerprint_blake3)",
                "FOREIGN KEY (org_id, seller_cabinet_id, origin_line_id)",
                "REFERENCES mkt_seller_report (org_id, seller_cabinet_id, id)",
                "CHECK (op_kind <> 'RETURN' OR origin_line_id IS NOT NULL OR length(trim(coalesce(origin_missing_reason, ''))) > 0)",
            ],
            PAYOUT => &[
                "(org_id, bank_statement_row_id)",
                "REFERENCES bnk_statement_tx (org_id, id)",
                "REFERENCES fin_entry_seal (org_id, entry_id)",
            ],
            reward_period::TABLE => &[
                "(org_id, seller_cabinet_id, upd_period_key, vat_rate_code)",
                "REFERENCES core_organization (id)",
                "REFERENCES mkt_seller_account (org_id, id)",
                "CHECK (net_reward_minor = commissions_minor - supplements_minor)",
            ],
            eaeu::QUEUE_TABLE => &[
                "(org_id, report_line_id)",
                "REFERENCES mkt_seller_report_line (org_id, id)",
            ],
            _ => &[
                "(org_id, queue_id)",
                "REFERENCES mkt_eaeu_customs_stat_queue (org_id, id)",
            ],
        };
        for ddl in [pg, sqlite] {
            for guard in guards {
                assert!(ddl.contains(guard), "{}: {guard}", spec.name);
            }
        }
    }
    Ok(())
}

#[test]
fn reward_period_schema() -> Result<(), Box<dyn std::error::Error>> {
    let baseline = baseline_table_specs();
    let spec = baseline
        .iter()
        .find(|t| t.name == reward_period::TABLE)
        .ok_or("mkt_reward_netting_period missing from production baseline")?;
    let pg = DualDbDdlCompiler::compile_pg19(spec)?;
    let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
    assert!(pg.contains(
        "CALL axioma.install_paired_force_rls('public', 'mkt_reward_netting_period', 'org_id'"
    ));
    assert!(sqlite.contains(") STRICT;"));
    for guard in [
        "mkt_reward_period_uq",
        "(org_id, seller_cabinet_id, upd_period_key, vat_rate_code)",
        "FOREIGN KEY (org_id) REFERENCES core_organization (id)",
        "FOREIGN KEY (org_id, seller_cabinet_id) REFERENCES mkt_seller_account (org_id, id)",
        "FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id)",
        "FOREIGN KEY (org_id, trueup_journal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id)",
        "CHECK (net_reward_minor = commissions_minor - supplements_minor)",
        "CHECK (comp_gross_minor = comp_vat_minor + comp_net_income_minor)",
        "commissions_minor >= 0",
        "supplements_minor >= 0",
    ] {
        assert!(pg.contains(guard), "pg missing: {guard}");
        assert!(sqlite.contains(guard), "sqlite missing: {guard}");
    }
    Ok(())
}
