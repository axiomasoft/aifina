//! Versioned lease terms and immutable, tenant-scoped installment rows.
use crate::{
    LogicalType::{
        BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        UnixEpochMsI64 as Int,
    },
    MutabilityPolicy::AppendOnlyWorm,
    TableSpec,
    asset_tables::currency,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

const CONTRACT: &str = "fa_lease_contract";
const SCHEDULE: &str = "fa_lease_schedule";

/// Contract revisions precede their immutable service-period schedules.
pub fn tables() -> Vec<TableSpec> {
    let contract = tbl(
        CONTRACT,
        vec![
            req("lease_contract_id", Id),
            req("asset_id", Id),
            currency(),
            req("revision_seq", Int).with_check("revision_seq > 0"),
            req("effective_on", Date),
            req("accounting_mode", Text).with_check(
                "accounting_mode IN ('DISCOUNTED','PPA_UNDISCOUNTED_SME','SHORT_OR_LOW_VALUE_001')",
            ),
            req("payment_timing", Text).with_check("payment_timing IN ('ADVANCE','ARREARS')"),
            req("discount_method", Text)
                .with_check("discount_method IN ('MONTHLY_NOMINAL','DAILY_ACT_365','XIRR_EXACT')"),
            req("rounding_mode", Text).with_check(
                "rounding_mode IN ('HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP')",
            ),
            opt("annual_rate_num", Int),
            opt("annual_rate_den", Int),
            opt("implicit_pv_minor", Minor),
            req("opening_rou_minor", Minor).with_check("opening_rou_minor >= 0"),
            req("opening_liability_minor", Minor).with_check("opening_liability_minor >= 0"),
        ],
        AppendOnlyWorm,
        vec![],
    );
    let schedule = tbl(
        SCHEDULE,
        vec![
            req("lease_contract_id", Id),
            req("revision_seq", Int).with_check("revision_seq > 0"),
            req("period_no", Int).with_check("period_no > 0"),
            req("period_start", Date),
            req("period_until", Date),
            req("net_minor", Minor).with_check("net_minor >= 0"),
            req("vat_minor", Minor).with_check("vat_minor >= 0"),
            req("rent_expense_minor", Minor),
            req("opening_liability_minor", Minor),
            req("interest_minor", Minor),
            req("principal_minor", Minor),
            req("closing_liability_minor", Minor),
            req("opening_rou_minor", Minor),
            req("depreciation_minor", Minor),
            req("closing_rou_minor", Minor),
        ],
        AppendOnlyWorm,
        vec![uq(
            "fa_lease_schedule_period_uq",
            vec!["org_id", "lease_contract_id", "revision_seq", "period_no"],
        )],
    );
    let state = tbl(
        "fa_lease_state",
        vec![
            req("version", Int).with_check("version > 0"),
            req("state_jcs", Text),
        ],
        crate::MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        vec![],
    );
    vec![contract, schedule, state]
}

pub(super) fn constraints(table: &str) -> &'static str {
    match table {
        CONTRACT => ",
    FOREIGN KEY (org_id, asset_id, currency_code) REFERENCES fa_asset (org_id, id, currency_code),
    UNIQUE (org_id, lease_contract_id, revision_seq),
    UNIQUE (org_id, id, asset_id, currency_code),
    FOREIGN KEY (org_id, lease_contract_id, asset_id, currency_code)
        REFERENCES fa_lease_contract (org_id, id, asset_id, currency_code),
    CHECK ((revision_seq = 1) = (lease_contract_id = id)),
    CHECK ((discount_method = 'XIRR_EXACT') = (implicit_pv_minor IS NOT NULL)),
    CHECK (implicit_pv_minor IS NULL OR implicit_pv_minor > 0),
    CHECK ((discount_method <> 'XIRR_EXACT') = (annual_rate_num IS NOT NULL)),
    CHECK ((discount_method <> 'XIRR_EXACT') = (annual_rate_den IS NOT NULL)),
    CHECK (annual_rate_num >= 0 AND annual_rate_den > 0),
    CHECK (accounting_mode <> 'SHORT_OR_LOW_VALUE_001' OR (opening_liability_minor = 0 AND opening_rou_minor = 0))",
        SCHEDULE => ",
    FOREIGN KEY (org_id, lease_contract_id, revision_seq) REFERENCES fa_lease_contract (org_id, lease_contract_id, revision_seq),
    CHECK (period_until > period_start),
    CHECK (opening_liability_minor >= 0 AND closing_liability_minor >= 0 AND interest_minor >= 0),
    CHECK (rent_expense_minor IN (0, net_minor)),
    CHECK (net_minor - rent_expense_minor - interest_minor = principal_minor),
    CHECK (opening_liability_minor - closing_liability_minor = principal_minor),
    CHECK (opening_rou_minor >= 0 AND depreciation_minor >= 0 AND closing_rou_minor >= 0),
    CHECK (opening_rou_minor - closing_rou_minor = depreciation_minor)",
        "fa_lease_state" => ",\n    FOREIGN KEY (org_id, id) REFERENCES fa_lease_contract (org_id, id)",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn lease_schema_check_constraints_and_rls_parity() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        let installer = include_str!(
            "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for policy in [
            "ALTER TABLE %s FORCE ROW LEVEL SECURITY",
            "AS RESTRICTIVE FOR ALL TO axioma_app",
            "AS PERMISSIVE FOR SELECT TO axioma_app",
        ] {
            assert!(installer.contains(policy));
        }
        for spec in tables() {
            assert_eq!(baseline.iter().filter(|t| t.name == spec.name).count(), 1);
            let pg = DualDbDdlCompiler::compile_pg19(&spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
            let immutable = spec.name != "fa_lease_state";
            assert!(pg.contains(&format!("CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, {immutable}, false, false)", spec.name)));
            assert!(sqlite.contains(") STRICT;"));
            for ddl in [pg, sqlite] {
                let checks: &[&str] = if spec.name == CONTRACT {
                    &[
                        "FOREIGN KEY (org_id, asset_id, currency_code) REFERENCES fa_asset (org_id, id, currency_code)",
                        "UNIQUE (org_id, lease_contract_id, revision_seq)",
                        "CHECK (rounding_mode IN ('HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP'))",
                    ]
                } else if spec.name == "fa_lease_state" {
                    &["FOREIGN KEY (org_id, id) REFERENCES fa_lease_contract (org_id, id)"]
                } else {
                    &[
                        "CREATE UNIQUE INDEX IF NOT EXISTS fa_lease_schedule_period_uq",
                        "(org_id, lease_contract_id, revision_seq, period_no)",
                        "FOREIGN KEY (org_id, lease_contract_id, revision_seq) REFERENCES fa_lease_contract",
                        "CHECK (opening_liability_minor - closing_liability_minor = principal_minor)",
                        "CHECK (opening_rou_minor - closing_rou_minor = depreciation_minor)",
                    ]
                };
                for check in checks {
                    assert!(ddl.contains(check), "{check}");
                }
            }
        }
        Ok(())
    }
}
