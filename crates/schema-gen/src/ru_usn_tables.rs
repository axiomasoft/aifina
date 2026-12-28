//! Simplified-tax source events, cumulative lot revisions and immutable book lines.
use crate::{
    DualDbDdlCompiler, LogicalType, MutabilityPolicy, SchemaGenError, TableSpec,
    dual_db_ddl_generator::{currency_code_with_default, ix, opt, req, tbl, uq, uqw},
};

/// Filename of the country connector upgrade in each dialect.
pub const MIGRATION: &str = "0014_ru_usn_20m_thresholds_and_kudir_lattice.sql";

pub(crate) fn tables() -> Vec<TableSpec> {
    use LogicalType::{
        BoolFlag, BusinessDate, CanonicalText, MoneyMinorI64, PrefixedUlid, QtyMicroI64,
        UnixEpochMsI64,
    };
    let unit = req("filing_unit_id", PrefixedUlid);
    let root = req("root_cost_lot_id", PrefixedUlid);
    let source = req("source_entry_id", PrefixedUlid);
    let event = req("tax_event_id", PrefixedUlid);
    let lot = tbl(
        "ru_usn_kudir_lot_lattice",
        vec![
            unit.clone(),
            root.clone(),
            req("item_variant_id", PrefixedUlid),
            currency_code_with_default("'RUB'"),
            req("lattice_rev", UnixEpochMsI64)
                .with_check("lattice_rev > 0")
                .with_default("1", "1"),
            opt("paid_on", BusinessDate),
            req("expense_category", CanonicalText).with_check(
                "expense_category IN ('GOODS_RESALE','SERVICE_MAT_EXPENSE','FA_QUARTERLY_SHARE')",
            ),
            opt("received_on", BusinessDate),
            req("is_received_in_stock", BoolFlag),
            req("qty_rec_micro", QtyMicroI64),
            req("sold_qty_cum_micro", QtyMicroI64),
            req("written_off_qty_micro", QtyMicroI64),
            req("cost_net_minor", MoneyMinorI64),
            req("input_vat_minor", MoneyMinorI64),
            req("gross_tot_minor", MoneyMinorI64),
            req("paid_cum_minor", MoneyMinorI64),
            req("recognized_net_cum_minor", MoneyMinorI64),
            req("recognized_vat_cum_minor", MoneyMinorI64),
            req("vat_kudir_mode", CanonicalText)
                .with_check("vat_kudir_mode IN ('SEPARATE_KUDIR_LINE','EXCLUDED_DEDUCTIBLE_22')"),
        ],
        MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        vec![
            uq("ru_usn_lot_root_uq", vec!["org_id", "root_cost_lot_id"]),
            uq("ru_usn_lot_unit_uq", vec!["org_id", "filing_unit_id", "id"]),
        ],
    );
    let journal = tbl("ru_usn_lot_event",vec![unit.clone(),req("lot_lattice_id",PrefixedUlid),event.clone(),source.clone(),req("source_line_id",PrefixedUlid),
        req("operation_date",BusinessDate),req("lattice_rev",UnixEpochMsI64),
        req("event_kind",CanonicalText).with_check("event_kind IN ('RECEIPT','SUPPLIER_PAY','CUSTOMER_SALE','CUSTOMER_RETURN','SUPPLIER_RETRO_DISCOUNT_UKD','SHORTAGE_WRITEOFF','LOT_VAT_REGIME_CUT')"),
        req("delta_qty_rec_micro",QtyMicroI64),req("delta_sold_qty_micro",QtyMicroI64),req("delta_written_off_qty_micro",QtyMicroI64),
        req("delta_cost_net_minor",MoneyMinorI64),req("delta_input_vat_minor",MoneyMinorI64),req("delta_paid_minor",MoneyMinorI64)
    ],MutabilityPolicy::AppendOnlyWorm,vec![uq("ru_usn_event_source_uq",vec!["org_id","source_line_id"]),uq("ru_usn_event_rev_uq",vec!["org_id","lot_lattice_id","lattice_rev"])]);
    let book = tbl("ru_usn_kudir_entry",vec![unit,opt("lot_lattice_id",PrefixedUlid),event,source,currency_code_with_default("'RUB'"),
        req("book_section",CanonicalText).with_check("book_section IN ('SEC1_USN','SEC4_INSURANCE_REDUCTION','PATENT_INCOME_BOOK')"),
        req("tax_year",UnixEpochMsI64),req("quarter_no",UnixEpochMsI64).with_check("quarter_no BETWEEN 1 AND 4"),
        req("operation_date",BusinessDate),req("primary_doc_ref_text",CanonicalText),req("operation_content",CanonicalText),
        req("entry_category",CanonicalText).with_check("entry_category IN ('CASH_INCOME','REFUND_INCOME_STORNO','GOODS_COST_PP23','INPUT_VAT_PP8','FX_SPREAD_PP45','PAYROLL_EXPENSE','SERVICE_MAT_EXPENSE','FA_QUARTERLY_SHARE')"),
        req("income_gr4_minor",MoneyMinorI64),req("expense_gr5_minor",MoneyMinorI64),
        req("ytd_income_minor",MoneyMinorI64),opt("vat_mode",CanonicalText),opt("effective_from",BusinessDate),
    ],MutabilityPolicy::AppendOnlyWorm,vec![ix("ru_usn_kudir_period_idx",vec!["org_id","filing_unit_id","operation_date","id"]),
        uqw("ru_usn_cash_source_uq",vec!["org_id","source_entry_id"],"lot_lattice_id IS NULL")]);
    vec![lot, journal, book]
}

pub(crate) fn constraints(name: &str) -> String {
    let mut sql = String::new();
    if !matches!(
        name,
        "ru_usn_kudir_lot_lattice" | "ru_usn_lot_event" | "ru_usn_kudir_entry"
    ) {
        return sql;
    }
    sql.push_str(
        ",\n    FOREIGN KEY (org_id,filing_unit_id) REFERENCES tax_filing_unit(org_id,id)",
    );
    if name == "ru_usn_kudir_lot_lattice" {
        sql.push_str(",\n    CHECK (qty_rec_micro >= 0 AND sold_qty_cum_micro >= 0 AND written_off_qty_micro >= 0 AND cost_net_minor >= 0 AND input_vat_minor >= 0 AND paid_cum_minor >= 0 AND recognized_net_cum_minor >= 0 AND recognized_vat_cum_minor >= 0),\n    CHECK (gross_tot_minor = cost_net_minor + input_vat_minor AND is_received_in_stock = (received_on IS NOT NULL)),\n    CHECK (NOT is_received_in_stock OR (qty_rec_micro > 0 AND sold_qty_cum_micro <= qty_rec_micro - written_off_qty_micro AND paid_cum_minor <= gross_tot_minor))");
    } else {
        sql.push_str(",\n    FOREIGN KEY (org_id,filing_unit_id,lot_lattice_id) REFERENCES ru_usn_kudir_lot_lattice(org_id,filing_unit_id,id),\n    FOREIGN KEY (org_id,tax_event_id) REFERENCES tax_event(org_id,id),\n    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id)");
        if name == "ru_usn_lot_event" {
            sql.push_str(
                ",\n    FOREIGN KEY (org_id,source_line_id) REFERENCES doc_line(org_id,id)",
            );
        }
    }
    sql
}

/// Emit the same table definitions, indexes, permissions and WORM guards as fresh installation.
pub fn upgrade_sql(postgres: bool) -> Result<String, SchemaGenError> {
    tables()
        .iter()
        .map(if postgres {
            DualDbDdlCompiler::compile_pg19
        } else {
            DualDbDdlCompiler::compile_sqlite_strict
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::upgrade_sql;

    #[test]
    fn simplified_tax_upgrade_matches_both_checked_in_artifacts()
    -> Result<(), Box<dyn std::error::Error>> {
        let pg = upgrade_sql(true)?;
        let sqlite = upgrade_sql(false)?;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert_eq!(
            pg,
            std::fs::read_to_string(
                root.join("migrations/pg/0014_ru_usn_20m_thresholds_and_kudir_lattice.sql"),
            )?
        );
        assert_eq!(
            sqlite,
            crate::release_identifiers::strict(
                &std::fs::read_to_string(
                    root.join("migrations/sqlite/0014_ru_usn_20m_thresholds_and_kudir_lattice.sql"),
                )?,
                18
            )
        );
        for table in [
            "ru_usn_kudir_lot_lattice",
            "ru_usn_lot_event",
            "ru_usn_kudir_entry",
        ] {
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
            )));
            assert!(sqlite.contains(&format!("CREATE TABLE IF NOT EXISTS {table}")));
        }
        for table in ["ru_usn_lot_event", "ru_usn_kudir_entry"] {
            assert!(pg.contains(&format!("BEFORE UPDATE OR DELETE ON public.{table}")));
            assert!(sqlite.contains(&format!("BEFORE DELETE ON {table}")));
        }
        Ok(())
    }
}
