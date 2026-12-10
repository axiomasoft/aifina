//! Tenant-scoped agent sessions, disclosure decisions and immutable tool evidence.
use crate::{
    LogicalType::{
        BoolFlag, CanonicalText, DigestBlob, MoneyMinorI64, PrefixedUlid, SignedJcsText,
        UnixEpochMsI64,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

/// Agent tables in parent-first installation order.
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let mut specs = vec![
        tbl("agt_session", vec![
            req("actor_id", PrefixedUlid),
            req("is_tainted", BoolFlag).with_default("FALSE", "0"),
            req("created_at_ms", UnixEpochMsI64),
        ], mutable, vec![]),
        tbl("agt_run", vec![
            req("session_id", PrefixedUlid),
            req("started_at_ms", UnixEpochMsI64),
            req("reserved_microcredits", MoneyMinorI64).with_default("0", "0").with_check("reserved_microcredits >= 0"),
            req("captured_microcredits", MoneyMinorI64).with_default("0", "0").with_check("captured_microcredits >= 0"),
            req("disclosed_tools_count", MoneyMinorI64)
                .with_check("disclosed_tools_count BETWEEN 0 AND 20"),
        ], mutable, vec![]),
        tbl("agt_confirmation_tokens", vec![
            req("run_id", PrefixedUlid),
            req("plan_id", PrefixedUlid),
            req("revision", MoneyMinorI64).with_check("revision BETWEEN 1 AND 4294967295"),
            req("initiator_actor_id", PrefixedUlid),
            req("plan_sha256", DigestBlob).with_check("length(plan_sha256) = 32"),
            req("token_digest", DigestBlob).with_check("length(token_digest) = 32"),
            req("expires_at_ms", UnixEpochMsI64),
            req("status", CanonicalText).with_default("'pending'", "'pending'")
                .with_check("status IN ('pending', 'committed', 'rejected', 'superseded', 'expired')"),
        ], mutable, vec![
            uq("uq_agt_confirmation_digest", vec!["org_id", "token_digest"]),
            uq("uq_agt_confirmation_revision", vec!["org_id", "plan_id", "revision"]),
            uq("uq_agt_confirmation_run", vec!["org_id", "run_id", "id"]),
        ]),
        tbl("agt_events", vec![
            req("run_id", PrefixedUlid),
            req("tool_name", CanonicalText),
            opt("confirmation_id", PrefixedUlid),
            opt("hitl_decision", CanonicalText)
                .with_check("hitl_decision IN ('approve', 'reject', 'edit_and_commit')"),
            req("created_at_ms", UnixEpochMsI64),
            req("arguments", SignedJcsText).with_check("octet_length(arguments) <= 262144"),
            opt("result", SignedJcsText).with_check("octet_length(result) <= 1048576"),
            req("metadata", SignedJcsText)
                .with_check("octet_length(arguments) + COALESCE(octet_length(result), 0) + octet_length(metadata) <= 2097152"),
        ], AppendOnlyWorm, vec![]),
    ];
    specs.extend(crate::assistant_metering_tables::tables());
    specs.extend(crate::scenario_tables::tables());
    specs
}

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "agt_session" => ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id)",
        "agt_run" => ",\n    FOREIGN KEY (org_id, session_id) REFERENCES agt_session (org_id, id)",
        "cllm_metering_records" => {
            ",\n    FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id)"
        }
        "agt_taint_envelope" => {
            ",\n    FOREIGN KEY (org_id, session_id) REFERENCES agt_session (org_id, id)"
        }
        "agt_confirmation_tokens" => {
            ",\n    FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id)"
        }
        "agt_events" => {
            ",\n    FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id),\n    FOREIGN KEY (org_id, run_id, confirmation_id) REFERENCES agt_confirmation_tokens (org_id, run_id, id),\n    CHECK ((confirmation_id IS NULL) = (hitl_decision IS NULL))"
        }
        _ => crate::scenario_tables::foreign_keys(table),
    }
}

/// Enforce history-dependent constraints that a column CHECK cannot express.
pub(crate) fn guards(table: &str, pg: bool) -> &'static str {
    match (table, pg) {
        ("agt_session", true) => "CREATE OR REPLACE TRIGGER agt_session_taint BEFORE UPDATE ON public.agt_session
FOR EACH ROW WHEN ((OLD.is_tainted AND NOT NEW.is_tainted) OR NEW.id <> OLD.id OR NEW.org_id <> OLD.org_id OR NEW.actor_id <> OLD.actor_id)
EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE OR REPLACE TRIGGER agt_session_delete BEFORE DELETE ON public.agt_session
FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
        ("agt_session", false) => "CREATE TRIGGER IF NOT EXISTS agt_session_taint BEFORE UPDATE ON agt_session
WHEN (OLD.is_tainted AND NOT NEW.is_tainted) OR NEW.id <> OLD.id OR NEW.org_id <> OLD.org_id OR NEW.actor_id <> OLD.actor_id
BEGIN SELECT RAISE(ABORT, 'ERR_SESSION_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS agt_session_delete BEFORE DELETE ON agt_session
BEGIN SELECT RAISE(ABORT, 'ERR_SESSION_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS agt_session_no_replace BEFORE INSERT ON agt_session
WHEN EXISTS (SELECT 1 FROM agt_session WHERE org_id = NEW.org_id AND id = NEW.id
AND ((is_tainted AND NOT NEW.is_tainted) OR actor_id <> NEW.actor_id))
BEGIN SELECT RAISE(ABORT, 'ERR_SESSION_IMMUTABLE'); END;\n",
        // SQLite REPLACE can remove a conflicting event without firing DELETE triggers.
        ("agt_events", false) => "CREATE TRIGGER IF NOT EXISTS agt_events_no_replace BEFORE INSERT ON agt_events
WHEN EXISTS (SELECT 1 FROM agt_events WHERE org_id = NEW.org_id AND id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
        ("agt_idempotency_records", false) => "CREATE TRIGGER IF NOT EXISTS agt_idempotency_no_replace BEFORE INSERT ON agt_idempotency_records
WHEN EXISTS (SELECT 1 FROM agt_idempotency_records WHERE org_id = NEW.org_id
AND (id = NEW.id OR receipt_id = NEW.receipt_id OR idempotency_key = NEW.idempotency_key))
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
        _ => "",
    }
}

#[test]
fn assistant_metering_and_agent_tables_dual_db_ddl_smoke() {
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
                "cllm_metering_records" => {
                    assert!(ddl.contains("FOREIGN KEY (org_id, run_id) REFERENCES agt_run"));
                    assert!(
                        ddl.contains("captured_microcredits BETWEEN 0 AND reserved_microcredits")
                    );
                    assert!(ddl.contains("(org_id, operation_key)"));
                }
                "agt_taint_envelope" => {
                    assert!(ddl.contains("FOREIGN KEY (org_id, session_id) REFERENCES agt_session"))
                }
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

#[test]
fn hitl_agent_tables_dual_db_ddl_compile() {
    use crate::{DualDbDdlCompiler, baseline_table_specs};
    let manifest = baseline_table_specs();
    for spec in tables() {
        assert!(manifest.contains(&spec));
        let pg = DualDbDdlCompiler::compile_pg19(&spec).expect("PG19 agent schema");
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec).expect("STRICT agent schema");
        assert!(sqlite.contains(") STRICT;"));
        let worm = spec.mutability == AppendOnlyWorm;
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, {worm}, false, false)",
            spec.name
        )));
        for ddl in [&pg, &sqlite] {
            match spec.name {
                "agt_session" => assert!(ddl.contains("OLD.is_tainted AND NOT NEW.is_tainted")),
                "agt_confirmation_tokens" => {
                    assert!(
                        ddl.contains(
                            "FOREIGN KEY (org_id, run_id) REFERENCES agt_run (org_id, id)"
                        )
                    );
                    assert!(ddl.contains("length(token_digest) = 32"));
                    assert!(ddl.contains("length(plan_sha256) = 32"));
                    assert!(ddl.contains(
                        "status IN ('pending', 'committed', 'rejected', 'superseded', 'expired')"
                    ));
                    for key in [
                        "(org_id, token_digest)",
                        "(org_id, plan_id, revision)",
                        "(org_id, run_id, id)",
                    ] {
                        assert!(
                            ddl.lines()
                                .any(|line| line.starts_with("CREATE UNIQUE INDEX")
                                    && line.contains(key))
                        );
                    }
                    assert_eq!(
                        spec.columns
                            .iter()
                            .filter(|c| c.name.contains("token"))
                            .map(|c| c.name)
                            .collect::<Vec<_>>(),
                        ["token_digest"]
                    );
                }
                "agt_events" => {
                    assert!(ddl.contains("FOREIGN KEY (org_id, run_id, confirmation_id) REFERENCES agt_confirmation_tokens (org_id, run_id, id)"));
                    assert!(
                        ddl.contains("hitl_decision IN ('approve', 'reject', 'edit_and_commit')")
                    );
                    assert_eq!(spec.mutability, AppendOnlyWorm);
                    assert!(
                        pg.contains("BEFORE UPDATE OR DELETE") && pg.contains("BEFORE TRUNCATE")
                    );
                    assert!(
                        sqlite.contains("agt_events_no_replace")
                            && sqlite.contains("BEFORE DELETE")
                    );
                }
                _ => {}
            }
        }
    }
    let installer = include_str!(
        "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    for clause in [
        "FORCE ROW LEVEL SECURITY",
        "AS RESTRICTIVE FOR ALL TO axioma_app",
        "AS PERMISSIVE FOR SELECT TO axioma_app",
    ] {
        assert!(installer.contains(clause));
    }
}
