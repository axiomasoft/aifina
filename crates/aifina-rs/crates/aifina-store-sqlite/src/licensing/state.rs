//! SQLite `BEGIN IMMEDIATE` `.axlic` activation & tamper persistence (`<= 340` LOC).

mod activation;

use aifina_core::{ActorKind, ProblemDetails, TenantCtx};
use aifina_licensing::{
    ClockAnchorCheckInput, EntitlementEvaluationInput, EntitlementStateMachine, EnvelopeSeqOutcome,
    HwRebindRequest, evaluate_envelope_seq, evaluate_tariffler_policy_epoch,
    parse_and_verify_axlic,
};
use aifina_ports::EntitlementMode;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::SqliteEntitlementStore;

/// Diagnostics snapshot for local SQLite workstation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqliteEntitlementDiagnostics {
    /// Active organization ID.
    pub org_id: String,
    /// Account ULID, if verified.
    pub account_id: Option<String>,
    /// Canonical `PlaneAState`.
    pub plane_a_state: String,
    /// Canonical 5-state `EntitlementMode`.
    pub mode: EntitlementMode,
    /// Monotonic `envelopeSeq`.
    pub envelope_seq: i64,
    /// `payloadSha256` hex.
    pub payload_sha256: Option<String>,
    /// Monotonic clock anchor HWM (`lic_clock_anchor`).
    pub clock_hwm_epoch_secs: i64,
    /// Active `Tariffler` slots.
    pub active_slots: Vec<String>,
    /// `monthlyAiCreditsMinor`.
    pub monthly_ai_credits_minor: String,
    /// Machine reason code.
    pub reason_code: String,
}

/// Returned when SQLite command admission fails due to tamper/rollback vs normal 402/409 denial.
#[derive(Debug)]
pub enum SqliteLicenseReject {
    /// Tamper or clock rollback `> 300s`: caller MUST roll back business tx and call
    /// [`SqliteEntitlementStore::persist_tamper_on_conn`] in a fresh tx BEFORE returning `403`.
    Tamper {
        /// Scope key affected.
        scope_key: String,
        /// Monotonic HWM to persist.
        hwm: i64,
        /// Tamper reason code.
        reason: String,
        /// Canonical `403 aifina.license.clock_rollback_detected`.
        problem: ProblemDetails,
    },
    /// Normal `402`/`409` denial.
    Problem(ProblemDetails),
}

/// Returned when SQLite `.axlic` activation rejects with a protective state transition that
/// MUST be committed in its own fresh `BEGIN IMMEDIATE` transaction after rolling back the
/// caller's business transaction (`TAMPER_FAIL_CLOSED` or `ENVELOPE_CONFLICT_QUARANTINE`).
#[derive(Debug)]
pub enum SqliteActivateReject {
    /// Clock rollback `> 300s`: caller MUST drop/rollback business tx and commit
    /// [`SqliteEntitlementStore::persist_tamper_on_conn`] BEFORE returning `problem`.
    Tamper {
        /// Affected scope key.
        scope_key: String,
        /// Monotonic high-water mark to persist.
        hwm: i64,
        /// Tamper reason code.
        reason: String,
        /// Canonical `403 aifina.license.clock_rollback_detected`.
        problem: ProblemDetails,
    },
    /// Conflicting signed payload at identical `envelopeSeq`: caller MUST drop/rollback business tx
    /// and commit [`SqliteEntitlementStore::persist_conflict_quarantine_on_conn`] BEFORE returning `problem`.
    ConflictQuarantine {
        /// Affected scope key.
        scope_key: String,
        /// Conflict reason code.
        reason: String,
        /// Canonical `409 aifina.license.envelope_conflict_quarantine`.
        problem: ProblemDetails,
    },
    /// Normal rejection requiring no protective persistence (`403` invalid sig/AI, `409` stale seq/policy epoch).
    Problem(ProblemDetails),
}

impl SqliteEntitlementStore {
    /// Persists `TAMPER_FAIL_CLOSED` atomically across SQLite licensing tables (upserting clock anchor if absent).
    pub fn persist_tamper_on_conn(
        conn: &Connection,
        scope_key: &str,
        hwm: i64,
        reason: &str,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        conn.execute(
            r#"
            INSERT INTO lic_clock_anchor (
                scope_key, hwm_epoch_secs, last_os_now_secs, tamper_detected,
                tamper_reason, envelope_seq, updated_at
            ) VALUES (?1, ?2, ?3, 1, ?4, 0, ?3)
            ON CONFLICT (scope_key) DO UPDATE SET
                hwm_epoch_secs = MAX(lic_clock_anchor.hwm_epoch_secs, excluded.hwm_epoch_secs),
                last_os_now_secs = excluded.last_os_now_secs,
                tamper_detected = 1,
                tamper_reason = excluded.tamper_reason,
                updated_at = excluded.updated_at
            "#,
            params![scope_key, hwm, now_secs, reason],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "UPDATE lic_scope_state SET clock_anchor_epoch = MAX(clock_anchor_epoch, ?2), tamper_detected = 1, tamper_reason = ?4, plane_a_state = 'TAMPER_FAIL_CLOSED', updated_at = ?3 WHERE scope_key = ?1",
            params![scope_key, hwm, now_secs, reason],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "UPDATE lic_state SET monotonic_clock_anchor = MAX(COALESCE(monotonic_clock_anchor, 0), ?2), tamper_detected = 1, tamper_reason = ?4, plane_a_state = 'TAMPER_FAIL_CLOSED', updated_at = ?3 WHERE scope_key = ?1",
            params![scope_key, hwm, now_secs, reason],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Persists `ENVELOPE_CONFLICT_QUARANTINE` across SQLite licensing tables, preserving the last valid payload.
    pub fn persist_conflict_quarantine_on_conn(
        conn: &Connection,
        scope_key: &str,
        reason: &str,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        conn.execute(
            "UPDATE lic_scope_state SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE', tamper_reason = ?2, updated_at = ?3 WHERE scope_key = ?1",
            params![scope_key, reason, now_secs],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "UPDATE lic_state SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE', verification_state = 'ENVELOPE_CONFLICT_QUARANTINE', tamper_reason = ?2, updated_at = ?3 WHERE scope_key = ?1",
            params![scope_key, reason, now_secs],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }
}

pub(crate) fn sqlite_err(err: rusqlite::Error) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        format!("SQLite error: {err}"),
    )
    .with_status(503)
}
