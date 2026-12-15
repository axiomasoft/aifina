//! SQLite in-transaction command enforcement & paired state integrity checks.

mod usage_period;
use usage_period::resolve_authoritative_period_and_close_run_sqlite;
#[cfg(test)]
use usage_period::sqlite_table_exists;

use aifina_core::{ProblemDetails, ProblemViolation};
use aifina_licensing::{
    ClockAnchorCheckInput, EntitlementEvaluationInput, EntitlementEvaluationResult,
    EntitlementStateMachine, OperationLicenseClass, PlaneAState, classify_command_operation,
    parse_period_ym, verify_installed_axlic,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::SqliteEntitlementStore;
use super::state::{SqliteLicenseReject, sqlite_err};

pub(super) struct Admission {
    pub seq: i64,
    pub limit: i64,
    pub ai_slot: Option<&'static str>,
    pub account: String,
}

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
    /// Verify the bound signed license and its current slot on a reader before reserving a writer.
    pub fn check_slot_on_conn(
        &self,
        conn: &Connection,
        org: &str,
        slot: &'static str,
        now: i64,
    ) -> Result<bool, ProblemDetails> {
        let problem = |e| match e {
            SqliteLicenseReject::Problem(p) | SqliteLicenseReject::Tamper { problem: p, .. } => p,
        };
        let Some(scope) = Self::load_scope_on_conn(conn, org).map_err(problem)? else {
            return Ok(false);
        };
        let evaluation = self.evaluate_loaded(&scope, now).map_err(problem)?;
        match EntitlementStateMachine::check_operation_admission(
            &evaluation,
            OperationLicenseClass::SlotScopedMutation {
                required_slot: slot,
            },
            None,
            false,
            None,
            1,
        ) {
            Ok(()) => Ok(true),
            Err(p) if p.code == "axioma.license.slot_not_entitled" => Ok(false),
            Err(p) => Err(p),
        }
    }
    /// Enforces licensing, clock anchor, pair consistency, and slots inside an open SQLite TX.
    /// Resolves statutory completion accounting periods strictly from authoritative SQLite tables.
    /// Returns the admitted license envelope sequence (`license_admission_epoch`) when bound.
    pub fn enforce_command_on_conn(
        &self,
        conn: &Connection,
        org_id: &str,
        command_key: &str,
        payload: &Value,
        now_secs: i64,
    ) -> Result<Option<i64>, SqliteLicenseReject> {
        self.command_entitlement(conn, org_id, command_key, payload, now_secs)
            .map(|admission| admission.map(|a| a.seq))
    }
    pub(super) fn command_entitlement(
        &self,
        conn: &Connection,
        org_id: &str,
        command_key: &str,
        payload: &Value,
        now_secs: i64,
    ) -> Result<Option<Admission>, SqliteLicenseReject> {
        let op = classify_command_operation(command_key);
        if matches!(
            op,
            OperationLicenseClass::LicenseActivation
                | OperationLicenseClass::ControlPlaneNonCommercial
        ) {
            return Ok(None);
        }

        let loaded = match Self::load_scope_on_conn(conn, org_id)? {
            Some(s) => s,
            None => {
                if matches!(op, OperationLicenseClass::ReadOrExport) {
                    return Ok(None);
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

        let (target_period_ym, has_open_close_run) = if matches!(
            op,
            OperationLicenseClass::StatutoryCompletion { .. }
                | OperationLicenseClass::InstalledPackTaxCalculation
        ) {
            resolve_authoritative_period_and_close_run_sqlite(conn, org_id, payload)
                .map_err(SqliteLicenseReject::Problem)?
        } else {
            (None, false)
        };

        let ai_slot = if command_key == "controllm.reserve" {
            Some(
                super::credits::usage::tariff(|s| eval.verdict.plane_c.active_slots.contains(s))
                    .map_err(SqliteLicenseReject::Problem)?,
            )
        } else {
            None
        };
        let op = ai_slot.map_or(op, |required_slot| {
            OperationLicenseClass::SlotScopedMutation { required_slot }
        });
        let payroll = aifina_licensing::op_registry::payroll_write_class(command_key, &eval);
        EntitlementStateMachine::check_operation_admission(
            &eval,
            payroll.map_or(op, |(class, _)| class),
            target_period_ym.as_deref(),
            has_open_close_run,
            None,
            1,
        )
        .map_err(SqliteLicenseReject::Problem)?;
        if let Some((_, mode)) = payroll {
            let id = Self::deterministic_ulid("set", &format!("{org_id}/payroll.engine_mode"));
            let value = format!(r#"{{"mode":"{mode}"}}"#);
            conn.execute("INSERT INTO org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
                 VALUES (?1,?2,?3,'payroll.engine_mode',?4,'json',1,?3)
                 ON CONFLICT (org_id,key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at,
                    declaration_version=org_setting.declaration_version+1 WHERE org_setting.value<>excluded.value", params![id.as_str(), org_id, now_secs * 1000, value])
                .map_err(|e| SqliteLicenseReject::Problem(sqlite_err(e)))?;
        }

        if eval.next_clock_hwm_secs > loaded.clock_hwm {
            conn.execute(
                "UPDATE lic_clock_anchor SET hwm_epoch_secs = MAX(hwm_epoch_secs, ?2), last_os_now_secs = ?3, updated_at = ?3 WHERE scope_key = ?1",
                params![loaded.scope_key, eval.next_clock_hwm_secs, now_secs],
            )
            .map_err(|e| SqliteLicenseReject::Problem(sqlite_err(e)))?;
        }
        Ok(Some(Admission {
            seq: loaded.envelope_seq,
            limit: eval.verdict.plane_c.monthly_ai_credits_minor,
            ai_slot,
            account: loaded.account_id,
        }))
    }

    pub(crate) fn verify_local_pack(
        &self,
        license: &crate::adapters::assistant_local::LocalLicense,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        license.verify(
            &self.config.verifying_keys,
            self.config.local_instance_id.as_deref(),
            self.config.local_hw_traits.as_ref(),
            now,
        )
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
        let verified = match verify_installed_axlic(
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
        if p.account_id != loaded.account_id || p.envelope_seq != loaded.envelope_seq {
            return Err(SqliteLicenseReject::Problem(
                super::super::adapters::hitl::denied(),
            ));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sqlite_doc_document_view_and_doc_header_resolve_authoritative_period() -> Result<(), String>
    {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE lic_close_run_admission(org_id TEXT, close_run_id TEXT, period_ym TEXT, status TEXT) STRICT;
             CREATE TABLE doc_header(id TEXT NOT NULL, org_id TEXT NOT NULL, economic_date TEXT NOT NULL) STRICT;
             CREATE VIEW doc_document AS SELECT id, org_id, economic_date FROM doc_header;
             INSERT INTO doc_header VALUES ('doc_01J00000000000000000000001', 'org_01J00000000000000000000001', '2026-08-15');",
        )
        .map_err(|e| e.to_string())?;

        assert!(sqlite_table_exists(&conn, "doc_header").map_err(|e| e.to_string())?);
        assert!(sqlite_table_exists(&conn, "doc_document").map_err(|e| e.to_string())?);

        let (period, _) = resolve_authoritative_period_and_close_run_sqlite(
            &conn,
            "org_01J00000000000000000000001",
            &json!({"docId": "doc_01J00000000000000000000001"}),
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(period.as_deref(), Some("2026-08"));

        // Verify legacy table-only doc_document also resolves cleanly
        let legacy = Connection::open_in_memory().map_err(|e| e.to_string())?;
        legacy
            .execute_batch(
                "CREATE TABLE lic_close_run_admission(org_id TEXT, close_run_id TEXT, period_ym TEXT, status TEXT) STRICT;
                 CREATE TABLE doc_document(id TEXT NOT NULL, org_id TEXT NOT NULL, economic_date TEXT NOT NULL) STRICT;
                 INSERT INTO doc_document VALUES ('doc_01J00000000000000000000002', 'org_01J00000000000000000000001', '2026-09-10');",
            )
            .map_err(|e| e.to_string())?;
        let (legacy_period, _) = resolve_authoritative_period_and_close_run_sqlite(
            &legacy,
            "org_01J00000000000000000000001",
            &json!({"docId": "doc_01J00000000000000000000002"}),
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(legacy_period.as_deref(), Some("2026-09"));
        Ok(())
    }
}
