//! SQLite in-transaction command enforcement & paired state integrity checks.

use aifina_core::{ProblemDetails, ProblemViolation};
use aifina_licensing::{
    ClockAnchorCheckInput, EntitlementEvaluationInput, EntitlementEvaluationResult,
    EntitlementStateMachine, OperationLicenseClass, PlaneAState, classify_command_operation,
    parse_and_verify_axlic,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::SqliteEntitlementStore;
use super::state::{SqliteLicenseReject, sqlite_err};

pub(crate) struct LoadedSqliteScope {
    pub scope_key: String,
    pub account_id: String,
    pub over_quota_demoted: bool,
    pub envelope_seq: i64,
    pub signed_envelope_jcs: String,
    pub scope_plane_a_state: String,
    pub clock_hwm: i64,
    pub tamper_detected: bool,
    pub tamper_reason: Option<String>,
}

impl SqliteEntitlementStore {
    /// Enforces licensing, clock anchor, pair consistency, and slots inside an open SQLite TX.
    pub fn enforce_command_on_conn(
        &self,
        conn: &Connection,
        org_id: &str,
        command_key: &str,
        target_period_ym: Option<&str>,
        now_secs: i64,
    ) -> Result<(), SqliteLicenseReject> {
        let op = classify_command_operation(command_key);
        if matches!(
            op,
            OperationLicenseClass::LicenseActivation
                | OperationLicenseClass::ControlPlaneNonCommercial
        ) {
            return Ok(());
        }

        let loaded = match Self::load_scope_on_conn(conn, org_id)? {
            Some(s) => s,
            None => {
                if matches!(op, OperationLicenseClass::ReadOrExport) {
                    return Ok(());
                }
                return Err(SqliteLicenseReject::Problem(ProblemDetails::from_code(
                    "aifina.license.read_only_grace_expired",
                    "no verified .axlic envelope activated for standalone workstation",
                )));
            }
        };

        let eval = self.evaluate_loaded(&loaded, now_secs)?;
        if eval.plane_a_state == PlaneAState::TamperFailClosed {
            return Err(SqliteLicenseReject::Tamper {
                scope_key: loaded.scope_key,
                hwm: eval.next_clock_hwm_secs,
                reason: eval.reason_code.clone(),
                problem: ProblemDetails::from_code(
                    "aifina.license.clock_rollback_detected",
                    format!(
                        "TAMPER_FAIL_CLOSED ({}): monotonic clock/pair integrity check failed",
                        eval.reason_code
                    ),
                )
                .with_violations(vec![ProblemViolation {
                    field: "planeAState".to_owned(),
                    code: "TAMPER_FAIL_CLOSED".to_owned(),
                    message: loaded.tamper_reason.unwrap_or(eval.reason_code),
                }]),
            });
        }

        let has_open_close_run: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM lic_close_run_admission WHERE org_id = ?1 AND status = 'OPEN')",
                params![org_id],
                |r| r.get(0),
            )
            .map_err(|e| SqliteLicenseReject::Problem(sqlite_err(e)))?;

        EntitlementStateMachine::check_operation_admission(
            &eval,
            op,
            target_period_ym,
            has_open_close_run,
            None,
            1,
        )
        .map_err(SqliteLicenseReject::Problem)?;

        if eval.next_clock_hwm_secs > loaded.clock_hwm {
            conn.execute(
                "UPDATE lic_clock_anchor SET hwm_epoch_secs = MAX(hwm_epoch_secs, ?2), last_os_now_secs = ?3, updated_at = ?3 WHERE scope_key = ?1",
                params![loaded.scope_key, eval.next_clock_hwm_secs, now_secs],
            )
            .map_err(|e| SqliteLicenseReject::Problem(sqlite_err(e)))?;
        }
        Ok(())
    }

    fn load_scope_on_conn(
        conn: &Connection,
        org_id: &str,
    ) -> Result<Option<LoadedSqliteScope>, SqliteLicenseReject> {
        let binding: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT scope_key, account_id, over_quota_demoted FROM lic_org_scope_binding WHERE org_id = ?1",
                params![org_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| SqliteLicenseReject::Problem(sqlite_err(e)))?;

        let Some((scope_key, account_id, over_quota_i)) = binding else {
            return Ok(None);
        };

        let row = conn
            .query_row(
                r#"
                SELECT
                    s.last_accepted_envelope_seq, s.payload_sha256, s.signed_envelope_jcs,
                    s.plane_a_state, s.tamper_detected, s.tamper_reason,
                    c.hwm_epoch_secs, c.envelope_seq, c.tamper_detected,
                    l.envelope_seq, l.payload_sha256, l.verification_state,
                    l.signed_envelope_jcs, l.tamper_detected
                FROM lic_scope_state s
                LEFT JOIN lic_clock_anchor c ON c.scope_key = s.scope_key
                LEFT JOIN lic_state l ON l.id = s.lic_state_id
                WHERE s.scope_key = ?1
                "#,
                params![scope_key],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<i64>>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, Option<i64>>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<i64>>(13)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| SqliteLicenseReject::Problem(sqlite_err(e)))?;

        let Some((
            s_seq,
            s_sha,
            s_jcs,
            s_state,
            s_tamper,
            s_reason,
            c_hwm,
            c_seq,
            c_tamper,
            l_seq,
            l_sha,
            l_ver,
            l_jcs,
            l_tamper,
        )) = row
        else {
            return Err(SqliteLicenseReject::Tamper {
                scope_key: scope_key.clone(),
                hwm: 0,
                reason: "MISSING_SCOPE_STATE_SQLITE".to_owned(),
                problem: ProblemDetails::from_code(
                    "aifina.license.clock_rollback_detected",
                    format!("TAMPER_FAIL_CLOSED: missing lic_scope_state for `{account_id}`"),
                ),
            });
        };

        let consistent = c_hwm.is_some()
            && c_seq == Some(s_seq)
            && l_seq == Some(s_seq)
            && l_sha.as_deref() == Some(s_sha.as_str())
            && l_jcs.as_deref() == Some(s_jcs.as_str())
            && l_ver.as_deref() != Some("UNVERIFIED_LOCKED");

        if !consistent {
            return Err(SqliteLicenseReject::Tamper {
                scope_key,
                hwm: c_hwm.unwrap_or(0),
                reason: "PAIR_STATE_MISMATCH_FAIL_CLOSED".to_owned(),
                problem: ProblemDetails::from_code(
                    "aifina.license.clock_rollback_detected",
                    "TAMPER_FAIL_CLOSED: mismatch between lic_clock_anchor, lic_scope_state, and lic_state",
                ),
            });
        }

        let tamper_detected =
            s_tamper != 0 || c_tamper.unwrap_or(1) != 0 || l_tamper.unwrap_or(1) != 0;
        Ok(Some(LoadedSqliteScope {
            scope_key,
            account_id,
            over_quota_demoted: over_quota_i != 0,
            envelope_seq: s_seq,
            signed_envelope_jcs: s_jcs,
            scope_plane_a_state: s_state,
            clock_hwm: c_hwm.unwrap_or(0),
            tamper_detected,
            tamper_reason: s_reason,
        }))
    }

    fn evaluate_loaded(
        &self,
        loaded: &LoadedSqliteScope,
        now_secs: i64,
    ) -> Result<EntitlementEvaluationResult, SqliteLicenseReject> {
        let verified = match parse_and_verify_axlic(
            &loaded.signed_envelope_jcs,
            &self.config.verifying_keys,
            Some(&self.schema_validator),
        ) {
            Ok(v) => v,
            Err(problem) => {
                return Err(SqliteLicenseReject::Tamper {
                    scope_key: loaded.scope_key.clone(),
                    hwm: loaded.clock_hwm,
                    reason: "INVALID_STORED_SIGNATURE".to_owned(),
                    problem,
                });
            }
        };
        let p = &verified.envelope.payload;
        let _seq = loaded.envelope_seq;
        let _acc = &loaded.account_id;
        EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
            payload: p,
            now_secs,
            expected_instance_id: self.config.local_instance_id.as_deref(),
            local_hw_traits: self.config.local_hw_traits.as_ref(),
            clock_input: ClockAnchorCheckInput {
                os_now_epoch_secs: now_secs,
                stored_hwm_epoch_secs: loaded.clock_hwm,
                signed_receipt_utc_secs: None,
                journal_max_posted_secs: None,
                lic_state_updated_secs: None,
                envelope_clock_anchor_secs: Some(
                    p.plane_a_instance.monotonic_clock_anchor_epoch_sec,
                ),
                monotonic_timer_sample: None,
                persisted_tamper_detected: loaded.tamper_detected,
            },
            persisted_conflict_quarantine: loaded.scope_plane_a_state
                == "ENVELOPE_CONFLICT_QUARANTINE",
            over_quota_demoted: loaded.over_quota_demoted,
            all_paid_periods_closed: false,
        })
        .map_err(SqliteLicenseReject::Problem)
    }
}
