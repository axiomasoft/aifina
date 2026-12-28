//! Forward Dual-DB migration schema for append-only TKS receipt history and discrepancy records
//! (`J25a`).
//!
//! Kept outside the published `0003` and `0017` migrations so released artifacts remain
//! byte-for-byte reproducible while preserving `ru_tks_docflow` for existing readers.
//! Legacy rows backfilled into [`RECEIPT_EVENT`] are tagged `evidence_status = 'UNVERIFIED_LEGACY'`
//! with `schema_version = 1` and `NULL` evidence columns — an old stage without proof never
//! becomes confirmed acceptance.

use crate::{
    DualDbDdlCompiler,
    LogicalType::{CanonicalText as Text, PrefixedUlid as Id, UnixEpochMsI64 as Int},
    MutabilityPolicy, SchemaGenError, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

/// Forward migration filename shared by PostgreSQL 19 and SQLite STRICT.
pub const MIGRATION: &str = "0020_ru_tks_receipt_history.sql";
/// Schema contract version written for verified external receipt evidence.
pub const SCHEMA_VERSION_V2: i64 = 2;

/// Append-only per-stage receipt observation ledger bound to docflow, submission, and version.
pub const RECEIPT_EVENT: &str = "ru_tks_receipt_event";
/// Append-only discrepancy log preserving conflicting, stale, or mismatched inbound messages.
pub const RECEIPT_DISCREPANCY: &str = "ru_tks_receipt_discrepancy";
/// Read-only view exposing confirmed terminal outcome separately from legacy raw state.
pub const EFFECTIVE_VIEW: &str = "ru_tks_docflow_effective_view";

const STAGE_CHECK: &str = "stage IN ('QUEUED','SENT','DELIVERED_OPERATOR','RECEIVED_FNS','CLARIFICATION_REQUESTED','ACCEPTED','REJECTED')";
const INCOMING_STAGE_CHECK: &str = "incoming_stage IN ('QUEUED','SENT','DELIVERED_OPERATOR','RECEIVED_FNS','CLARIFICATION_REQUESTED','ACCEPTED','REJECTED')";
const SHA_EVIDENCE: &str =
    "length(evidence_sha256) = 64 AND evidence_sha256 = lower(evidence_sha256)";
const SHA_INCOMING: &str = "length(incoming_evidence_sha256) = 64 AND incoming_evidence_sha256 = lower(incoming_evidence_sha256)";

const EVIDENCE_CONTRACT_CHECK: &str = concat!(
    "CHECK (",
    "(evidence_status = 'UNVERIFIED_LEGACY'",
    " AND schema_version = 1",
    " AND source_kind = 'LEGACY_BACKFILL'",
    " AND evidence_sha256 IS NULL",
    " AND evidence_ref IS NULL)",
    " OR (evidence_status = 'CONFIRMED_EVIDENCE'",
    " AND schema_version = 2",
    " AND source_kind IN ('OPERATOR_CALLBACK','OPERATOR_POLL')",
    " AND stage IN ('DELIVERED_OPERATOR','RECEIVED_FNS','CLARIFICATION_REQUESTED','ACCEPTED','REJECTED')",
    " AND evidence_sha256 IS NOT NULL",
    " AND evidence_ref IS NOT NULL",
    " AND (submission_id IS NULL OR (snapshot_id IS NOT NULL AND fns_authority_code IS NOT NULL))",
    " AND (stage <> 'REJECTED' OR reason_code IS NOT NULL))",
    " OR (evidence_status = 'CONFLICT_HOLD'",
    " AND schema_version = 2",
    " AND reason_code IS NOT NULL)",
    ")",
);

/// Parent-first table specifications for external TKS receipt history and discrepancies.
#[must_use]
pub fn tables() -> Vec<TableSpec> {
    let receipt_event = tbl(
        RECEIPT_EVENT,
        vec![
            req("docflow_id", Id),
            // Unsolicited incoming demands may arrive without an outgoing submission.
            opt("submission_id", Id),
            opt("snapshot_id", Id),
            opt("fns_authority_code", Text).with_check("length(fns_authority_code) = 4"),
            req("operator_name", Text).with_check("length(trim(operator_name)) > 0"),
            req("operator_docflow_id", Text).with_check("length(trim(operator_docflow_id)) > 0"),
            req("message_id", Text).with_check("length(trim(message_id)) > 0"),
            req("stage", Text).with_check(STAGE_CHECK),
            req("evidence_status", Text).with_check(
                "evidence_status IN ('UNVERIFIED_LEGACY','CONFIRMED_EVIDENCE','CONFLICT_HOLD')",
            ),
            req("schema_version", Int).with_check("schema_version IN (1, 2)"),
            opt("evidence_sha256", Text).with_check(SHA_EVIDENCE),
            opt("evidence_ref", Text).with_check("length(trim(evidence_ref)) > 0"),
            opt("source_kind", Text).with_check(
                "source_kind IN ('OPERATOR_CALLBACK','OPERATOR_POLL','LOCAL_RESERVATION','LEGACY_BACKFILL')",
            ),
            opt("reason_code", Text).with_check("length(trim(reason_code)) > 0"),
            req("occurred_at_ms", Int).with_check("occurred_at_ms >= 0"),
            req("recorded_at_ms", Int).with_check("recorded_at_ms >= 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![uq(
            "ru_tks_receipt_event_msg_uq",
            vec!["org_id", "operator_name", "operator_docflow_id", "message_id"],
        )],
    );

    let discrepancy = tbl(
        RECEIPT_DISCREPANCY,
        vec![
            opt("docflow_id", Id),
            opt("submission_id", Id),
            opt("original_attempt_key", Text).with_check("length(trim(original_attempt_key)) > 0"),
            req("operator_name", Text).with_check("length(trim(operator_name)) > 0"),
            req("operator_docflow_id", Text).with_check("length(trim(operator_docflow_id)) > 0"),
            req("message_id", Text).with_check("length(trim(message_id)) > 0"),
            req("discrepancy_kind", Text).with_check(concat!(
                "discrepancy_kind IN ('CONFLICTING_TERMINAL','STALE_STAGE_AFTER_TERMINAL',",
                "'RECIPIENT_MISMATCH','SNAPSHOT_MISMATCH','TENANT_MISMATCH',",
                "'MISSING_EVIDENCE','DUPLICATE_PAYLOAD_DIFF')",
            )),
            opt("existing_terminal_stage", Text)
                .with_check("existing_terminal_stage IN ('ACCEPTED','REJECTED')"),
            req("incoming_stage", Text).with_check(INCOMING_STAGE_CHECK),
            opt("incoming_evidence_sha256", Text).with_check(SHA_INCOMING),
            req("detail", Text).with_check("length(trim(detail)) > 0"),
            req("recorded_at_ms", Int).with_check("recorded_at_ms >= 0"),
        ],
        MutabilityPolicy::AppendOnlyWorm,
        vec![uq(
            "ru_tks_receipt_discrepancy_uq",
            vec![
                "org_id",
                "operator_name",
                "operator_docflow_id",
                "message_id",
                "discrepancy_kind",
            ],
        )],
    );

    vec![receipt_event, discrepancy]
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) {
    match name {
        RECEIPT_EVENT => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'tkr_')");
            ddl.push_str(",\n    ");
            ddl.push_str(EVIDENCE_CONTRACT_CHECK);
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id, docflow_id) REFERENCES ru_tks_docflow (org_id, id) ON DELETE RESTRICT",
            );
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id, submission_id) REFERENCES ru_tax_submission_outbox (org_id, id) ON DELETE RESTRICT",
            );
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_return_snapshot (org_id, id) ON DELETE RESTRICT",
            );
        }
        RECEIPT_DISCREPANCY => {
            ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'tkd_')");
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
            );
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id, docflow_id) REFERENCES ru_tks_docflow (org_id, id) ON DELETE RESTRICT",
            );
            ddl.push_str(
                ",\n    FOREIGN KEY (org_id, submission_id) REFERENCES ru_tax_submission_outbox (org_id, id) ON DELETE RESTRICT",
            );
        }
        _ => (),
    }
}

const BACKFILL_SQL: &str = "\nINSERT INTO ru_tks_receipt_event (
    id, org_id, docflow_id, submission_id, snapshot_id, fns_authority_code,
    operator_name, operator_docflow_id, message_id, stage,
    evidence_status, schema_version, evidence_sha256, evidence_ref,
    source_kind, reason_code, occurred_at_ms, recorded_at_ms
)
SELECT
    CASE WHEN substr(d.id, 4, 1) = '_' THEN 'tkr_' || substr(d.id, 5) ELSE 'tkr_' || substr(d.id, 6) END,
    d.org_id,
    d.id,
    d.submission_id,
    s.snapshot_id,
    s.fns_authority_code,
    d.operator_name,
    d.operator_docflow_id,
    'legacy:' || d.id,
    d.state,
    'UNVERIFIED_LEGACY',
    1,
    NULL,
    NULL,
    'LEGACY_BACKFILL',
    NULL,
    d.updated_at_ms,
    d.updated_at_ms
FROM ru_tks_docflow d
LEFT JOIN ru_tax_submission_outbox s
    ON s.org_id = d.org_id AND s.id = d.submission_id
WHERE NOT EXISTS (
    SELECT 1 FROM ru_tks_receipt_event e
    WHERE e.org_id = d.org_id
      AND e.operator_name = d.operator_name
      AND e.operator_docflow_id = d.operator_docflow_id
      AND e.message_id = 'legacy:' || d.id
);\n";

const PG_GUARDS: &str = include_str!("../sql/pg/ru_tks/receipt_history_guards.sql");
const SQLITE_GUARDS: &str = include_str!("../sql/sqlite/ru_tks/receipt_history_guards.sql");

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

/// Returns true iff `name` is one of the TKS receipt history tables.
#[must_use]
pub fn is_ru_tks_receipt_history_table(name: &str) -> bool {
    matches!(name, RECEIPT_EVENT | RECEIPT_DISCREPANCY)
}
