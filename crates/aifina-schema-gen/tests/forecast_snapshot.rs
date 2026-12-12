//! Forecast storage contract across the baseline and both deployed bank migrations.
use aifina_schema_gen::{
    DualDbDdlCompiler, LogicalType::*, MutabilityPolicy, baseline_table_specs,
};

const SNAP: &str = "trs_cash_forecast_snap";

#[test]
fn forecast_snapshot_spec_and_deployed_ddl() -> Result<(), Box<dyn std::error::Error>> {
    let specs = baseline_table_specs();
    let names: Vec<_> = specs.iter().map(|t| t.name).collect();
    assert_eq!(names.iter().filter(|&&name| name == SNAP).count(), 1);
    let order = ["trs_contract_schedule", SNAP, "trs_budget_scope"];
    assert!(names.windows(3).any(|w| w == order));
    let spec = specs
        .iter()
        .find(|t| t.name == SNAP)
        .ok_or("missing snapshot")?;
    assert_eq!(spec.mutability, MutabilityPolicy::AppendOnlyWorm);
    assert_eq!(spec.primary_key, ["org_id", "id"]);
    let expected = [
        ("id", PrefixedUlid, false),
        ("org_id", PrefixedUlid, false),
        ("as_of_day", BusinessDate, false),
        ("horizon_days", UnixEpochMsI64, false),
        ("currency_code", CanonicalText, false),
        ("free_cash_b0_minor", MoneyMinorI64, false),
        ("ens_upcoming_reserve_minor", MoneyMinorI64, false),
        ("min_balance_p10_minor", MoneyMinorI64, false),
        ("min_balance_p50_minor", MoneyMinorI64, false),
        ("min_balance_p90_minor", MoneyMinorI64, false),
        ("first_gap_p10_day", BusinessDate, true),
        ("first_gap_p50_day", BusinessDate, true),
        ("first_gap_p90_day", BusinessDate, true),
        ("daily_series_jcs", SignedJcsText, false),
        ("narrative_summary_ru", CanonicalText, false),
        ("drilldown_trace_jcs", SignedJcsText, false),
        ("gap_cover_plan_jcs", SignedJcsText, false),
    ];
    assert_eq!(spec.columns.len(), expected.len());
    for (column, (name, ty, nullable)) in spec.columns.iter().zip(expected) {
        assert_eq!(
            (column.name, &column.ty, column.nullable),
            (name, &ty, nullable)
        );
    }

    let pg = DualDbDdlCompiler::compile_pg19(spec)?;
    let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
    for (ddl, deployed, prefix) in [
        (
            &pg,
            include_str!("../../aifina-store-pg/sql/treasury/bank.sql"),
            "public.",
        ),
        (
            &sqlite,
            include_str!("../../aifina-store-sqlite/sql/treasury/bank.sql"),
            "",
        ),
    ] {
        let header = format!("CREATE TABLE IF NOT EXISTS {prefix}{SNAP} (");
        let installed = deployed
            .split_once(&header)
            .ok_or("missing deployed snapshot")?
            .1;
        let compiled = ddl.strip_prefix(&header).ok_or("wrong snapshot name")?;
        // SQLite bank.sql predates SDK lexical ULID checks. Allow only that
        // difference, and compare the entire remaining body and WORM guards.
        if prefix.is_empty() {
            let mut stored = installed.trim_start().lines();
            let mut generated = compiled.trim_start().lines();
            for id in ["id", "org_id"] {
                let old = stored.next().ok_or(id)?.trim();
                let new = generated.next().ok_or(id)?.trim();
                let start = format!(
                    "{id} TEXT NOT NULL COLLATE BINARY CHECK (length({id}) BETWEEN 30 AND 31"
                );
                assert!(
                    new.starts_with(&start) && new.contains(&format!("substr({id}, -26) NOT GLOB"))
                );
                assert!(old == new || old == format!("{start}),"));
            }
            assert!(generated.all(|line| stored.next() == Some(line)));
        } else {
            assert!(installed.starts_with(compiled));
        }
        let positions = order
            .map(|name| deployed.find(&format!("CREATE TABLE IF NOT EXISTS {prefix}{name} (")));
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        for clause in [
            "PRIMARY KEY (org_id, id)",
            "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            "CHECK (horizon_days IN (30, 90))",
            "CHECK (ens_upcoming_reserve_minor >= 0)",
            "CHECK (min_balance_p10_minor <= min_balance_p50_minor AND min_balance_p50_minor <= min_balance_p90_minor)",
        ] {
            assert!(ddl.contains(clause), "{clause}");
        }
        for field in [
            "first_gap_p10_day",
            "first_gap_p50_day",
            "first_gap_p90_day",
        ] {
            let line = ddl
                .lines()
                .find(|l| l.trim_start().starts_with(field))
                .ok_or(field)?;
            assert!(line.contains(&format!("{field} IS NULL OR")) && !line.contains("NOT NULL"));
        }
    }
    for field in [
        "daily_series_jcs",
        "drilldown_trace_jcs",
        "gap_cover_plan_jcs",
    ] {
        assert!(pg.contains(&format!("CHECK (({field}::jsonb IS NOT NULL))")));
        assert!(sqlite.contains(&format!("CHECK (json_valid({field}) = 1)")));
    }
    assert!(pg.contains("CALL axioma.install_paired_force_rls('public', 'trs_cash_forecast_snap', 'org_id', NULL, NULL, true, false, false);"));
    for (event, level) in [
        ("UPDATE OR DELETE", "ROW"),
        ("UPDATE OR DELETE", "STATEMENT"),
        ("TRUNCATE", "STATEMENT"),
    ] {
        assert!(pg.contains(&format!("BEFORE {event} ON public.{SNAP} FOR EACH {level} EXECUTE FUNCTION axioma.fn_worm_append_only_guard()")));
    }
    assert!(sqlite.contains(") STRICT;"));
    for event in ["UPDATE", "DELETE"] {
        assert!(sqlite.contains(&format!(
            "BEFORE {event} ON {SNAP} BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE')"
        )));
    }
    Ok(())
}
