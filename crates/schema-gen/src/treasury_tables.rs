//! Cash-flow budget commitments, payment requests, contracts and their dated installments.
use crate::{
    LogicalType::{
        BusinessDate, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        UnixEpochMsI64 as Int,
    },
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

const SNAP: &str = "trs_cash_forecast_snap";
const LIMIT: &str = "trs_bdds_limit";
const REQUEST: &str = "trs_payment_request";
const CONTRACT: &str = "trs_financial_contract";
const SCHEDULE: &str = "trs_contract_schedule";

pub(super) fn tables() -> Vec<TableSpec> {
    let policy = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let currency = req("currency_code", Text)
        .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code");
    vec![
        tbl(LIMIT, vec![
            currency.clone(),
            req("limit_minor", Minor).with_check("limit_minor BETWEEN 0 AND 999999999999999"),
            req("reserved_minor", Minor).with_check("reserved_minor BETWEEN 0 AND 999999999999999"),
            req("consumed_minor", Minor).with_check("consumed_minor BETWEEN 0 AND 999999999999999"),
            req("policy", Text).with_check("policy IN ('SIGNAL','BLOCKING_ESCALATE')"),
        ], policy, vec![]),
        tbl(REQUEST, vec![
            req("limit_id", Id), req("payer_account_id", Id), req("payee_id", Id), req("initiator_principal_id", Id),
            req("payee_account", Text), currency.clone(),
            opt("earmarked_contract", Id),
            req("planned_day", BusinessDate), req("statutory_priority_21", Int).with_check("statutory_priority_21 BETWEEN 1 AND 5"),
            req("priority_bucket", Int).with_check("priority_bucket BETWEEN 0 AND 255"),
            req("amount_minor", Minor).with_check("amount_minor BETWEEN 1 AND 999999999999999"),
            req("settled_rows_jcs", crate::LogicalType::SignedJcsText).with_default("'{}'", "'{}'"),
            req("paid_minor", Minor).with_check("paid_minor BETWEEN 0 AND amount_minor"),
            req("state", Text).with_check("state IN ('DRAFT','BEC_HOLD','ESCALATED_CFO','APPROVED_IN_CALENDAR','PARTIALLY_PAID','PAID','CANCELLED')"),
            req("bec_quarantine_hold", Int).with_check("bec_quarantine_hold IN (0,1)").with_default("0","0"),
        ], policy, vec![]),
        tbl(CONTRACT, vec![
            req("account_id", Id), req("contract_kind", Text).with_check("contract_kind IN ('TERM_LOAN','CREDIT_LINE','OVERDRAFT','LEASING_FSBU25','DEPOSIT_CALLABLE','DEPOSIT_IRREVOCABLE','INTERCOMPANY_LOAN')"),
            req("side", Text).with_check("side IN ('LENDER','BORROWER')"), currency.clone(),
            req("principal_minor", Minor).with_check("principal_minor BETWEEN 1 AND 999999999999999"),
            req("start_day", BusinessDate), req("maturity_day", BusinessDate).with_check("maturity_day > start_day"),
            req("rate_nano", Int).with_check("rate_nano >= 0"), req("day_basis", Int).with_check("day_basis BETWEEN 1 AND 65535"),
            req("rounding_mode", Text).with_check("rounding_mode IN ('HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP')"),
        ], policy, vec![]),
        tbl(SCHEDULE, vec![
            req("contract_id", Id), req("due_day", BusinessDate), currency.clone(),
            req("principal_minor", Minor).with_check("principal_minor BETWEEN 0 AND 999999999999999"),
            req("interest_minor", Minor).with_check("interest_minor BETWEEN 0 AND 999999999999999"),
            opt("request_id", Id),
        ], policy, vec![uq("trs_contract_schedule_day_uq", vec!["org_id","contract_id","due_day"])]),
        tbl(SNAP, vec![
            req("as_of_day", BusinessDate),
            req("horizon_days", Int).with_check("horizon_days IN (30, 90)"),
            currency, req("free_cash_b0_minor", Minor),
            req("ens_upcoming_reserve_minor", Minor).with_check("ens_upcoming_reserve_minor >= 0"),
            req("min_balance_p10_minor", Minor), req("min_balance_p50_minor", Minor),
            req("min_balance_p90_minor", Minor),
            opt("first_gap_p10_day", BusinessDate), opt("first_gap_p50_day", BusinessDate),
            opt("first_gap_p90_day", BusinessDate),
            req("daily_series_jcs", crate::LogicalType::SignedJcsText),
            req("narrative_summary_ru", Text),
            req("drilldown_trace_jcs", crate::LogicalType::SignedJcsText),
            req("gap_cover_plan_jcs", crate::LogicalType::SignedJcsText),
        ], MutabilityPolicy::AppendOnlyWorm, vec![]),
    ]
}

pub(super) fn append_constraints(name: &str, ddl: &mut String) -> bool {
    let references: &[(&str, &str)] = match name {
        SNAP => {
            ddl.push_str(",\n    CHECK (min_balance_p10_minor <= min_balance_p50_minor AND min_balance_p50_minor <= min_balance_p90_minor)");
            &[]
        }
        LIMIT => {
            ddl.push_str(",\n    CHECK (reserved_minor + consumed_minor <= 999999999999999)");
            &[]
        }
        REQUEST => {
            ddl.push_str(",\n    CHECK ((bec_quarantine_hold = 1) = (state = 'BEC_HOLD')),\n    CHECK (substr(id, 1, 4) = 'pay_'),\n    CHECK ((state = 'PAID') = (paid_minor = amount_minor)),\n    CHECK (state = 'CANCELLED' OR (state = 'PARTIALLY_PAID') = (paid_minor > 0 AND paid_minor < amount_minor))");
            &[
                ("limit_id", LIMIT),
                ("payer_account_id", "bnk_account"),
                ("payee_id", "party_party"),
            ]
        }
        CONTRACT => &[("account_id", "bnk_account")],
        SCHEDULE => &[("contract_id", CONTRACT), ("request_id", REQUEST)],
        _ => return false,
    };
    for (column, parent) in references {
        ddl.push_str(&format!(",\n    FOREIGN KEY (org_id, {column}) REFERENCES {parent} (org_id, id) ON DELETE RESTRICT"));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError};

    #[test]
    fn forecast_snap_dual_db_ddl_smoke_test() -> Result<(), Box<dyn std::error::Error>> {
        let spec = crate::baseline_table_specs()
            .into_iter()
            .find(|table| table.name == SNAP)
            .ok_or("forecast table missing")?;
        let pg = DualDbDdlCompiler::compile_pg19(&spec)?;
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
        for ddl in [&pg, &sqlite] {
            assert!(ddl.contains("CHECK (horizon_days IN (30, 90))"));
            assert!(ddl.contains("CHECK (min_balance_p10_minor <= min_balance_p50_minor AND min_balance_p50_minor <= min_balance_p90_minor)"));
            for column in [
                "first_gap_p10_day",
                "first_gap_p50_day",
                "first_gap_p90_day",
            ] {
                let line = ddl
                    .lines()
                    .find(|line| line.trim_start().starts_with(column))
                    .ok_or("gap day missing")?;
                assert!(!line.contains("NOT NULL"));
            }
        }
        assert!(sqlite.contains(") STRICT;"));
        assert!(pg.contains(
            "CALL axioma.install_paired_force_rls('public', 'trs_cash_forecast_snap', 'org_id'"
        ));
        let installer = include_str!(
            "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        assert!(installer.contains("FORCE ROW LEVEL SECURITY"));
        assert!(installer.contains("AS PERMISSIVE FOR SELECT TO axioma_app"));
        assert!(installer.contains("AS RESTRICTIVE FOR ALL TO axioma_app"));
        Ok(())
    }

    #[test]
    fn treasury_request_smoke_schema_ddl() -> Result<(), SchemaGenError> {
        let specs = tables();
        assert_eq!(
            specs.iter().map(|s| s.name).collect::<Vec<_>>(),
            [LIMIT, REQUEST, CONTRACT, SCHEDULE, SNAP]
        );
        let installer = include_str!(
            "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        assert!(
            installer.contains("FORCE ROW LEVEL SECURITY")
                && installer.contains("AS RESTRICTIVE FOR ALL TO axioma_app")
        );
        let bank_pg: String = crate::bank_tables::store_tables()
            .iter()
            .map(DualDbDdlCompiler::compile_pg19)
            .collect::<Result<_, _>>()?;
        let bank_sq: String = crate::bank_tables::store_tables()
            .iter()
            .map(DualDbDdlCompiler::compile_sqlite_strict)
            .collect::<Result<_, _>>()?;
        for spec in specs {
            let pg = DualDbDdlCompiler::compile_pg19(&spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
            assert!(pg.contains(&format!("CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, {}, false, false)", spec.name, spec.name == SNAP)));
            assert!(sqlite.contains(") STRICT;"));
            assert!(bank_pg.contains(&pg));
            assert!(bank_sq.contains(&sqlite));
            for ddl in [pg, sqlite] {
                assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
                if spec.name == REQUEST {
                    assert!(ddl.contains("CHECK (bec_quarantine_hold IN (0,1))"));
                    assert!(
                        ddl.contains("CHECK ((bec_quarantine_hold = 1) = (state = 'BEC_HOLD'))")
                    );
                    assert!(ddl.contains(
                        "FOREIGN KEY (org_id, limit_id) REFERENCES trs_bdds_limit (org_id, id)"
                    ));
                }
                if spec.name == SCHEDULE {
                    assert!(ddl.contains("FOREIGN KEY (org_id, contract_id) REFERENCES trs_financial_contract (org_id, id)"));
                }
            }
        }
        Ok(())
    }
}
