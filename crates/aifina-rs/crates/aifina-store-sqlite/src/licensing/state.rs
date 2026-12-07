//! SQLite `BEGIN IMMEDIATE` `.axlic` activation & tamper persistence (`<= 340` LOC).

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
    /// Verifies and activates an offline `.axlic` on `conn` inside caller's `BEGIN IMMEDIATE` tx.
    /// Protective rejections (`Tamper` / `ConflictQuarantine`) do NOT mutate `conn` so the caller
    /// can roll back the business tx and commit the protective marker in its own transaction.
    pub fn activate_axlic_on_conn(
        &self,
        conn: &Connection,
        ctx: &TenantCtx,
        raw_axlic_json: &str,
        now_secs: i64,
    ) -> Result<(SqliteEntitlementDiagnostics, bool), SqliteActivateReject> {
        if ctx.actor_kind != ActorKind::Human {
            return Err(SqliteActivateReject::Problem(
                ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    "AI/service actors cannot activate or override .axlic license envelopes",
                )
                .with_status(403),
            ));
        }

        let verified = parse_and_verify_axlic(
            raw_axlic_json,
            &self.config.verifying_keys,
            Some(&self.schema_validator),
        )
        .map_err(SqliteActivateReject::Problem)?;
        let p = &verified.envelope.payload;
        let scope_key =
            Self::scope_key_for(&p.account_id, p.plane_a_instance.instance_id.as_deref());

        let existing_scope: Option<(i64, String, i64)> = conn
            .query_row(
                "SELECT last_accepted_envelope_seq, payload_sha256, tariffler_policy_epoch FROM lic_scope_state WHERE scope_key = ?1",
                params![scope_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| SqliteActivateReject::Problem(sqlite_err(e)))?;

        let existing_hwm: i64 = conn
            .query_row(
                "SELECT hwm_epoch_secs FROM lic_clock_anchor WHERE scope_key = ?1",
                params![scope_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| SqliteActivateReject::Problem(sqlite_err(e)))?
            .unwrap_or(0);

        let clock_verdict =
            aifina_licensing::MonotonicClockGuard::evaluate(&ClockAnchorCheckInput {
                os_now_epoch_secs: now_secs,
                stored_hwm_epoch_secs: existing_hwm,
                signed_receipt_utc_secs: None,
                journal_max_posted_secs: None,
                lic_state_updated_secs: None,
                envelope_clock_anchor_secs: Some(
                    p.plane_a_instance.monotonic_clock_anchor_epoch_sec,
                ),
                monotonic_timer_sample: None,
                persisted_tamper_detected: false,
            });
        let next_hwm = match clock_verdict {
            aifina_licensing::ClockGuardVerdict::Valid {
                new_hwm_epoch_secs, ..
            } => new_hwm_epoch_secs,
            aifina_licensing::ClockGuardVerdict::TamperRollbackDetected {
                hwm_epoch_secs,
                problem,
                ..
            } => {
                return Err(SqliteActivateReject::Tamper {
                    scope_key,
                    hwm: hwm_epoch_secs,
                    reason: "CLOCK_ROLLBACK".to_owned(),
                    problem: *problem,
                });
            }
        };

        let mut replayed = false;
        if let Some((stored_seq, stored_sha, stored_policy_epoch)) = existing_scope {
            match evaluate_envelope_seq(
                stored_seq,
                Some(&stored_sha),
                p.envelope_seq,
                &verified.payload_sha256_hex,
            ) {
                EnvelopeSeqOutcome::IdempotentNoop => {
                    replayed = true;
                }
                EnvelopeSeqOutcome::StaleRejected {
                    stored_seq,
                    incoming_seq,
                } => {
                    return Err(SqliteActivateReject::Problem(
                        ProblemDetails::from_code(
                            "aifina.license.stale_envelope_seq",
                            format!(
                                "STALE_ENVELOPE_SEQ: incoming {incoming_seq} < stored {stored_seq}"
                            ),
                        )
                        .with_status(409),
                    ));
                }
                EnvelopeSeqOutcome::ConflictQuarantine => {
                    return Err(SqliteActivateReject::ConflictQuarantine {
                        scope_key,
                        reason: "CONFLICTING_PAYLOAD_SAME_SEQ".to_owned(),
                        problem: ProblemDetails::from_code(
                            "aifina.license.envelope_conflict_quarantine",
                            format!("ENVELOPE_CONFLICT_QUARANTINE at seq {stored_seq}"),
                        )
                        .with_status(409),
                    });
                }
                EnvelopeSeqOutcome::AcceptedAdvance => {
                    evaluate_tariffler_policy_epoch(
                        stored_policy_epoch,
                        p.plane_c_tariffler.tariffler_policy_epoch,
                    )
                    .map_err(SqliteActivateReject::Problem)?;
                }
            }
        }

        let eval = EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
            payload: p,
            now_secs,
            expected_instance_id: self.config.local_instance_id.as_deref(),
            local_hw_traits: self.config.local_hw_traits.as_ref(),
            clock_input: ClockAnchorCheckInput {
                os_now_epoch_secs: now_secs,
                stored_hwm_epoch_secs: next_hwm,
                signed_receipt_utc_secs: None,
                journal_max_posted_secs: None,
                lic_state_updated_secs: None,
                envelope_clock_anchor_secs: Some(
                    p.plane_a_instance.monotonic_clock_anchor_epoch_sec,
                ),
                monotonic_timer_sample: None,
                persisted_tamper_detected: false,
            },
            persisted_conflict_quarantine: false,
            over_quota_demoted: false,
            all_paid_periods_closed: false,
        })
        .map_err(SqliteActivateReject::Problem)?;

        if !replayed {
            let lic_state_id = Self::deterministic_ulid("lic", &scope_key);
            let hw_json = if eval.verdict.plane_a.hw_drift {
                let req = HwRebindRequest {
                    instance_id: p.plane_a_instance.instance_id.clone().unwrap_or_default(),
                    last_accepted_envelope_seq: p.envelope_seq,
                    mismatched_traits: eval.verdict.plane_a.hw_mismatched_traits.clone(),
                    reason: "HW_DRIFT".to_owned(),
                };
                Some(aifina_core::canonicalize_jcs_string(&req).map_err(|e| {
                    SqliteActivateReject::Problem(ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        e.to_string(),
                    ))
                })?)
            } else {
                None
            };

            conn.execute(
                r#"
                INSERT INTO lic_state (
                    id, created_at, lease, verification_state, updated_at,
                    hw_fingerprint_salts_json, monotonic_clock_anchor,
                    scope_key, account_id, instance_id, envelope_seq, payload_sha256,
                    signed_envelope_jcs, ed25519_key_id, ed25519_signature_b64,
                    plane_a_state, tamper_detected, tamper_reason
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,0,NULL)
                ON CONFLICT (id) DO UPDATE SET
                    lease = excluded.lease,
                    verification_state = excluded.verification_state,
                    updated_at = excluded.updated_at,
                    hw_fingerprint_salts_json = excluded.hw_fingerprint_salts_json,
                    monotonic_clock_anchor = MAX(COALESCE(lic_state.monotonic_clock_anchor, 0), excluded.monotonic_clock_anchor),
                    scope_key = excluded.scope_key,
                    account_id = excluded.account_id,
                    instance_id = excluded.instance_id,
                    envelope_seq = excluded.envelope_seq,
                    payload_sha256 = excluded.payload_sha256,
                    signed_envelope_jcs = excluded.signed_envelope_jcs,
                    ed25519_key_id = excluded.ed25519_key_id,
                    ed25519_signature_b64 = excluded.ed25519_signature_b64,
                    plane_a_state = excluded.plane_a_state,
                    tamper_detected = 0,
                    tamper_reason = NULL
                "#,
                params![
                    lic_state_id,
                    now_secs,
                    verified.envelope_jcs,
                    eval.plane_a_state.as_sql_str(),
                    now_secs,
                    hw_json,
                    eval.next_clock_hwm_secs,
                    scope_key,
                    p.account_id,
                    p.plane_a_instance.instance_id,
                    p.envelope_seq,
                    verified.payload_sha256_hex,
                    verified.envelope_jcs,
                    verified.envelope.key_id,
                    verified.envelope.signature_ed25519,
                    eval.plane_a_state.as_sql_str(),
                ],
            )
            .map_err(|e| SqliteActivateReject::Problem(sqlite_err(e)))?;

            conn.execute(
                r#"
                INSERT INTO lic_clock_anchor (
                    scope_key, hwm_epoch_secs, last_os_now_secs, tamper_detected,
                    tamper_reason, envelope_seq, updated_at
                ) VALUES (?1, ?2, ?3, 0, NULL, ?4, ?3)
                ON CONFLICT (scope_key) DO UPDATE SET
                    hwm_epoch_secs = MAX(lic_clock_anchor.hwm_epoch_secs, excluded.hwm_epoch_secs),
                    last_os_now_secs = excluded.last_os_now_secs,
                    tamper_detected = 0,
                    tamper_reason = NULL,
                    envelope_seq = excluded.envelope_seq,
                    updated_at = excluded.updated_at
                "#,
                params![
                    scope_key,
                    eval.next_clock_hwm_secs,
                    now_secs,
                    p.envelope_seq
                ],
            )
            .map_err(|e| SqliteActivateReject::Problem(sqlite_err(e)))?;

            conn.execute(
                r#"
                INSERT INTO lic_scope_state (
                    scope_key, lic_state_id, account_id, instance_id, last_accepted_envelope_seq,
                    payload_sha256, signed_envelope_jcs, plane_a_state, tariffler_policy_epoch,
                    clock_anchor_epoch, tamper_detected, tamper_reason, hw_rebind_request_json, updated_at
                ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0,NULL,?11,?12)
                ON CONFLICT (scope_key) DO UPDATE SET
                    lic_state_id = excluded.lic_state_id,
                    last_accepted_envelope_seq = excluded.last_accepted_envelope_seq,
                    payload_sha256 = excluded.payload_sha256,
                    signed_envelope_jcs = excluded.signed_envelope_jcs,
                    plane_a_state = excluded.plane_a_state,
                    tariffler_policy_epoch = excluded.tariffler_policy_epoch,
                    clock_anchor_epoch = MAX(lic_scope_state.clock_anchor_epoch, excluded.clock_anchor_epoch),
                    tamper_detected = 0,
                    tamper_reason = NULL,
                    hw_rebind_request_json = excluded.hw_rebind_request_json,
                    updated_at = excluded.updated_at
                "#,
                params![
                    scope_key,
                    lic_state_id,
                    p.account_id,
                    p.plane_a_instance.instance_id,
                    p.envelope_seq,
                    verified.payload_sha256_hex,
                    verified.envelope_jcs,
                    eval.plane_a_state.as_sql_str(),
                    p.plane_c_tariffler.tariffler_policy_epoch,
                    eval.next_clock_hwm_secs,
                    hw_json,
                    now_secs,
                ],
            )
            .map_err(|e| SqliteActivateReject::Problem(sqlite_err(e)))?;
        }

        conn.execute(
            r#"
            INSERT INTO lic_org_scope_binding (org_id, scope_key, account_id, quota_rank, over_quota_demoted, updated_at)
            VALUES (?1, ?2, ?3, 100, 0, ?4)
            ON CONFLICT (org_id) DO UPDATE SET
                scope_key = excluded.scope_key,
                account_id = excluded.account_id,
                over_quota_demoted = 0,
                updated_at = excluded.updated_at
            "#,
            params![ctx.org_id.as_str(), scope_key, p.account_id, now_secs],
        )
        .map_err(|e| SqliteActivateReject::Problem(sqlite_err(e)))?;

        let diag = SqliteEntitlementDiagnostics {
            org_id: ctx.org_id.as_str().to_owned(),
            account_id: Some(p.account_id.clone()),
            plane_a_state: eval.plane_a_state.as_sql_str().to_owned(),
            mode: eval.mode,
            envelope_seq: p.envelope_seq,
            payload_sha256: Some(verified.payload_sha256_hex),
            clock_hwm_epoch_secs: eval.next_clock_hwm_secs,
            active_slots: p.plane_c_tariffler.active_slots.iter().cloned().collect(),
            monthly_ai_credits_minor: p.plane_c_tariffler.quotas.monthly_ai_credits_minor.clone(),
            reason_code: eval.reason_code,
        };
        Ok((diag, replayed))
    }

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
