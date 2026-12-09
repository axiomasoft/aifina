//! Tenant-scoped agent sessions, disclosure decisions and immutable tool evidence.
use crate::{
    LogicalType::{CanonicalText, MoneyMinorI64, PrefixedUlid, SignedJcsText, UnixEpochMsI64},
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    ru_vat_tables::{opt, req, tbl},
};

/// Agent tables in parent-first installation order.
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    vec![
        tbl("agt_session", vec![
            req("actor_id", PrefixedUlid),
            req("created_at_ms", UnixEpochMsI64),
        ], mutable, vec![]),
        tbl("agt_run", vec![
            req("session_id", PrefixedUlid),
            req("started_at_ms", UnixEpochMsI64),
            req("disclosed_tools_count", MoneyMinorI64)
                .with_check("disclosed_tools_count BETWEEN 0 AND 20"),
        ], mutable, vec![]),
        tbl("agt_events", vec![
            req("run_id", PrefixedUlid),
            req("tool_name", CanonicalText),
            req("created_at_ms", UnixEpochMsI64),
            req("arguments", SignedJcsText).with_check("octet_length(arguments) <= 262144"),
            opt("result", SignedJcsText).with_check("octet_length(result) <= 1048576"),
            req("metadata", SignedJcsText)
                .with_check("octet_length(arguments) + COALESCE(octet_length(result), 0) + octet_length(metadata) <= 2097152"),
        ], AppendOnlyWorm, vec![]),
    ]
}

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "agt_session" => ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id)",
        "agt_run" => ",\n    FOREIGN KEY (org_id, session_id) REFERENCES agt_session (org_id, id)",
        "agt_events" => ",\n    FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id)",
        _ => "",
    }
}

#[test]
fn agent_tables_dual_db_ddl_smoke() {
    use crate::{DualDbDdlCompiler, baseline_table_specs};
    let manifest = baseline_table_specs();
    for compile in [
        DualDbDdlCompiler::compile_pg19,
        DualDbDdlCompiler::compile_sqlite_strict,
    ] {
        for t in tables() {
            assert!(manifest.contains(&t) && t.rls.tenant_scoped);
            let ddl = compile(&t).expect("agent table compiles");

            match t.name {
                "agt_session" => {
                    assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"))
                }
                "agt_run" => {
                    assert!(ddl.contains(
                        "FOREIGN KEY (org_id, session_id) REFERENCES agt_session (org_id, id)"
                    ));
                    assert!(ddl.contains("disclosed_tools_count BETWEEN 0 AND 20"));
                }
                "agt_events" => {
                    assert!(
                        ddl.contains(
                            "FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id)"
                        )
                    );
                    assert_eq!(t.mutability, AppendOnlyWorm);
                    assert!(t.columns.iter().any(|c| c.name == "result" && c.nullable));
                    for guard in [
                        "octet_length(arguments) <= 262144",
                        "octet_length(result) <= 1048576",
                        "octet_length(metadata) <= 2097152",
                    ] {
                        assert!(ddl.contains(guard));
                    }
                }
                _ => {}
            }
        }
    }
}
