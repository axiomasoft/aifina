//! Forward migration schema for versioned budget publications, split counters, and operation logs.
//!
//! Kept outside the published `0003` / `bank.sql` artifacts so historical migrations remain
//! byte-for-byte reproducible while preserving all existing `trs_bdds_limit`, `trs_budget_scope`,
//! and `trs_payment_request` keys and references.

use crate::{
    DualDbDdlCompiler,
    LogicalType::{
        BusinessDate, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        SignedJcsText, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy, SchemaGenError, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

/// Forward migration filename shared by both database dialects.
pub const MIGRATION: &str = "0018_treasury_budget_versions_and_split_counters.sql";
/// Schema contract version written by this forward migration.
pub const SCHEMA_VERSION: i64 = 1;

/// Immutable revision history table for budget publications.
pub const REVISION: &str = "trs_budget_revision";
/// Mutable 1:1 counter extension distinguishing unknown (`NULL`) from verified zero (`0`).
pub const COUNTER: &str = "trs_budget_counter";
/// Append-only operation attempt/result ledger keyed uniquely per organization and attempt key.
pub const OPERATION_LOG: &str = "trs_budget_operation_log";
/// Append-only binding linking each payment request to the exact budget revision it used.
pub const REQUEST_REVISION: &str = "trs_payment_request_revision";

const MAX_MINOR: &str = "999999999999999";

/// Parent-first table specifications for budget versioning and independent counters.
pub fn tables() -> Vec<TableSpec> {
    let currency = req("currency_code", Text)
        .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code");
    let digest = req("intent_digest", Text)
        .with_check("length(intent_digest) = 71 AND substr(intent_digest, 1, 7) = 'sha256:'");
    let attempt_key = req("attempt_key", Text).with_check("length(trim(attempt_key)) > 0");
    let schema_ver = req("schema_version", Int)
        .with_check("schema_version >= 1")
        .with_default("1", "1");
    let policy_check = "policy IN ('SIGNAL','BLOCKING_ESCALATE')";
    let exec_policy_check = "execution_policy IN ('SIGNAL','BLOCKING_ESCALATE')";

    let revision = tbl(
        REVISION,
        vec![
            req("limit_id", Id),
            req("revision_no", Int).with_check("revision_no >= 1"),
            schema_ver.clone(),
            req("period_month", Text).with_check("length(period_month) = 7"),
            req("period_start_day", BusinessDate),
            req("period_end_day", BusinessDate),
            currency.clone(),
            req("plan_limit_minor", Minor)
                .with_check("plan_limit_minor BETWEEN 0 AND 999999999999999"),
            opt("execution_limit_minor", Minor)
                .with_check("execution_limit_minor BETWEEN 0 AND 999999999999999"),
            req("policy", Text).with_check(policy_check),
            opt("execution_policy", Text).with_check(exec_policy_check),
            req("author_principal_id", Id),
            req("basis_ref", Text).with_check("length(trim(basis_ref)) > 0"),
            req("policy_epoch", Int).with_check("policy_epoch >= 1"),
            attempt_key.clone(),
            digest.clone(),
            req("published_at_ms", Int).with_check("published_at_ms > 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![
            uq(
                "trs_budget_revision_num_uq",
                vec!["org_id", "limit_id", "revision_no"],
            ),
            uq(
                "trs_budget_revision_attempt_uq",
                vec!["org_id", "attempt_key"],
            ),
            uq(
                "trs_budget_revision_limit_id_uq",
                vec!["org_id", "limit_id", "id"],
            ),
        ],
    );

    let counter = tbl(
        COUNTER,
        vec![
            currency,
            schema_ver.clone(),
            opt("active_revision_id", Id),
            opt("active_revision_no", Int).with_check("active_revision_no >= 1"),
            opt("request_reserved_minor", Minor)
                .with_check("request_reserved_minor BETWEEN 0 AND 999999999999999"),
            opt("execution_reserved_minor", Minor)
                .with_check("execution_reserved_minor BETWEEN 0 AND 999999999999999"),
            opt("executed_minor", Minor).with_check("executed_minor BETWEEN 0 AND 999999999999999"),
            opt("legacy_unsplit_reserved_minor", Minor)
                .with_check("legacy_unsplit_reserved_minor BETWEEN 0 AND 999999999999999"),
            req("split_status", Text)
                .with_check("split_status IN ('VERIFIED','UNSPLIT_LEGACY_HOLD')"),
            req("updated_at_ms", Int).with_check("updated_at_ms >= 0"),
        ],
        MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        vec![],
    );

    let operation_log = tbl(
        OPERATION_LOG,
        vec![
            req("limit_id", Id),
            schema_ver,
            attempt_key.clone(),
            digest,
            req("operation_kind", Text).with_check(concat!(
                "operation_kind IN ('PUBLISH_REVISION','RESERVE_REQUEST','RESERVE_EXECUTION',",
                "'RELEASE_REQUEST','RELEASE_EXECUTION','SETTLE_EXECUTION',",
                "'VERIFY_SPLIT','REJECT_DECISION')",
            )),
            opt("revision_id", Id),
            opt("expected_revision_no", Int).with_check("expected_revision_no >= 1"),
            opt("confirmed_revision_no", Int).with_check("confirmed_revision_no >= 1"),
            req("outcome", Text).with_check(
                "outcome IN ('APPLIED','CONFLICT','REJECTED_NO_EFFECT','UNSPLIT_HOLD','CURRENCY_MISMATCH')",
            ),
            opt("request_id", Id),
            req("actor_principal_id", Id),
            req("policy_epoch", Int).with_check("policy_epoch >= 1"),
            req("result_jcs", SignedJcsText),
            req("recorded_at_ms", Int).with_check("recorded_at_ms > 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![uq(
            "trs_budget_operation_attempt_uq",
            vec!["org_id", "attempt_key"],
        )],
    );

    let request_revision = tbl(
        REQUEST_REVISION,
        vec![
            req("limit_id", Id),
            req("revision_id", Id),
            attempt_key,
            req("bound_at_ms", Int).with_check("bound_at_ms > 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![uq(
            "trs_payment_request_rev_attempt_uq",
            vec!["org_id", "attempt_key"],
        )],
    );

    vec![revision, counter, operation_log, request_revision]
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) {
    match name {
        REVISION => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'brv_')");
            ddl.push_str(",\n    CHECK (substr(period_start_day, 1, 7) = period_month AND period_end_day > period_start_day)");
            ddl.push_str(
                ",\n    CHECK ((execution_limit_minor IS NULL) = (execution_policy IS NULL))",
            );
            ddl.push_str(",\n    FOREIGN KEY (org_id, limit_id) REFERENCES trs_bdds_limit (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
        }
        COUNTER => {
            ddl.push_str(
                ",\n    CHECK ((active_revision_id IS NULL) = (active_revision_no IS NULL))",
            );
            ddl.push_str(",\n    CHECK ((split_status = 'VERIFIED' AND request_reserved_minor IS NOT NULL AND execution_reserved_minor IS NOT NULL AND executed_minor IS NOT NULL AND legacy_unsplit_reserved_minor IS NULL) OR (split_status = 'UNSPLIT_LEGACY_HOLD' AND request_reserved_minor IS NULL AND execution_reserved_minor IS NULL AND executed_minor IS NULL AND legacy_unsplit_reserved_minor IS NOT NULL AND legacy_unsplit_reserved_minor > 0))");
            ddl.push_str(&format!(",\n    CHECK (execution_reserved_minor IS NULL OR executed_minor IS NULL OR execution_reserved_minor + executed_minor <= {MAX_MINOR})"));
            ddl.push_str(",\n    FOREIGN KEY (org_id, id) REFERENCES trs_bdds_limit (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, id, active_revision_id) REFERENCES trs_budget_revision (org_id, limit_id, id) ON DELETE RESTRICT");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
        }
        OPERATION_LOG => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'bop_')");
            ddl.push_str(",\n    FOREIGN KEY (org_id, limit_id) REFERENCES trs_bdds_limit (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, limit_id, revision_id) REFERENCES trs_budget_revision (org_id, limit_id, id) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, request_id) REFERENCES trs_payment_request (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
        }
        REQUEST_REVISION => {
            ddl.push_str(",\n    FOREIGN KEY (org_id, id) REFERENCES trs_payment_request (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, limit_id, revision_id) REFERENCES trs_budget_revision (org_id, limit_id, id) ON DELETE RESTRICT");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
        }
        _ => (),
    }
}

const BACKFILL_SQL: &str = "\nINSERT INTO trs_budget_counter (
    id, org_id, currency_code, schema_version,
    active_revision_id, active_revision_no,
    request_reserved_minor, execution_reserved_minor, executed_minor,
    legacy_unsplit_reserved_minor, split_status, updated_at_ms
)
SELECT
    l.id, l.org_id, l.currency_code, 1,
    NULL, NULL,
    CASE WHEN l.reserved_minor = 0 THEN 0 ELSE NULL END,
    CASE WHEN l.reserved_minor = 0 THEN 0 ELSE NULL END,
    CASE WHEN l.reserved_minor = 0 THEN l.consumed_minor ELSE NULL END,
    CASE WHEN l.reserved_minor > 0 THEN l.reserved_minor ELSE NULL END,
    CASE WHEN l.reserved_minor > 0 THEN 'UNSPLIT_LEGACY_HOLD' ELSE 'VERIFIED' END,
    0
FROM trs_bdds_limit l
WHERE NOT EXISTS (
    SELECT 1 FROM trs_budget_counter c WHERE c.org_id = l.org_id AND c.id = l.id
);\n";

const SQLITE_GUARDS: &str = "
CREATE TRIGGER IF NOT EXISTS trg_sqlite_budget_rev_guard
BEFORE INSERT ON trs_budget_revision
BEGIN
    SELECT RAISE(ABORT, 'ERR_BUDGET_UNSPLIT_LEGACY_HOLD')
    WHERE EXISTS (
        SELECT 1 FROM trs_budget_counter c
        WHERE c.org_id = NEW.org_id AND c.id = NEW.limit_id
          AND c.split_status = 'UNSPLIT_LEGACY_HOLD'
    );
    SELECT RAISE(ABORT, 'ERR_BUDGET_CURRENCY_MISMATCH')
    WHERE NOT EXISTS (
        SELECT 1 FROM trs_bdds_limit l
        WHERE l.org_id = NEW.org_id AND l.id = NEW.limit_id
          AND l.currency_code = NEW.currency_code
    );
END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_budget_counter_currency_guard
BEFORE INSERT ON trs_budget_counter
BEGIN
    SELECT RAISE(ABORT, 'ERR_BUDGET_CURRENCY_MISMATCH')
    WHERE NOT EXISTS (
        SELECT 1 FROM trs_bdds_limit l
        WHERE l.org_id = NEW.org_id AND l.id = NEW.id
          AND l.currency_code = NEW.currency_code
    );
END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_budget_counter_currency_upd_guard
BEFORE UPDATE OF currency_code ON trs_budget_counter
BEGIN
    SELECT RAISE(ABORT, 'ERR_BUDGET_CURRENCY_MISMATCH')
    WHERE NEW.currency_code <> OLD.currency_code;
END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_req_rev_guard
BEFORE INSERT ON trs_payment_request_revision
BEGIN
    SELECT RAISE(ABORT, 'ERR_BUDGET_UNSPLIT_LEGACY_HOLD')
    WHERE EXISTS (
        SELECT 1 FROM trs_budget_counter c
        WHERE c.org_id = NEW.org_id AND c.id = NEW.limit_id
          AND c.split_status = 'UNSPLIT_LEGACY_HOLD'
    );
    SELECT RAISE(ABORT, 'ERR_BUDGET_CURRENCY_MISMATCH')
    WHERE NOT EXISTS (
        SELECT 1 FROM trs_payment_request p
        JOIN trs_budget_revision r ON r.org_id = p.org_id AND r.limit_id = p.limit_id
        WHERE p.org_id = NEW.org_id AND p.id = NEW.id AND p.limit_id = NEW.limit_id
          AND r.id = NEW.revision_id AND p.currency_code = r.currency_code
    );
END;
";

const PG_GUARDS_AND_RLS: &str = "
CREATE OR REPLACE FUNCTION axioma.fn_budget_revision_guard()
RETURNS trigger LANGUAGE plpgsql AS $budget_fn$
BEGIN
    IF EXISTS (
        SELECT 1 FROM public.trs_budget_counter c
        WHERE c.org_id = NEW.org_id AND c.id = NEW.limit_id
          AND c.split_status = 'UNSPLIT_LEGACY_HOLD'
    ) THEN
        RAISE EXCEPTION 'ERR_BUDGET_UNSPLIT_LEGACY_HOLD';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM public.trs_bdds_limit l
        WHERE l.org_id = NEW.org_id AND l.id = NEW.limit_id
          AND l.currency_code = NEW.currency_code
    ) THEN
        RAISE EXCEPTION 'ERR_BUDGET_CURRENCY_MISMATCH';
    END IF;
    RETURN NEW;
END;
$budget_fn$;
DROP TRIGGER IF EXISTS trg_pg_budget_rev_guard ON public.trs_budget_revision;
CREATE TRIGGER trg_pg_budget_rev_guard
BEFORE INSERT ON public.trs_budget_revision
FOR EACH ROW EXECUTE FUNCTION axioma.fn_budget_revision_guard();

CREATE OR REPLACE FUNCTION axioma.fn_budget_counter_currency_guard()
RETURNS trigger LANGUAGE plpgsql AS $budget_fn$
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.currency_code <> OLD.currency_code THEN
        RAISE EXCEPTION 'ERR_BUDGET_CURRENCY_MISMATCH';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM public.trs_bdds_limit l
        WHERE l.org_id = NEW.org_id AND l.id = NEW.id
          AND l.currency_code = NEW.currency_code
    ) THEN
        RAISE EXCEPTION 'ERR_BUDGET_CURRENCY_MISMATCH';
    END IF;
    RETURN NEW;
END;
$budget_fn$;
DROP TRIGGER IF EXISTS trg_pg_budget_counter_currency_guard ON public.trs_budget_counter;
CREATE TRIGGER trg_pg_budget_counter_currency_guard
BEFORE INSERT OR UPDATE OF currency_code ON public.trs_budget_counter
FOR EACH ROW EXECUTE FUNCTION axioma.fn_budget_counter_currency_guard();

CREATE OR REPLACE FUNCTION axioma.fn_payment_request_revision_guard()
RETURNS trigger LANGUAGE plpgsql AS $budget_fn$
BEGIN
    IF EXISTS (
        SELECT 1 FROM public.trs_budget_counter c
        WHERE c.org_id = NEW.org_id AND c.id = NEW.limit_id
          AND c.split_status = 'UNSPLIT_LEGACY_HOLD'
    ) THEN
        RAISE EXCEPTION 'ERR_BUDGET_UNSPLIT_LEGACY_HOLD';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM public.trs_payment_request p
        JOIN public.trs_budget_revision r ON r.org_id = p.org_id AND r.limit_id = p.limit_id
        WHERE p.org_id = NEW.org_id AND p.id = NEW.id AND p.limit_id = NEW.limit_id
          AND r.id = NEW.revision_id AND p.currency_code = r.currency_code
    ) THEN
        RAISE EXCEPTION 'ERR_BUDGET_CURRENCY_MISMATCH';
    END IF;
    RETURN NEW;
END;
$budget_fn$;
DROP TRIGGER IF EXISTS trg_pg_req_rev_guard ON public.trs_payment_request_revision;
CREATE TRIGGER trg_pg_req_rev_guard
BEFORE INSERT ON public.trs_payment_request_revision
FOR EACH ROW EXECUTE FUNCTION axioma.fn_payment_request_revision_guard();

DROP POLICY IF EXISTS treasury_rev_scope ON public.trs_budget_revision;
CREATE POLICY treasury_rev_scope ON public.trs_budget_revision AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_budget_revision.org_id AND s.id = trs_budget_revision.limit_id));
DROP POLICY IF EXISTS treasury_counter_scope ON public.trs_budget_counter;
CREATE POLICY treasury_counter_scope ON public.trs_budget_counter AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_budget_counter.org_id AND s.id = trs_budget_counter.id));
DROP POLICY IF EXISTS treasury_op_scope ON public.trs_budget_operation_log;
CREATE POLICY treasury_op_scope ON public.trs_budget_operation_log AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_budget_operation_log.org_id AND s.id = trs_budget_operation_log.limit_id));
DROP POLICY IF EXISTS treasury_req_rev_scope ON public.trs_payment_request_revision;
CREATE POLICY treasury_req_rev_scope ON public.trs_payment_request_revision AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_payment_request p
        WHERE p.org_id = trs_payment_request_revision.org_id AND p.id = trs_payment_request_revision.id));
";

/// Compile the idempotent forward migration for PG19 (`pg = true`) or SQLite STRICT (`pg = false`).
pub fn upgrade_sql(pg: bool) -> Result<String, SchemaGenError> {
    let compile = if pg {
        DualDbDdlCompiler::compile_pg19
    } else {
        DualDbDdlCompiler::compile_sqlite_strict
    };
    let mut sql = tables()
        .iter()
        .map(compile)
        .collect::<Result<String, _>>()?;
    sql.push_str(BACKFILL_SQL);
    sql.push_str(if pg { PG_GUARDS_AND_RLS } else { SQLITE_GUARDS });
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_version_dual_db_ddl_and_rls_parity() -> Result<(), SchemaGenError> {
        let specs = tables();
        assert_eq!(
            specs.iter().map(|s| s.name).collect::<Vec<_>>(),
            [REVISION, COUNTER, OPERATION_LOG, REQUEST_REVISION]
        );
        let pg_sql = upgrade_sql(true)?;
        let sq_sql = upgrade_sql(false)?;

        for spec in &specs {
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sq = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            let worm = matches!(spec.mutability, MutabilityPolicy::AppendOnlyWorm);
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, {worm}, false, false)",
                spec.name
            )));
            assert!(sq.contains(") STRICT;"));
            if worm {
                assert!(pg.contains(&format!("trg_worm_{}", spec.name)));
                assert!(sq.contains(&format!("trg_sqlite_worm_{}_upd", spec.name)));
                assert!(sq.contains(&format!("trg_sqlite_worm_{}_del", spec.name)));
            }
            for ddl in [&pg, &sq] {
                assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
                assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
            }
        }

        for ddl in [&pg_sql, &sq_sql] {
            assert!(ddl.contains("trs_budget_revision_num_uq"));
            assert!(ddl.contains("trs_budget_revision_attempt_uq"));
            assert!(ddl.contains("trs_budget_operation_attempt_uq"));
            assert!(ddl.contains("trs_payment_request_rev_attempt_uq"));
            assert!(ddl.contains("UNSPLIT_LEGACY_HOLD"));
            assert!(ddl.contains("ERR_BUDGET_UNSPLIT_LEGACY_HOLD"));
            assert!(ddl.contains("ERR_BUDGET_CURRENCY_MISMATCH"));
            assert!(ddl.contains("legacy_unsplit_reserved_minor IS NOT NULL"));
            assert!(ddl.contains(
                "CASE WHEN l.reserved_minor > 0 THEN 'UNSPLIT_LEGACY_HOLD' ELSE 'VERIFIED' END"
            ));
            // Nullable counters distinguish unknown (NULL) from zero (0).
            assert!(ddl.contains("request_reserved_minor"));
            assert!(ddl.contains("execution_reserved_minor"));
            assert!(ddl.contains("executed_minor"));
            assert!(ddl.contains("execution_limit_minor"));
            assert!(ddl.contains("schema_version"));
            // Backfill never invents fake historical publications.
            assert!(ddl.contains("NULL, NULL,"));
        }

        for policy in [
            "treasury_rev_scope",
            "treasury_counter_scope",
            "treasury_op_scope",
            "treasury_req_rev_scope",
        ] {
            assert!(pg_sql.contains(&format!("CREATE POLICY {policy} ON public.")));
            assert!(pg_sql.contains("AS RESTRICTIVE FOR ALL TO axioma_app"));
        }
        assert!(pg_sql.contains("trg_pg_budget_rev_guard"));
        assert!(sq_sql.contains("trg_sqlite_budget_rev_guard"));
        Ok(())
    }

    #[test]
    fn nullable_unknown_vs_zero_and_no_fake_publication_columns() -> Result<(), SchemaGenError> {
        let specs = tables();
        let rev = specs.iter().find(|s| s.name == REVISION).ok_or_else(|| {
            SchemaGenError::InvalidTableSpec {
                table: REVISION.into(),
                detail: "missing".into(),
            }
        })?;
        let ctr = specs.iter().find(|s| s.name == COUNTER).ok_or_else(|| {
            SchemaGenError::InvalidTableSpec {
                table: COUNTER.into(),
                detail: "missing".into(),
            }
        })?;
        for col_name in ["execution_limit_minor", "execution_policy"] {
            let col = rev
                .columns
                .iter()
                .find(|c| c.name == col_name)
                .ok_or_else(|| SchemaGenError::InvalidTableSpec {
                    table: REVISION.into(),
                    detail: format!("missing column {col_name}"),
                })?;
            assert!(
                col.nullable,
                "{col_name} must distinguish NULL from zero/default"
            );
        }
        for col_name in [
            "active_revision_id",
            "active_revision_no",
            "request_reserved_minor",
            "execution_reserved_minor",
            "executed_minor",
            "legacy_unsplit_reserved_minor",
        ] {
            let col = ctr
                .columns
                .iter()
                .find(|c| c.name == col_name)
                .ok_or_else(|| SchemaGenError::InvalidTableSpec {
                    table: COUNTER.into(),
                    detail: format!("missing column {col_name}"),
                })?;
            assert!(col.nullable, "{col_name} must be nullable");
        }
        Ok(())
    }
}
