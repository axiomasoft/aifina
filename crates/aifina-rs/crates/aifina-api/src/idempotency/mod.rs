//! Idempotency coordinator (`cmd_receipt`): `Idempotency-Key` grammar, 6-component `{b,m,o,p,q,r}`
//! RFC 8785 JCS fingerprint, `lease_token` CAS (`TX1`/`TX2`), and `streaming_artifact` custody replay
//! with HTTP `Range`/`206 Partial Content`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use aifina_core::{CommandReceiptId, ProblemDetails, jcs_sha256_hex};
use aifina_ports::CustodyBlobRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default lease duration in seconds (`30 s`, `S03.01 §4`).
pub const DEFAULT_LEASE_TTL_SECONDS: i64 = 30;
/// `Retry-After` seconds emitted on `409 aifina.idempotency.command_in_progress`.
pub const IN_PROGRESS_RETRY_AFTER_SECONDS: u64 = 2;

/// Validates `Idempotency-Key` strictly against `^[\x21-\x7E]{16,128}$`.
pub fn validate_idempotency_key(raw: Option<&str>) -> Result<&str, ProblemDetails> {
    let Some(key) = raw else {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key header is required on mutating requests",
        ));
    };
    let bytes = key.as_bytes();
    if !(16..=128).contains(&bytes.len()) || !bytes.iter().all(|b| (0x21..=0x7E).contains(b)) {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key must be 16..=128 printable ASCII chars without whitespace",
        ));
    }
    Ok(key)
}

/// Canonical 6-component request tuple hashed by RFC 8785 JCS (`S03.01 §4`).
#[derive(Debug, Clone, Serialize)]
pub struct RequestTupleFingerprint<'a> {
    /// Parsed JSON body or `Value::Null`.
    pub b: &'a Value,
    /// HTTP method (`POST`, `PUT`, `PATCH`, `DELETE`).
    pub m: &'a str,
    /// Active organization ID (`org_...`).
    pub o: &'a str,
    /// Route template path (e.g. `"/api/v1/ledger/entries/{entryId}/red-storno"`).
    pub p: &'a str,
    /// Canonical sorted query parameters.
    pub q: BTreeMap<String, Vec<String>>,
    /// Route path parameters (e.g. `{"entryId": "jrn_..."}`).
    pub r: BTreeMap<String, String>,
}

/// Computes lowercase hex SHA-256 over the RFC 8785 JCS encoding of `{"b","m","o","p","q","r"}`.
pub fn compute_request_fingerprint(
    tuple: &RequestTupleFingerprint<'_>,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(tuple).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("failed to compute JCS idempotency fingerprint: {e}"),
        )
    })
}

/// Canonicalizes a raw URL query string into a sorted `BTreeMap<String, Vec<String>>`.
#[must_use]
pub fn canonicalize_query_map(raw_query: Option<&str>) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(q) = raw_query else {
        return map;
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.entry(k.to_owned()).or_default().push(v.to_owned());
    }
    for vals in map.values_mut() {
        vals.sort();
    }
    map
}

/// Stored descriptor for `streaming_artifact` idempotency replay via `FileCustodyPort`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamingArtifactDescriptor {
    /// Content-addressed custody reference (`vault://sha256/...`).
    pub blob_ref: CustodyBlobRef,
    /// SHA-256 hex digest of artifact bytes.
    pub sha256: String,
    /// Exact byte length of stored artifact.
    pub content_length: u64,
    /// Artifact MIME content type (e.g. `application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`).
    pub content_type: String,
    /// Deterministic data watermark pinned at generation time.
    pub pinned_watermark: String,
}

/// Stored completed payload of a `cmd_receipt` entry (either unary JSON or `streaming_artifact`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredReceiptOutcome {
    /// Standard unary JSON command receipt storing exact frozen canonical RFC 8785 JCS bytes
    /// for verbatim byte-for-byte replay without rebuilding metadata.
    UnaryJson {
        /// Original HTTP status code (`200` / `201`).
        status_code: u16,
        /// Exact frozen canonical RFC 8785 JCS JSON body string.
        cached_response_jcs: String,
    },
    /// Large streaming artifact persisted in `FileCustodyPort` CAS (supports HTTP `Range`/`206`).
    StreamingArtifact(StreamingArtifactDescriptor),
}

/// State of a `cmd_receipt` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptState {
    /// Active `TX1` lease held by a worker with unique `lease_token` until `lease_until_epoch_secs`.
    InProgress {
        /// Monotonic ULID CAS token rotated on every claim or expired-lease takeover.
        lease_token: String,
        /// Lease expiration timestamp in Unix epoch seconds (`now + 30s`).
        lease_until_epoch_secs: i64,
    },
    /// Exclusive `TX2` co-commit lock acquired via `begin_commit_cas` before invoking business writes.
    /// Cannot be stolen by another worker while in flight.
    Committing {
        /// Winning worker's `lease_token` holding the exclusive `TX2` commit lock.
        lease_token: String,
    },
    /// Ambiguous post-dispatch outcome: handler was cancelled (e.g., deadline timeout or dropped
    /// connection) or terminated after invoking side-effecting dispatch. The underlying write may
    /// have committed, so this claim MUST NEVER be deleted or stolen by a retry.
    Ambiguous {
        /// Original worker's `lease_token` that dispatched the command.
        lease_token: String,
    },
    /// Atomically committed `TX2` outcome.
    Completed {
        /// Completed payload (unary JSON or streaming artifact descriptor).
        outcome: StoredReceiptOutcome,
    },
}

/// Single `cmd_receipt` row keyed by `(org_id, command_key, idempotency_key)`.
#[derive(Debug, Clone)]
pub struct CmdReceiptRecord {
    /// Unique `cmd_...` receipt ID.
    pub cmd_receipt_id: CommandReceiptId,
    /// 6-component `{b,m,o,p,q,r}` SHA-256 fingerprint.
    pub fingerprint: String,
    /// Current state (`InProgress` or `Completed`).
    pub state: ReceiptState,
}

/// Result of Barrier 6 read-only `IdempotencyReplayProbe` (strictly BEFORE Barrier 7!).
#[derive(Debug, Clone)]
pub enum ReplayProbeResult {
    /// No completed record yet (or currently in-progress with matching fingerprint) -> proceed to Barrier 7.
    MissOrInProgress,
    /// Completed record found with matching fingerprint -> replay immediately (`idempotencyReplayed: true`).
    CompletedReplay {
        /// Persisted receipt ID.
        cmd_receipt_id: CommandReceiptId,
        /// Persisted outcome.
        outcome: StoredReceiptOutcome,
    },
    /// Same `(org_id, command_key, idempotency_key)` reused with a DIFFERENT `{b,m,o,p,q,r}` fingerprint -> `422`.
    FingerprintMismatch,
}

/// Lease claim returned by Barrier 8 (`TX1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedLease {
    /// Receipt ID.
    pub cmd_receipt_id: CommandReceiptId,
    /// Unique CAS token checked during `TX2` commit.
    pub lease_token: String,
    /// `true` if this claim took over a previously expired lease.
    pub stolen_expired: bool,
}

/// Thread-safe `cmd_receipt` coordinator implementing the exact `TX1` lease + `TX2` CAS state machine.
#[derive(Debug, Default)]
pub struct IdempotencyCoordinator {
    records: Mutex<HashMap<(String, String, String), CmdReceiptRecord>>,
}

impl IdempotencyCoordinator {
    /// Creates an empty idempotency coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// **Barrier 6 (strictly read-only, BEFORE Barrier 7 KillSwitch/License):**
    /// Checks for completed replay or `{b,m,o,p,q,r}` fingerprint mismatch.
    pub fn probe_replay(
        &self,
        org_id: &str,
        command_key: &str,
        idempotency_key: &str,
        fingerprint: &str,
    ) -> Result<ReplayProbeResult, ProblemDetails> {
        let guard = self.records.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "idempotency lock poisoned",
            )
        })?;
        let key = (
            org_id.to_owned(),
            command_key.to_owned(),
            idempotency_key.to_owned(),
        );
        let Some(rec) = guard.get(&key) else {
            return Ok(ReplayProbeResult::MissOrInProgress);
        };
        if rec.fingerprint != fingerprint {
            return Ok(ReplayProbeResult::FingerprintMismatch);
        }
        match &rec.state {
            ReceiptState::Completed { outcome } => Ok(ReplayProbeResult::CompletedReplay {
                cmd_receipt_id: rec.cmd_receipt_id.clone(),
                outcome: outcome.clone(),
            }),
            ReceiptState::InProgress { .. }
            | ReceiptState::Committing { .. }
            | ReceiptState::Ambiguous { .. } => Ok(ReplayProbeResult::MissOrInProgress),
        }
    }

    /// **Barrier 8 (`TX1` Claim / Expired Lease Takeover):**
    /// Inserts a fresh `InProgress` lease or atomically steals an expired lease rotating `lease_token`.
    /// Active non-expired leases return `409 aifina.idempotency.command_in_progress`.
    pub fn claim_lease(
        &self,
        org_id: &str,
        command_key: &str,
        idempotency_key: &str,
        fingerprint: &str,
        now_epoch_secs: i64,
        lease_ttl_secs: i64,
    ) -> Result<ClaimedLease, ProblemDetails> {
        let mut guard = self.records.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "idempotency lock poisoned",
            )
        })?;
        let key = (
            org_id.to_owned(),
            command_key.to_owned(),
            idempotency_key.to_owned(),
        );
        let ttl = lease_ttl_secs.max(1);

        if let Some(existing) = guard.get_mut(&key) {
            if existing.fingerprint != fingerprint {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.fingerprint_mismatch",
                    "Idempotency-Key reused with different {b,m,o,p,q,r} request tuple",
                ));
            }
            match &existing.state {
                ReceiptState::InProgress {
                    lease_until_epoch_secs,
                    ..
                } => {
                    if now_epoch_secs < *lease_until_epoch_secs {
                        return Err(ProblemDetails::from_code(
                            "aifina.idempotency.command_in_progress",
                            "concurrent request with identical Idempotency-Key is in progress",
                        ));
                    }
                    // Expired lease takeover: rotate lease_token to invalidate the stale worker!
                    let new_token = CommandReceiptId::generate().to_string();
                    existing.state = ReceiptState::InProgress {
                        lease_token: new_token.clone(),
                        lease_until_epoch_secs: now_epoch_secs + ttl,
                    };
                    return Ok(ClaimedLease {
                        cmd_receipt_id: existing.cmd_receipt_id.clone(),
                        lease_token: new_token,
                        stolen_expired: true,
                    });
                }
                ReceiptState::Committing { .. } => {
                    return Err(ProblemDetails::from_code(
                        "aifina.idempotency.command_in_progress",
                        "concurrent request with identical Idempotency-Key is actively committing",
                    ));
                }
                ReceiptState::Ambiguous { .. } => {
                    return Err(ProblemDetails::from_code(
                        "aifina.idempotency.command_in_progress",
                        "previous request with identical Idempotency-Key was cancelled after dispatch; outcome is ambiguous and cannot be re-dispatched",
                    ));
                }
                ReceiptState::Completed { .. } => {
                    return Err(ProblemDetails::from_code(
                        "aifina.idempotency.command_in_progress",
                        "receipt completed concurrently; retry to receive replayed receipt",
                    ));
                }
            }
        }

        let cmd_receipt_id = CommandReceiptId::generate();
        let lease_token = CommandReceiptId::generate().to_string();
        guard.insert(
            key,
            CmdReceiptRecord {
                cmd_receipt_id: cmd_receipt_id.clone(),
                fingerprint: fingerprint.to_owned(),
                state: ReceiptState::InProgress {
                    lease_token: lease_token.clone(),
                    lease_until_epoch_secs: now_epoch_secs + ttl,
                },
            },
        );
        Ok(ClaimedLease {
            cmd_receipt_id,
            lease_token,
            stolen_expired: false,
        })
    }

    /// **Barrier 9 (`TX2` Pre-Write CAS Lock):**
    /// Atomically verifies `expected_lease_token` and transitions `InProgress` -> `Committing`
    /// strictly BEFORE dispatching any business side effects. Once in `Committing`, no other
    /// worker can steal the lease or dispatch a duplicate write.
    pub fn begin_commit_cas(
        &self,
        org_id: &str,
        command_key: &str,
        idempotency_key: &str,
        expected_lease_token: &str,
    ) -> Result<CommandReceiptId, ProblemDetails> {
        let mut guard = self.records.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "idempotency lock poisoned",
            )
        })?;
        let key = (
            org_id.to_owned(),
            command_key.to_owned(),
            idempotency_key.to_owned(),
        );
        let Some(rec) = guard.get_mut(&key) else {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "TX2 CAS failed: cmd_receipt missing (rollback)",
            ));
        };
        match &rec.state {
            ReceiptState::InProgress { lease_token, .. } if lease_token == expected_lease_token => {
                rec.state = ReceiptState::Committing {
                    lease_token: expected_lease_token.to_owned(),
                };
                Ok(rec.cmd_receipt_id.clone())
            }
            _ => Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "TX2 CAS failed (rowcount == 0): lease_token rotated by another worker; aborting before write",
            )),
        }
    }

    /// **Barrier 9 (`TX2` Co-Commit with `lease_token` CAS):**
    /// Succeeds ONLY if the stored record is still `InProgress` or `Committing` with exact `expected_lease_token`.
    /// Returns `Err` (`rowcount == 0` -> ROLLBACK) if another worker stole an expired lease!
    pub fn commit_cas(
        &self,
        org_id: &str,
        command_key: &str,
        idempotency_key: &str,
        expected_lease_token: &str,
        outcome: StoredReceiptOutcome,
    ) -> Result<CommandReceiptId, ProblemDetails> {
        let mut guard = self.records.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "idempotency lock poisoned",
            )
        })?;
        let key = (
            org_id.to_owned(),
            command_key.to_owned(),
            idempotency_key.to_owned(),
        );
        let Some(rec) = guard.get_mut(&key) else {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "TX2 CAS failed: cmd_receipt missing (rollback)",
            ));
        };
        match &rec.state {
            ReceiptState::InProgress { lease_token, .. }
            | ReceiptState::Committing { lease_token }
                if lease_token == expected_lease_token =>
            {
                rec.state = ReceiptState::Completed { outcome };
                Ok(rec.cmd_receipt_id.clone())
            }
            _ => Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "TX2 CAS failed (rowcount == 0): lease_token rotated by another worker; rolling back",
            )),
        }
    }

    /// Transitions an active `Committing` claim to `Ambiguous` when the handler is cancelled or
    /// fails after invoking side effects. Never deletes the claim, so a retry cannot duplicate a
    /// potentially committed financial write.
    pub fn mark_ambiguous(
        &self,
        org_id: &str,
        command_key: &str,
        idempotency_key: &str,
        expected_lease_token: &str,
    ) {
        if let Ok(mut guard) = self.records.lock() {
            let key = (
                org_id.to_owned(),
                command_key.to_owned(),
                idempotency_key.to_owned(),
            );
            if let Some(rec) = guard.get_mut(&key)
                && matches!(
                    &rec.state,
                    ReceiptState::Committing { lease_token }
                        if lease_token == expected_lease_token
                )
            {
                rec.state = ReceiptState::Ambiguous {
                    lease_token: expected_lease_token.to_owned(),
                };
            }
        }
    }

    /// Releases a pre-dispatch `InProgress` claim only (strictly refuses to delete `Committing`,
    /// `Ambiguous`, or `Completed` claims so post-dispatch side effects can never be duplicated).
    pub fn release_lease(
        &self,
        org_id: &str,
        command_key: &str,
        idempotency_key: &str,
        expected_lease_token: &str,
    ) {
        if let Ok(mut guard) = self.records.lock() {
            let key = (
                org_id.to_owned(),
                command_key.to_owned(),
                idempotency_key.to_owned(),
            );
            let should_remove = guard.get(&key).is_some_and(|rec| {
                matches!(
                    &rec.state,
                    ReceiptState::InProgress { lease_token, .. }
                        if lease_token == expected_lease_token
                )
            });
            if should_remove {
                guard.remove(&key);
            }
        }
    }
}

/// Parses an HTTP `Range: bytes=<start>-<end>` header for `streaming_artifact` 206 replay.
#[must_use]
pub fn parse_single_byte_range(header_val: &str, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    let spec = header_val.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix = end_s.parse::<u64>().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len - 1));
    }
    let start = start_s.parse::<u64>().ok()?;
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total_len - 1)
    };
    if start <= end && start < total_len {
        Some((start, end))
    } else {
        None
    }
}
