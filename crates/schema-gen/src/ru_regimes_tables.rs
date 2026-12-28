//! Single-source PG 19 & SQLite STRICT schema for RU OSNO loss pool, AUSN monthly settlement,
//! and PSN patent registry (`0015_ru_osno_ausn_psn_patents_and_tourist_tax.sql`).

use crate::{
    DualDbDdlCompiler, LogicalType as T, MutabilityPolicy, SchemaGenError, TableSpec,
    dual_db_ddl_generator::{currency_code_with_default, ix, opt, req, tbl, uq},
};

/// Filename of the RU regimes upgrade migration in each dialect.
pub const MIGRATION: &str = "0015_ru_osno_ausn_psn_patents_and_tourist_tax.sql";

/// Returns the 3 tenant-scoped RU regime tables in FK dependency order.
#[must_use]
pub fn tables() -> Vec<TableSpec> {
    use T::{
        BusinessDate as D, CanonicalText as S, MoneyMinorI64 as M, PrefixedUlid as U,
        UnixEpochMsI64 as I,
    };
    let pol = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let m = |n, c| req(n, M).with_check(c);
    let m0 = |n, c| req(n, M).with_default("0", "0").with_check(c);
    let s = |n, c| req(n, S).with_check(c);
    let s0 = |n, d, c| req(n, S).with_default(d, d).with_check(c);
    let u = req("filing_unit_id", U);

    let [o, fu] = ["org_id", "filing_unit_id"];
    let loss_cols = vec![
        u.clone(),
        req("origin_tax_year", I).with_check("origin_tax_year BETWEEN 2000 AND 2100"),
        opt("source_ledger_entry_id", U),
        currency_code_with_default("'RUB'"),
        m("original_loss_minor", "original_loss_minor > 0"),
        m0("utilized_loss_minor", "utilized_loss_minor >= 0"),
        m("remaining_loss_minor", "remaining_loss_minor >= 0"),
        s0("status", "'OPEN'", "status IN ('OPEN', 'EXHAUSTED')"),
        req("created_at_ms", I),
        req("updated_at_ms", I),
    ];
    let loss = tbl(
        "ru_tax_loss_pool",
        loss_cols,
        pol,
        vec![
            uq(
                "ru_tax_loss_pool_unit_year_uq",
                vec![o, fu, "origin_tax_year", "id"],
            ),
            ix(
                "ru_tax_loss_pool_fifo_idx",
                vec![o, fu, "status", "origin_tax_year", "id"],
            ),
        ],
    );
    let ausn_cols = vec![
        u.clone(),
        s("period_month", "length(period_month) = 7"),
        s(
            "ausn_object",
            "ausn_object IN ('INCOME_8', 'INCOME_MINUS_EXP_20')",
        ),
        currency_code_with_default("'RUB'"),
        req("bank_markup_deadline_on", D),
        opt("markup_submitted_at", I),
        m(
            "local_projected_tax_minor",
            "local_projected_tax_minor >= 0",
        ),
        opt("fns_calculated_tax_minor", M)
            .with_check("fns_calculated_tax_minor IS NULL OR fns_calculated_tax_minor >= 0"),
        m0("sfr_injury_minor", "sfr_injury_minor >= 0"),
        req("payment_due_on", D),
        s0(
            "status",
            "'DRAFT'",
            "status IN ('DRAFT', 'MARKUP_SUBMITTED', 'FNS_NOTIFIED', 'PAID', 'LOST_RIGHT')",
        ),
        req("updated_at_ms", I),
    ];
    let ausn = tbl(
        "ru_ausn_monthly_settlement",
        ausn_cols,
        pol,
        vec![
            uq("ru_ausn_monthly_period_uq", vec![o, fu, "period_month"]),
            ix(
                "ru_ausn_monthly_status_idx",
                vec![o, "status", "payment_due_on"],
            ),
        ],
    );
    let patent_cols = vec![
        u,
        s("patent_number", "length(patent_number) > 0"),
        s("oktmo", "length(oktmo) > 0"),
        s("activity_code", "length(activity_code) > 0"),
        req("valid_from", D),
        req("valid_to", D),
        currency_code_with_default("'RUB'"),
        m(
            "potential_annual_income_minor",
            "potential_annual_income_minor >= 0",
        ),
        m(
            "calculated_patent_tax_minor",
            "calculated_patent_tax_minor >= 0",
        ),
        req("pay_1_due_on", D),
        m("pay_1_minor", "pay_1_minor >= 0"),
        opt("pay_2_due_on", D),
        m0("pay_2_minor", "pay_2_minor >= 0"),
        m0(
            "insurance_reduction_1112021_minor",
            "insurance_reduction_1112021_minor >= 0",
        ),
        s0(
            "status",
            "'ACTIVE'",
            "status IN ('ACTIVE', 'COMPLETED', 'LOST_RIGHT_RETRO_USN')",
        ),
        req("updated_at_ms", I),
    ];
    let patent = tbl(
        "ru_patent_registry",
        patent_cols,
        pol,
        vec![
            uq("ru_patent_registry_number_uq", vec![o, "patent_number"]),
            ix(
                "ru_patent_registry_period_idx",
                vec![o, fu, "status", "valid_from"],
            ),
        ],
    );
    vec![loss, ausn, patent]
}

pub(crate) fn constraints(name: &str) -> String {
    if !is_ru_regimes_table(name) {
        return String::new();
    }
    let mut sql = String::from(
        ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT,\
         \n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT",
    );
    match name {
        "ru_tax_loss_pool" => sql.push_str(
            ",\n    FOREIGN KEY (org_id, source_ledger_entry_id) REFERENCES tax_ledger_entry (org_id, id) ON DELETE RESTRICT,\
             \n    CHECK (utilized_loss_minor + remaining_loss_minor = original_loss_minor),\
             \n    CHECK ((status = 'EXHAUSTED' AND remaining_loss_minor = 0) OR (status = 'OPEN' AND remaining_loss_minor > 0))",
        ),
        "ru_patent_registry" => sql.push_str(
            ",\n    CHECK (valid_to >= valid_from),\
             \n    CHECK (pay_1_minor + pay_2_minor = calculated_patent_tax_minor),\
             \n    CHECK (insurance_reduction_1112021_minor <= calculated_patent_tax_minor),\
             \n    CHECK ((pay_2_minor = 0 AND pay_2_due_on IS NULL) OR (pay_2_minor > 0 AND pay_2_due_on IS NOT NULL))",
        ),
        _ => {}
    }
    sql
}

/// Returns true iff `name` is one of the 3 RU regime operational tables.
#[must_use]
pub fn is_ru_regimes_table(name: &str) -> bool {
    matches!(
        name,
        "ru_tax_loss_pool" | "ru_ausn_monthly_settlement" | "ru_patent_registry"
    )
}

/// Emits idempotent upgrade DDL + Paired FORCE RLS / SQLite STRICT for existing stores.
pub fn upgrade_sql(postgres: bool) -> Result<String, SchemaGenError> {
    let f = if postgres {
        DualDbDdlCompiler::compile_pg19
    } else {
        DualDbDdlCompiler::compile_sqlite_strict
    };
    tables().iter().map(f).collect()
}

#[cfg(test)]
mod tests {
    use super::upgrade_sql;

    #[test]
    fn ru_regimes_upgrade_matches_both_checked_in_artifacts()
    -> Result<(), Box<dyn std::error::Error>> {
        let (pg, sqlite) = (upgrade_sql(true)?, upgrade_sql(false)?);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pg_sql = std::fs::read_to_string(
            root.join("migrations/pg/0015_ru_osno_ausn_psn_patents_and_tourist_tax.sql"),
        )?;
        let sq_sql = std::fs::read_to_string(
            root.join("migrations/sqlite/0015_ru_osno_ausn_psn_patents_and_tourist_tax.sql"),
        )?;
        assert_eq!(
            (pg.as_str(), sqlite.as_str()),
            (
                pg_sql.as_str(),
                crate::release_identifiers::strict(&sq_sql, 10).as_str()
            )
        );
        for t in [
            "ru_tax_loss_pool",
            "ru_ausn_monthly_settlement",
            "ru_patent_registry",
        ] {
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{t}', 'org_id'"
            )));
            assert!(sqlite.contains(&format!("CREATE TABLE IF NOT EXISTS {t}")));
        }
        Ok(())
    }
}
