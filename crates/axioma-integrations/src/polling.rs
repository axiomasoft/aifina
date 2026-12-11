//! Generic cursor-based polling state machine, integer rate-limit backoff,
//! and Dual-DB optimistic CAS cursor storage over `integ_poll_cursor`.

use aifina_core::{OrgId, ProblemDetails, canonicalize_jcs_string, scan_json_strict};
use aifina_ports::{DualDbSqlTx, SqlParam};
use serde::{Deserialize, Serialize};

/// Deterministic cursor state across heterogeneous external polling APIs
/// (offset lists, expiring opaque tokens, async export jobs, artifact downloads).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE", deny_unknown_fields)]
pub enum PollCursorPhase {
    /// Fresh stream prior to first page request.
    Initial,
    /// Monotonic numeric page offset.
    Offset {
        /// Zero-based item offset.
        offset: u64,
    },
    /// Opaque provider token with optional expiration timestamp (`Unix epoch seconds`).
    OpaqueToken {
        /// Provider continuation token.
        token: String,
        /// Optional expiry epoch seconds after which the token resets cleanly.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_sec: Option<i64>,
    },
    /// Asynchronous remote report/export job awaiting completion.
    AsyncJob {
        /// Provider job identifier.
        job_id: String,
        /// Earliest next status check timestamp (`Unix epoch seconds`).
        ready_after_sec: i64,
    },
    /// Generated remote artifact ready for download via controlled egress.
    ArtifactReady {
        /// HTTPS artifact URI.
        artifact_uri: String,
    },
    /// Terminal stream completion.
    Completed,
}

impl PollCursorPhase {
    /// Storage discriminator matching `integ_poll_cursor.cursor_phase`.
    #[must_use]
    pub const fn phase_code(&self) -> &'static str {
        match self {
            Self::Initial => "INITIAL",
            Self::Offset { .. } => "OFFSET",
            Self::OpaqueToken { .. } => "OPAQUE_TOKEN",
            Self::AsyncJob { .. } => "ASYNC_JOB",
            Self::ArtifactReady { .. } => "ARTIFACT_READY",
            Self::Completed => "COMPLETED",
        }
    }

    /// Validates structural invariants on cursor identifiers and URIs.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        match self {
            Self::Initial | Self::Offset { .. } | Self::Completed => Ok(()),
            Self::OpaqueToken { token, .. } => {
                if token.len() > 1024 {
                    return Err(invalid_cursor("opaque cursor token exceeds 1024 bytes"));
                }
                Ok(())
            }
            Self::AsyncJob { job_id, .. } => {
                let safe = !job_id.is_empty()
                    && job_id.len() <= 256
                    && job_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
                if !safe {
                    return Err(invalid_cursor("invalid async poll job identifier"));
                }
                Ok(())
            }
            Self::ArtifactReady { artifact_uri } => {
                if !artifact_uri.starts_with("https://") || artifact_uri.len() > 2048 {
                    return Err(invalid_cursor(
                        "poll artifact URI must be a bounded HTTPS URL",
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Pure integer polling cadence and exponential rate-limit backoff policy (zero floats).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollBackoffPolicy {
    /// Minimum fixed cooldown between successive requests (`>= 0` seconds).
    pub min_interval_sec: i64,
    /// Initial retry backoff on failure or HTTP 429 (`>= 1` seconds).
    pub base_backoff_sec: i64,
    /// Upper ceiling on computed backoff (`>= base_backoff_sec` seconds).
    pub max_backoff_sec: i64,
    /// Optional lifetime for expiring opaque provider cursors.
    pub opaque_cursor_ttl_sec: Option<i64>,
}

impl Default for PollBackoffPolicy {
    fn default() -> Self {
        Self {
            min_interval_sec: 10,
            base_backoff_sec: 5,
            max_backoff_sec: 3_600,
            opaque_cursor_ttl_sec: Some(900),
        }
    }
}

impl PollBackoffPolicy {
    /// Computes deterministic integer exponential backoff (`base * 2^(failures - 1)`),
    /// respecting an optional provider `Retry-After` hint and capped at `max_backoff_sec`.
    #[must_use]
    pub fn retry_delay_sec(
        &self,
        consecutive_failures: u32,
        provider_retry_after_sec: Option<i64>,
    ) -> i64 {
        let base = self.base_backoff_sec.max(1);
        let cap = self.max_backoff_sec.max(base);
        let shift = consecutive_failures.saturating_sub(1).min(20);
        let factor = 1_i64.checked_shl(shift).unwrap_or(i64::MAX);
        let computed = base.saturating_mul(factor).min(cap);
        match provider_retry_after_sec {
            Some(hint) if hint > 0 => computed.max(hint).min(cap),
            _ => computed,
        }
    }
}

/// Persistent cursor and rate-limit state for one `(org_id, connector_key, stream_key)` stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollCursorState {
    /// Connector identifier (e.g. `"commerce_settlement"`, `"edo_mailbox"`).
    pub connector_key: String,
    /// Unique stream identifier within the connector (e.g. report/account/mailbox key).
    pub stream_key: String,
    /// Current cursor phase.
    pub phase: PollCursorPhase,
    /// Earliest Unix epoch second at which the next poll is permitted.
    pub next_poll_after_sec: i64,
    /// Consecutive transient failures or rate-limit responses.
    pub consecutive_failures: u32,
    /// Monotonic optimistic CAS version (`>= 1`).
    pub cursor_version: i64,
}

impl PollCursorState {
    /// Creates an initial cursor state ready to poll immediately.
    pub fn initial(
        connector_key: impl Into<String>,
        stream_key: impl Into<String>,
    ) -> Result<Self, ProblemDetails> {
        let connector_key = connector_key.into();
        let stream_key = stream_key.into();
        validate_stream_keys(&connector_key, &stream_key)?;
        Ok(Self {
            connector_key,
            stream_key,
            phase: PollCursorPhase::Initial,
            next_poll_after_sec: 0,
            consecutive_failures: 0,
            cursor_version: 1,
        })
    }

    /// Returns `true` when the stream is not completed and its backoff window has elapsed.
    #[must_use]
    pub fn is_due(&self, now_sec: i64) -> bool {
        self.phase != PollCursorPhase::Completed && now_sec >= self.next_poll_after_sec
    }

    /// Resets an expired non-empty opaque token cleanly so polling does not stall.
    #[must_use]
    pub fn effective_phase(&self, now_sec: i64, policy: &PollBackoffPolicy) -> PollCursorPhase {
        match &self.phase {
            PollCursorPhase::OpaqueToken {
                token,
                expires_at_sec: Some(expiry),
            } if !token.is_empty() && *expiry <= now_sec => PollCursorPhase::OpaqueToken {
                token: String::new(),
                expires_at_sec: policy
                    .opaque_cursor_ttl_sec
                    .map(|ttl| now_sec.saturating_add(ttl)),
            },
            other => other.clone(),
        }
    }

    /// Advances the cursor after a successful poll step, rejecting non-advancing regressions.
    pub fn advance_checked(
        &mut self,
        next: PollCursorPhase,
        now_sec: i64,
        policy: &PollBackoffPolicy,
    ) -> Result<(), ProblemDetails> {
        next.validate()?;
        match (&self.phase, &next) {
            (
                PollCursorPhase::Offset { offset: prev },
                PollCursorPhase::Offset { offset: curr },
            ) if curr <= prev => {
                return Err(invalid_cursor("polling offset did not advance"));
            }
            (
                PollCursorPhase::OpaqueToken { token: prev, .. },
                PollCursorPhase::OpaqueToken { token: curr, .. },
            ) if !prev.is_empty() && curr == prev => {
                return Err(invalid_cursor("opaque polling cursor did not advance"));
            }
            (PollCursorPhase::Completed, _) => {
                return Err(invalid_cursor("cannot advance a completed polling cursor"));
            }
            _ => {}
        }

        let next_due = match &next {
            PollCursorPhase::AsyncJob {
                ready_after_sec, ..
            } => (*ready_after_sec).max(now_sec.saturating_add(policy.min_interval_sec.max(0))),
            PollCursorPhase::Completed => now_sec,
            _ => now_sec.saturating_add(policy.min_interval_sec.max(0)),
        };

        self.phase = next;
        self.next_poll_after_sec = next_due;
        self.consecutive_failures = 0;
        Ok(())
    }

    /// Records a rate-limit (HTTP 429) or transient upstream failure and updates `next_poll_after_sec`.
    #[must_use]
    pub fn record_backoff(
        &mut self,
        now_sec: i64,
        policy: &PollBackoffPolicy,
        provider_retry_after_sec: Option<i64>,
    ) -> i64 {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let delay = policy.retry_delay_sec(self.consecutive_failures, provider_retry_after_sec);
        self.next_poll_after_sec = now_sec.saturating_add(delay);
        delay
    }
}

/// Loads a persisted polling cursor for `(org_id, connector_key, stream_key)` via [`DualDbSqlTx`].
pub async fn load_poll_cursor(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    connector_key: &str,
    stream_key: &str,
) -> Result<Option<PollCursorState>, ProblemDetails> {
    validate_stream_keys(connector_key, stream_key)?;
    let rows = tx
        .query_rows(
            "SELECT cursor_jcs, cursor_version, next_poll_after_sec, consecutive_failures \
             FROM integ_poll_cursor \
             WHERE org_id = $1 AND connector_key = $2 AND stream_key = $3",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(connector_key),
                SqlParam::from(stream_key),
            ],
        )
        .await?;

    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let cursor_jcs = row.s("cursor_jcs")?;
    scan_json_strict(cursor_jcs.as_bytes()).map_err(invalid_cursor)?;
    let phase: PollCursorPhase = serde_json::from_str(&cursor_jcs).map_err(invalid_cursor)?;
    phase.validate()?;
    let failures = u32::try_from(row.i("consecutive_failures")?)
        .map_err(|_| invalid_cursor("negative or overflow consecutive_failures"))?;

    Ok(Some(PollCursorState {
        connector_key: connector_key.to_owned(),
        stream_key: stream_key.to_owned(),
        phase,
        next_poll_after_sec: row.i("next_poll_after_sec")?,
        consecutive_failures: failures,
        cursor_version: row.i("cursor_version")?,
    }))
}

/// Persists a polling cursor using optimistic version CAS (`expected_version`).
///
/// Pass `expected_version = None` to insert a brand-new stream (`version = 1`), or
/// `Some(prev_version)` to atomically advance from `prev_version` to `prev_version + 1`.
/// Returns `409 Conflict` when another worker won the CAS race.
pub async fn save_poll_cursor_cas(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    state: &mut PollCursorState,
    expected_version: Option<i64>,
    now_utc_ms: i64,
) -> Result<i64, ProblemDetails> {
    validate_stream_keys(&state.connector_key, &state.stream_key)?;
    state.phase.validate()?;
    let lock_key = format!("integ:poll:{}:{}", state.connector_key, state.stream_key);
    tx.lock_entity(org_id.as_str(), &lock_key).await?;

    let cursor_jcs = canonicalize_jcs_string(&state.phase).map_err(invalid_cursor)?;
    let failures = i64::from(state.consecutive_failures);

    match expected_version {
        None => {
            let new_version = 1_i64;
            tx.execute(
                "INSERT INTO integ_poll_cursor \
                 (org_id, connector_key, stream_key, cursor_phase, cursor_jcs, cursor_version, \
                  next_poll_after_sec, consecutive_failures, updated_at_utc_ms) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                vec![
                    SqlParam::from(org_id.as_str()),
                    SqlParam::from(state.connector_key.as_str()),
                    SqlParam::from(state.stream_key.as_str()),
                    SqlParam::from(state.phase.phase_code()),
                    SqlParam::Json(cursor_jcs),
                    SqlParam::from(new_version),
                    SqlParam::from(state.next_poll_after_sec),
                    SqlParam::from(failures),
                    SqlParam::from(now_utc_ms),
                ],
            )
            .await?;
            state.cursor_version = new_version;
            Ok(new_version)
        }
        Some(prev) => {
            let next_version = prev
                .checked_add(1)
                .ok_or_else(|| invalid_cursor("cursor_version overflow"))?;
            let updated = tx
                .execute(
                    "UPDATE integ_poll_cursor \
                     SET cursor_phase = $4, cursor_jcs = $5, cursor_version = $6, \
                         next_poll_after_sec = $7, consecutive_failures = $8, updated_at_utc_ms = $9 \
                     WHERE org_id = $1 AND connector_key = $2 AND stream_key = $3 AND cursor_version = $10",
                    vec![
                        SqlParam::from(org_id.as_str()),
                        SqlParam::from(state.connector_key.as_str()),
                        SqlParam::from(state.stream_key.as_str()),
                        SqlParam::from(state.phase.phase_code()),
                        SqlParam::Json(cursor_jcs),
                        SqlParam::from(next_version),
                        SqlParam::from(state.next_poll_after_sec),
                        SqlParam::from(failures),
                        SqlParam::from(now_utc_ms),
                        SqlParam::from(prev),
                    ],
                )
                .await?;
            if updated != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.conflict.revision_mismatch",
                    "poll cursor CAS conflict: concurrent worker advanced cursor_version",
                )
                .with_status(409));
            }
            state.cursor_version = next_version;
            Ok(next_version)
        }
    }
}

fn validate_stream_keys(connector_key: &str, stream_key: &str) -> Result<(), ProblemDetails> {
    if connector_key.trim().is_empty()
        || connector_key.len() > 128
        || stream_key.trim().is_empty()
        || stream_key.len() > 256
    {
        return Err(invalid_cursor("invalid poll connector_key or stream_key"));
    }
    Ok(())
}

fn invalid_cursor(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_advances_monotonically_resets_expired_tokens_and_backs_off()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = PollBackoffPolicy {
            min_interval_sec: 60,
            base_backoff_sec: 5,
            max_backoff_sec: 120,
            opaque_cursor_ttl_sec: Some(900),
        };
        let mut cursor = PollCursorState::initial("commerce_api", "report_2026_05")?;
        assert!(cursor.is_due(1_000));

        // Offset progression works; regressive offset fails.
        cursor.advance_checked(PollCursorPhase::Offset { offset: 100 }, 1_000, &policy)?;
        assert!(!cursor.is_due(1_059));
        assert!(cursor.is_due(1_060));
        assert!(
            cursor
                .advance_checked(PollCursorPhase::Offset { offset: 100 }, 1_060, &policy)
                .is_err()
        );

        // Expiring opaque token resets cleanly when TTL elapsed.
        cursor.advance_checked(
            PollCursorPhase::OpaqueToken {
                token: "tok_1".into(),
                expires_at_sec: Some(2_000),
            },
            1_100,
            &policy,
        )?;
        assert_eq!(
            cursor.effective_phase(2_000, &policy),
            PollCursorPhase::OpaqueToken {
                token: String::new(),
                expires_at_sec: Some(2_900),
            }
        );

        // Integer exponential backoff honors Retry-After and max cap.
        assert_eq!(cursor.record_backoff(2_000, &policy, None), 5);
        assert_eq!(cursor.record_backoff(2_005, &policy, None), 10);
        assert_eq!(cursor.record_backoff(2_015, &policy, Some(45)), 45);
        assert_eq!(cursor.record_backoff(2_060, &policy, Some(500)), 120);
        assert_eq!(cursor.next_poll_after_sec, 2_180);

        cursor.advance_checked(PollCursorPhase::Completed, 2_180, &policy)?;
        assert!(!cursor.is_due(9_999));
        assert_eq!(cursor.consecutive_failures, 0);
        Ok(())
    }
}
