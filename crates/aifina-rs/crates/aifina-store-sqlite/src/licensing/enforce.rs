//! SQLite in-transaction command enforcement & paired state integrity checks.

use aifina_core::{ProblemDetails, ProblemViolation};
use aifina_licensing::{
    ClockAnchorCheckInput, EntitlementEvaluationInput, EntitlementEvaluationResult,
    EntitlementStateMachine, OperationLicenseClass, PlaneAState, classify_command_operation,
    parse_and_verify_axlic, parse_period_ym,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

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

        EntitlementStateMachine::check_operation_admission(
            &eval,
            op,
            target_period_ym.as_deref(),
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
        Ok(Some(loaded.envelope_seq))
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

fn sqlite_table_exists(conn: &Connection, table: &str) -> Result<bool, ProblemDetails> {
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type IN ('table', 'view') AND name=?1",
            params![table],
            |r| r.get(0),
        )
        .map_err(sqlite_err)?;
    Ok(count > 0)
}

fn str_id(payload: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        payload
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })
}

fn ym_prefix(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.len() >= 7 && parse_period_ym(&t[..7]).is_ok() {
        Some(t[..7].to_owned())
    } else {
        None
    }
}

fn resolve_authoritative_period_and_close_run_sqlite(
    conn: &Connection,
    org_id: &str,
    payload: &Value,
) -> Result<(Option<String>, bool), ProblemDetails> {
    let close_run_id = str_id(payload, &["closeRunId"]);
    let resolved = if let Some(eid) = str_id(
        payload,
        &[
            "entryId",
            "reversedEntryId",
            "journalEntryId",
            "originalEntryId",
        ],
    ) {
        if sqlite_table_exists(conn, "fin_journal_entry")? {
            conn.query_row(
                "SELECT posting_period, occurred_on FROM fin_journal_entry WHERE org_id = ?1 AND id = ?2",
                params![org_id, eid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|(pp, occ)| ym_prefix(&pp).or_else(|| ym_prefix(&occ)))
        } else {
            None
        }
    } else if let Some(ref crid) = close_run_id {
        conn.query_row(
            "SELECT period_ym FROM lic_close_run_admission WHERE org_id = ?1 AND close_run_id = ?2",
            params![org_id, crid],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(sqlite_err)?
        .and_then(|s| ym_prefix(&s))
    } else if let Some(did) = str_id(payload, &["originalDocumentId", "documentId", "docId"]) {
        if sqlite_table_exists(conn, "doc_header")? {
            conn.query_row(
                "SELECT economic_date FROM doc_header WHERE org_id = ?1 AND id = ?2",
                params![org_id, did],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|s| ym_prefix(&s))
        } else if sqlite_table_exists(conn, "doc_document")? {
            conn.query_row(
                "SELECT economic_date FROM doc_document WHERE org_id = ?1 AND id = ?2",
                params![org_id, did],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|s| ym_prefix(&s))
        } else {
            None
        }
    } else if let Some(pcid) = str_id(payload, &["periodCloseId"]) {
        if sqlite_table_exists(conn, "fin_period_close")? {
            conn.query_row(
                "SELECT period_end FROM fin_period_close WHERE org_id = ?1 AND id = ?2",
                params![org_id, pcid],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_err)?
            .and_then(|s| ym_prefix(&s))
        } else {
            None
        }
    } else if let Some(pid) = str_id(payload, &["periodLockId", "periodId"]) {
        let mut found = None;
        if sqlite_table_exists(conn, "fin_period_lock")? {
            found = conn
                .query_row(
                    "SELECT period_id FROM fin_period_lock WHERE org_id = ?1 AND period_id = ?2 LIMIT 1",
                    params![org_id, pid],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_err)?
                .and_then(|s| ym_prefix(&s));
        }
        if found.is_none() {
            found = conn
                .query_row(
                    "SELECT period_ym FROM lic_close_run_admission WHERE org_id = ?1 AND (period_ym = ?2 OR close_run_id = ?2) LIMIT 1",
                    params![org_id, pid],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_err)?
                .and_then(|s| ym_prefix(&s));
        }
        found
    } else {
        None
    };

    let has_open = if let Some(ref crid) = close_run_id {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM lic_close_run_admission WHERE org_id = ?1 AND close_run_id = ?2 AND status = 'OPEN')",
            params![org_id, crid],
            |r| r.get(0),
        )
        .map_err(sqlite_err)?
    } else if let Some(ref ym) = resolved {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM lic_close_run_admission WHERE org_id = ?1 AND period_ym = ?2 AND status = 'OPEN')",
            params![org_id, ym],
            |r| r.get(0),
        )
        .map_err(sqlite_err)?
    } else {
        false
    };

    Ok((resolved, has_open))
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
