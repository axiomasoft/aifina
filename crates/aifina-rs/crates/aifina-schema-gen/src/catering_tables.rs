//! Restaurant closure, stock evidence and annual catering decision storage.
use crate::{
    LogicalType::{
        BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Int, PrefixedUlid as Id,
        SignedJcsText as Jcs,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};
const SHIFT: &str = "resto_shift_report";
const KITCHEN: &str = "resto_kitchen_consumption_doc";
const STATUS: &str = "resto_catering_149_status";

/// Parent-first specs shared by fresh databases and forward upgrades.
pub fn tables() -> Vec<TableSpec> {
    let shift = tbl(
        SHIFT,
        vec![
            req("tenant_id", Id),
            req("external_shift_ulid", Id).with_check("substr(external_shift_ulid,1,4)='ext_'"),
            req("shift_part_seq", Int).with_check("shift_part_seq>=0"),
            req("source_digest", Text),
            req("kkt_reg_number", Text),
            req("fn_number", Text),
            req("z_report_number", Int),
            req("economic_date", Date),
            req("currency", Text).with_check("length(currency)=3"),
            req("own_minor", Int),
            req("resale_minor", Int),
            req("gift_advance_minor", Int),
            req("own_refund_minor", Int),
            req("resale_refund_minor", Int),
            req("cash_minor", Int),
            req("card_minor", Int),
            req("sbp_minor", Int),
            req("offset_1215_minor", Int),
            req("credit_1216_minor", Int),
            req("refunds_jcs", Jcs),
            req("slips_jcs", Jcs),
            req("original_doc_ref", Text),
            req("journal_id", Id),
        ],
        AppendOnlyWorm,
        vec![uq(
            "uq_resto_shift_part",
            vec!["org_id", "external_shift_ulid", "shift_part_seq"],
        )],
    );
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let event_kind =
        "event_kind IN ('resto.kitchen_consumption.v1','resto.inventory_sheet.finalized.v1')";
    let kitchen = tbl(
        KITCHEN,
        vec![
            req("tenant_id", Id),
            req("event_kind", Text).with_check(event_kind),
            req("external_doc_ref", Text),
            req("shift_part_id", Id),
            req("warehouse_id", Id),
            req("economic_date", Date),
            req("original_doc_ref", Text),
            req("source_digest", Text),
            req("lines_jcs", Jcs),
            req("valuation_status", Text),
            opt("cost_minor", Int),
            opt("currency", Text),
            opt("valuation_ref", Text),
            opt("journal_id", Id),
        ],
        mutable,
        vec![uq(
            "uq_resto_doc",
            vec!["org_id", "event_kind", "external_doc_ref"],
        )],
    );
    let status = tbl(
        STATUS,
        vec![
            req("tenant_id", Id),
            req("tax_year", Int),
            req("source_year", Int).with_check("source_year=tax_year-1"),
            req("region", Text),
            opt("annual_totals_ref", Text),
            opt("filed_rsv_ref", Text),
            opt("income_minor", Int),
            opt("own_net_minor", Int),
            opt("rsv_wage_minor", Int),
            opt("base_digest", Text),
            opt("region_digest", Text),
            req("decision", Text)
                .with_check("decision IN ('ELIGIBLE','INELIGIBLE','INDETERMINATE')"),
            opt("valid_through", Date),
            opt("forecast_date", Date),
            opt("switch_date", Date),
        ],
        mutable,
        vec![uq("uq_resto_catering_year", vec!["org_id", "tax_year"])],
    );
    vec![shift, kitchen, status]
}
pub(crate) fn constraints(name: &str, out: &mut String) {
    match name {
        SHIFT=>{
            // Bound every operand before adding: SQLite otherwise promotes overflowing INTEGER to REAL.
            for col in ["own_minor","resale_minor","gift_advance_minor","own_refund_minor","resale_refund_minor","offset_1215_minor","credit_1216_minor","cash_minor","card_minor","sbp_minor"] {
                let min=if matches!(col,"cash_minor"|"card_minor"|"sbp_minor") {"-999999999999999"} else {"0"};
                out.push_str(&format!(", CHECK ({col} BETWEEN {min} AND 999999999999999)"));
            }
            out.push_str(", CHECK (substr(id,1,4)='ext_'), CHECK (own_minor+resale_minor+gift_advance_minor-own_refund_minor-resale_refund_minor=cash_minor+card_minor+sbp_minor+offset_1215_minor+credit_1216_minor)");
        },
        KITCHEN=>out.push_str(", FOREIGN KEY (org_id,warehouse_id) REFERENCES cst_record(org_id,id), FOREIGN KEY (org_id,shift_part_id) REFERENCES resto_shift_report(org_id,id), CHECK ((valuation_status='PENDING_VALUATION' AND cost_minor IS NULL AND journal_id IS NULL AND valuation_ref IS NULL) OR (valuation_status='POSTED' AND cost_minor IS NOT NULL AND cost_minor>=0 AND currency IS NOT NULL AND length(currency)=3 AND valuation_ref IS NOT NULL AND journal_id IS NOT NULL))"),
        STATUS=>out.push_str(", CHECK (decision<>'INDETERMINATE' OR (switch_date IS NULL AND forecast_date IS NULL)), CHECK (decision='INDETERMINATE' OR (base_digest IS NOT NULL AND region_digest IS NOT NULL AND income_minor>0 AND income_minor IS NOT NULL AND own_net_minor IS NOT NULL AND rsv_wage_minor IS NOT NULL AND annual_totals_ref IS NOT NULL AND filed_rsv_ref IS NOT NULL))"),
        _=>return,
    }
    out.push_str(", FOREIGN KEY (org_id) REFERENCES core_organization(id)");
    if name != STATUS {
        out.push_str(", FOREIGN KEY (org_id,journal_id) REFERENCES fin_entry_seal(org_id,entry_id) DEFERRABLE INITIALLY DEFERRED");
    }
}

#[test]
fn resto_table_parity() -> Result<(), crate::SchemaGenError> {
    use crate::{DualDbDdlCompiler, baseline_table_specs};
    let specs = baseline_table_specs();
    for (name, key, check) in [
        (
            SHIFT,
            "org_id, external_shift_ulid, shift_part_seq",
            "resale_refund_minor=cash_minor",
        ),
        (
            KITCHEN,
            "org_id, event_kind, external_doc_ref",
            "cost_minor IS NULL AND journal_id IS NULL",
        ),
        (STATUS, "org_id, tax_year", "source_year=tax_year-1"),
    ] {
        let table = specs.iter().find(|t| t.name == name).ok_or_else(|| {
            crate::SchemaGenError::InvalidTableSpec {
                table: name.into(),
                detail: "missing from baseline".into(),
            }
        })?;
        let pg = DualDbDdlCompiler::compile_pg19(table)?;
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(table)?;
        for ddl in [&pg, &sqlite] {
            assert!(
                ddl.contains("CREATE UNIQUE INDEX")
                    && ddl.contains(key)
                    && ddl.contains(check)
                    && ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization")
            );
        }
        assert!(sqlite.contains(") STRICT;"));
        assert!(pg.contains("AS RESTRICTIVE FOR ALL TO axioma_app USING (tenant_id ="));
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
        )));
        let policy = include_str!(
            "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for term in [
            "ENABLE ROW LEVEL SECURITY",
            "FORCE ROW LEVEL SECURITY",
            "TO axioma_app",
        ] {
            assert!(policy.contains(term));
        }
    }
    Ok(())
}
