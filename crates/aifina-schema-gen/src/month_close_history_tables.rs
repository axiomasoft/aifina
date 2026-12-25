//! Forward migration schema for immutable month-close history, provenance receipts, source
//! snapshots, and `D1`-bound late-document posting links (`J06a`).
//!
//! Kept outside the published `0003` artifacts so historical migrations remain byte-for-byte
//! reproducible while preserving `fin_month_close_run` compatibility for existing readers.
//! Legacy rows backfilled into [`ATTEMPT_RECEIPT`] receive `origin_status = 'LEGACY_V1_UNKNOWN'`
//! with all unverified provenance columns explicitly `NULL` — never fabricated editions.

use crate::{
    DualDbDdlCompiler,
    LogicalType::{
        BoolFlag as Bool, BusinessDate, CanonicalText as Text, MoneyMinorI64 as Minor,
        PrefixedUlid as Id, SignedJcsText as Jcs, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy, SchemaGenError, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

/// Forward migration filename shared by PostgreSQL 19 and SQLite STRICT.
pub const MIGRATION: &str = "0019_month_close_history_and_decisions.sql";
/// Schema contract version written for confirmed v2 close provenance rows.
pub const SCHEMA_VERSION_V2: i64 = 2;

/// Append-only provenance and attempt-receipt ledger (1:1 with `fin_month_close_run`).
pub const ATTEMPT_RECEIPT: &str = "fin_month_close_attempt_receipt";
/// Append-only per-source readiness snapshot bound to `(org_id, close_run_id)`.
pub const SOURCE_SNAP: &str = "fin_month_close_source_snap";
/// Append-only separated `D1` late-document date decision (never confirms a posting group).
pub const LATE_DATE_DECISION: &str = "fin_late_doc_date_decision";
/// Append-only binding from a sealed late-document posting group to its `D1` decision.
pub const LATE_POSTING_LINK: &str = "fin_late_doc_posting_link";

const LEGACY_UNKNOWN_CHECK: &str = "CHECK ((origin_status = 'LEGACY_V1_UNKNOWN' AND schema_version = 1 AND outcome_kind = 'LEGACY_UNKNOWN' AND intent_key IS NULL AND body_digest IS NULL AND composite_input_digest IS NULL AND actor_id IS NULL AND permission_epoch IS NULL AND policy_version IS NULL AND period_lock_epoch IS NULL AND budget_version IS NULL AND currency_code IS NULL AND budget_plan_minor IS NULL AND budget_actual_minor IS NULL AND budget_variance_minor IS NULL AND readiness_snapshot_digest IS NULL AND warning_acks_jcs IS NULL AND source_versions_jcs IS NULL AND emitted_entry_ids_jcs IS NULL AND reversed_entry_ids_jcs IS NULL AND osv_snapshot_jcs IS NULL AND receipt_jcs IS NULL) OR (origin_status = 'CONFIRMED_V2' AND schema_version = 2 AND outcome_kind IN ('EXECUTED_FRESH','SUPERSEDED_AND_REEXECUTED','NOOP_IDEMPOTENT') AND intent_key IS NOT NULL AND body_digest IS NOT NULL AND composite_input_digest IS NOT NULL AND actor_id IS NOT NULL AND permission_epoch IS NOT NULL AND policy_version IS NOT NULL AND period_lock_epoch IS NOT NULL AND budget_version IS NOT NULL AND currency_code IS NOT NULL AND budget_plan_minor IS NOT NULL AND budget_actual_minor IS NOT NULL AND budget_variance_minor IS NOT NULL AND budget_variance_minor = budget_actual_minor - budget_plan_minor AND readiness_snapshot_digest IS NOT NULL AND source_versions_jcs IS NOT NULL AND emitted_entry_ids_jcs IS NOT NULL AND reversed_entry_ids_jcs IS NOT NULL AND osv_snapshot_jcs IS NOT NULL AND receipt_jcs IS NOT NULL))";

const SHA_BODY: &str = "length(body_digest) = 71 AND substr(body_digest, 1, 7) = 'sha256:'";
const SHA_COMPOSITE: &str =
    "length(composite_input_digest) = 71 AND substr(composite_input_digest, 1, 7) = 'sha256:'";
const SHA_READINESS: &str = "length(readiness_snapshot_digest) = 71 AND substr(readiness_snapshot_digest, 1, 7) = 'sha256:'";
const SHA_SOURCE: &str = "length(source_digest) = 71 AND substr(source_digest, 1, 7) = 'sha256:'";
const SHA_DECISION: &str =
    "length(decision_digest) = 71 AND substr(decision_digest, 1, 7) = 'sha256:'";

/// Parent-first table specs for close-run history, source snapshots, and late-doc decisions.
#[must_use]
pub fn tables() -> Vec<TableSpec> {
    let book_all = "book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')";
    let book_postable = "book_code IN ('RSBU', 'MGMT')";
    let period_chk = "length(posting_period) = 7";
    let currency_chk = "length(currency_code) = 3 AND upper(currency_code) = currency_code";

    let attempt_receipt = tbl(
        ATTEMPT_RECEIPT,
        vec![
            req("close_run_id", Id),
            req("book_code", Text).with_check(book_all),
            req("posting_period", Text).with_check(period_chk),
            req("is_year_reformation", Bool),
            req("schema_version", Int).with_check("schema_version IN (1, 2)"),
            req("origin_status", Text)
                .with_check("origin_status IN ('CONFIRMED_V2', 'LEGACY_V1_UNKNOWN')"),
            opt("intent_key", Text).with_check("length(trim(intent_key)) > 0"),
            opt("body_digest", Text).with_check(SHA_BODY),
            opt("composite_input_digest", Text).with_check(SHA_COMPOSITE),
            req("financial_fingerprint", Text).with_check("length(financial_fingerprint) = 64"),
            opt("actor_id", Text).with_check("length(trim(actor_id)) > 0"),
            opt("permission_epoch", Int).with_check("permission_epoch >= 1"),
            opt("policy_version", Text).with_check("length(trim(policy_version)) > 0"),
            opt("period_lock_epoch", Int).with_check("period_lock_epoch >= 1"),
            opt("superseded_run_id", Id),
            opt("budget_version", Text).with_check("length(trim(budget_version)) > 0"),
            opt("currency_code", Text).with_check(currency_chk),
            opt("budget_plan_minor", Minor).with_check("budget_plan_minor >= 0"),
            opt("budget_actual_minor", Minor),
            opt("budget_variance_minor", Minor),
            opt("readiness_snapshot_digest", Text).with_check(SHA_READINESS),
            opt("warning_acks_jcs", Jcs),
            opt("source_versions_jcs", Jcs),
            opt("emitted_entry_ids_jcs", Jcs),
            opt("reversed_entry_ids_jcs", Jcs),
            opt("osv_snapshot_jcs", Jcs),
            req("outcome_kind", Text).with_check(
                "outcome_kind IN ('EXECUTED_FRESH','SUPERSEDED_AND_REEXECUTED','NOOP_IDEMPOTENT','LEGACY_UNKNOWN')",
            ),
            opt("receipt_jcs", Jcs),
            req("recorded_at_ms", Int).with_check("recorded_at_ms >= 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![
            uq("fin_month_close_attempt_run_uq", vec!["org_id", "close_run_id"]),
            uq("fin_month_close_attempt_key_uq", vec!["org_id", "intent_key"]),
        ],
    );

    let source_snap = tbl(
        SOURCE_SNAP,
        vec![
            req("close_run_id", Id),
            req("source_kind", Text).with_check(
                "source_kind IN ('LEDGER_PRECHECK','PRIMARY_DRAFT','IMPORT_RECON','EXPECTED_SHIFT','CONFIRMED_BATCH','ORIGINAL_PAIR','EXTERNAL_EXCHANGE','BUDGET_SLICE','POLICY_PACK')",
            ),
            opt("source_version", Text).with_check("length(trim(source_version)) > 0"),
            opt("read_boundary_jcs", Jcs),
            opt("verified_count", Int).with_check("verified_count >= 0"),
            req("is_complete", Bool),
            req("blocking_count", Int)
                .with_default("0", "0")
                .with_check("blocking_count >= 0"),
            req("warning_count", Int)
                .with_default("0", "0")
                .with_check("warning_count >= 0"),
            opt("source_digest", Text).with_check(SHA_SOURCE),
            opt("evidence_ref", Text).with_check("length(trim(evidence_ref)) > 0"),
            req("recorded_at_ms", Int).with_check("recorded_at_ms >= 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![uq(
            "fin_month_close_source_run_kind_uq",
            vec!["org_id", "close_run_id", "source_kind"],
        )],
    );

    let late_date_decision = tbl(
        LATE_DATE_DECISION,
        vec![
            req("book_code", Text).with_check(book_postable),
            req("document_id", Id),
            req("external_part_key", Text).with_check("length(trim(external_part_key)) > 0"),
            req("economic_date", BusinessDate),
            req("received_on", BusinessDate),
            req("selected_date", BusinessDate),
            req("target_period", Text).with_check("length(target_period) = 7"),
            req("schema_version", Int).with_check("schema_version >= 2"),
            req("intent_key", Text).with_check("length(trim(intent_key)) > 0"),
            req("body_digest", Text).with_check(SHA_BODY),
            req("actor_id", Text).with_check("length(trim(actor_id)) > 0"),
            req("policy_version", Text).with_check("length(trim(policy_version)) > 0"),
            req("reason", Text).with_check("length(trim(reason)) > 0"),
            req("expected_period_epoch", Int).with_check("expected_period_epoch >= 1"),
            req("expected_document_version", Text)
                .with_check("length(trim(expected_document_version)) > 0"),
            req("currency_code", Text).with_check(currency_chk),
            req("amount_minor", Minor).with_check("amount_minor <> 0"),
            req("resolution", Text).with_check(
                "resolution IN ('admit_original_period','redirect_open_period','require_reopen','reject_to_methodologist')",
            ),
            opt("reopen_approval_id", Id),
            req("decision_digest", Text).with_check(SHA_DECISION),
            req("decided_at_ms", Int).with_check("decided_at_ms >= 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![
            uq("fin_late_doc_decision_intent_uq", vec!["org_id", "intent_key"]),
            uq(
                "fin_late_doc_decision_scope_id_uq",
                vec![
                    "org_id",
                    "book_code",
                    "document_id",
                    "external_part_key",
                    "id",
                ],
            ),
        ],
    );

    let late_posting_link = tbl(
        LATE_POSTING_LINK,
        vec![
            req("book_code", Text).with_check(book_postable),
            req("document_id", Id),
            req("external_part_key", Text).with_check("length(trim(external_part_key)) > 0"),
            req("decision_id", Id),
            req("decision_digest", Text).with_check(SHA_DECISION),
            req("posting_intent_key", Text).with_check("length(trim(posting_intent_key)) > 0"),
            req("body_digest", Text).with_check(SHA_BODY),
            req("entry_id", Id),
            req("posting_group_id", Id),
            req("target_period", Text).with_check("length(target_period) = 7"),
            opt("close_run_id", Id),
            req("origin", Text).with_check("length(trim(origin)) > 0"),
            req("recon_bridge_code", Text).with_check("length(trim(recon_bridge_code)) > 0"),
            req("currency_code", Text).with_check(currency_chk),
            req("net_amount_minor", Minor).with_check("net_amount_minor <> 0"),
            req("nu_amount_minor", Minor),
            req("actor_id", Text).with_check("length(trim(actor_id)) > 0"),
            req("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
            req("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash) = 64"),
            req("posted_at_ms", Int).with_check("posted_at_ms >= 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![
            uq(
                "fin_late_doc_posting_intent_uq",
                vec!["org_id", "posting_intent_key"],
            ),
            uq(
                "fin_late_doc_posting_part_uq",
                vec!["org_id", "book_code", "document_id", "external_part_key"],
            ),
            uq("fin_late_doc_posting_entry_uq", vec!["org_id", "entry_id"]),
        ],
    );

    vec![
        attempt_receipt,
        source_snap,
        late_date_decision,
        late_posting_link,
    ]
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) {
    match name {
        ATTEMPT_RECEIPT => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'mch_')");
            ddl.push_str(
                ",\n    CHECK (superseded_run_id IS NULL OR superseded_run_id <> close_run_id)",
            );
            ddl.push_str(",\n    ");
            ddl.push_str(LEGACY_UNKNOWN_CHECK);
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
            ddl.push_str(",\n    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, superseded_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT");
        }
        SOURCE_SNAP => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'mcs_')");
            ddl.push_str(",\n    CHECK (NOT is_complete OR verified_count IS NOT NULL)");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
            ddl.push_str(",\n    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT");
        }
        LATE_DATE_DECISION => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'drf_')");
            ddl.push_str(
                ",\n    CHECK (received_on >= economic_date AND selected_date >= economic_date)",
            );
            ddl.push_str(",\n    CHECK (substr(selected_date, 1, 7) = target_period)");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
        }
        LATE_POSTING_LINK => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'mcl_')");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
            ddl.push_str(",\n    FOREIGN KEY (org_id, book_code, document_id, external_part_key, decision_id) REFERENCES fin_late_doc_date_decision (org_id, book_code, document_id, external_part_key, id) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT");
        }
        _ => (),
    }
}

const BACKFILL_SQL: &str = "\nINSERT INTO fin_month_close_attempt_receipt (
    id, org_id, close_run_id, book_code, posting_period, is_year_reformation,
    schema_version, origin_status,
    intent_key, body_digest, composite_input_digest, financial_fingerprint,
    actor_id, permission_epoch, policy_version, period_lock_epoch,
    superseded_run_id, budget_version, currency_code,
    budget_plan_minor, budget_actual_minor, budget_variance_minor,
    readiness_snapshot_digest, warning_acks_jcs, source_versions_jcs,
    emitted_entry_ids_jcs, reversed_entry_ids_jcs, osv_snapshot_jcs,
    outcome_kind, receipt_jcs, recorded_at_ms
)
SELECT
    CASE WHEN substr(r.id, 4, 1) = '_' THEN 'mch_' || substr(r.id, 5) ELSE 'mch_' || substr(r.id, 6) END,
    r.org_id, r.id, r.book_code, r.posting_period, r.is_year_reformation,
    1, 'LEGACY_V1_UNKNOWN',
    NULL, NULL, NULL, r.input_fingerprint,
    NULL, NULL, NULL, NULL,
    r.superseded_run_id, NULL, NULL,
    NULL, NULL, NULL,
    NULL, NULL, NULL,
    NULL, NULL, NULL,
    'LEGACY_UNKNOWN', NULL, r.started_at
FROM fin_month_close_run r
WHERE NOT EXISTS (
    SELECT 1 FROM fin_month_close_attempt_receipt a
    WHERE a.org_id = r.org_id AND a.close_run_id = r.id
);\n";

const PG_GUARDS: &str = include_str!("../sql/pg/month_close/history_guards.sql");
const SQLITE_GUARDS: &str = include_str!("../sql/sqlite/month_close/history_guards.sql");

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
    sql.push_str(if pg { PG_GUARDS } else { SQLITE_GUARDS });
    sql.push_str(BACKFILL_SQL);
    Ok(sql)
}

/// Returns true iff `name` is one of the 4 month-close history / decision tables.
#[must_use]
pub fn is_month_close_history_table(name: &str) -> bool {
    matches!(
        name,
        ATTEMPT_RECEIPT | SOURCE_SNAP | LATE_DATE_DECISION | LATE_POSTING_LINK
    )
}
