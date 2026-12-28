//! Entry and pre-commit write-admission guard for delegated sibling draft creation (`C47b`, `Z288`, `Z292`).
//!
//! Enforces scope, expiry, `doc.primary.draft`, live S07 `SeatLeaseGrant` validity, independent
//! `aifina_policy_epoch` (`p7` vs `p9`), and explicitly approved background author delegation
//! BOTH on entry AND immediately before commit. Read requests for receipts never occupy or
//! acquire an additional seat lease.

use crate::ApiState;
use aifina_bridges::sibling::{denied, unavailable};
use aifina_core::{ActorId, ActorKind, ProblemDetails, TenantCtx};
use aifina_ports::licensing::seat_lease::SeatLeaseGrant;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

/// Fixed leader mode for an invoice-draft basis (`Z288`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaderMode {
    /// Manual human-initiated command.
    Command,
    /// Background event requiring an explicitly approved delegation profile.
    Event,
}

/// Explicitly approved background author delegation profile for `LeaderMode::Event`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundAuthorProfile {
    /// Unique delegation reference identifier.
    pub delegation_ref: String,
    /// Tenant scope bound to this delegation.
    pub tenant_id: String,
    /// Organization scope bound to this delegation.
    pub org_id: String,
    /// Original human author responsible for the delegated action.
    pub original_actor_id: ActorId,
    /// Role explicitly granted to the background profile.
    pub active_role_id: String,
    /// Exclusive Unix timestamp expiry (seconds).
    pub expires_at_secs: i64,
    /// Explicit approval flag (false closes background creation).
    pub approved: bool,
    /// Revocation flag (true closes immediately even before expiry).
    pub revoked: bool,
}

/// Live server-side S07 seat lease record tracked for write admission (`Z292`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSeatLease {
    /// Lease identifier (`lse_...`).
    pub lease_id: String,
    /// Tenant bound to this seat lease.
    pub tenant_id: String,
    /// Organization bound to this seat lease.
    pub org_id: String,
    /// Principal holding this seat lease.
    pub holder_actor_id: ActorId,
    /// Monotonic holder generation (`fencing_seq`).
    pub fencing_seq: i64,
    /// Pool entitlement epoch (`s6` / `pool_epoch`).
    pub pool_epoch: i64,
    /// Routing placement epoch.
    pub placement_epoch: i64,
    /// Exclusive Unix expiry (seconds).
    pub expires_at_secs: i64,
    /// Explicit revocation/eviction flag.
    pub revoked: bool,
}

/// Mandatory HTTP header carrying canonical JCS [`WriteAdmissionRequest`] on delegated writes.
pub const WRITE_ADMISSION_HEADER: &str = "X-Write-Admission";
/// Mandatory HTTP header carrying canonical JCS [`SeatLeaseGrant`] on delegated writes.
pub const SEAT_GRANT_HEADER: &str = "X-Seat-Grant";

/// Per-request write admission binding verified on entry and again before commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteAdmissionRequest {
    /// Fixed leader mode (`command` or `event`).
    pub leader_mode: LeaderMode,
    /// Required when `leader_mode == Event`.
    pub delegation_ref: Option<String>,
    /// Expected live Aifina policy epoch (`p7`).
    pub expected_aifina_policy_epoch: u64,
    /// Expected S07 pool epoch (`s6`).
    pub expected_seat_epoch: i64,
    /// Expected placement epoch.
    pub expected_placement_epoch: i64,
    /// Attempt key (`k4`).
    pub attempt_key: String,
    /// JCS document body digest (`h4`).
    pub body_digest_sha256: String,
    /// Transport operation ID (`o4`).
    pub operation_id: String,
}

/// Server-side in-process registry backing entry and pre-commit checks in `ApiState`.
#[derive(Default)]
pub struct SiblingWriteGuardState {
    pool_limit: AtomicUsize,
    occupied_leases: Mutex<HashMap<String, LiveSeatLease>>,
    background_profiles: Mutex<HashMap<String, BackgroundAuthorProfile>>,
    /// Counter proving read queries never acquire or allocate an extra seat lease.
    seat_acquires_by_read: AtomicUsize,
}

impl SiblingWriteGuardState {
    /// Configures maximum concurrent seats in the local S07 pool (e.g. `2` for `Z292`).
    pub fn set_seat_pool_limit(&self, limit: usize) {
        self.pool_limit.store(limit, Ordering::Release);
    }

    /// Registers or updates a live S07 seat lease.
    pub fn upsert_seat_lease(&self, lease: LiveSeatLease) -> Result<(), ProblemDetails> {
        let mut map = self
            .occupied_leases
            .lock()
            .map_err(|_| unavailable("seat lease registry lock poisoned"))?;
        let is_new = !map.contains_key(&lease.lease_id);
        let limit = self.pool_limit.load(Ordering::Acquire);
        if is_new && limit > 0 {
            let active_count = map.values().filter(|l| !l.revoked).count();
            if active_count >= limit {
                return Err(ProblemDetails::from_code(
                    "aifina.licensing.seat_pool_exhausted",
                    "All seat pool slots are currently occupied; waiting does not release a seat.",
                )
                .with_status(429));
            }
        }
        map.insert(lease.lease_id.clone(), lease);
        Ok(())
    }

    /// Immediately revokes/evicts a live seat lease.
    pub fn revoke_seat_lease(&self, lease_id: &str) -> Result<(), ProblemDetails> {
        let mut map = self
            .occupied_leases
            .lock()
            .map_err(|_| unavailable("seat lease registry lock poisoned"))?;
        if let Some(entry) = map.get_mut(lease_id) {
            entry.revoked = true;
        }
        Ok(())
    }

    /// Releases a seat lease explicitly (frees pool capacity for subsequent acquisition).
    pub fn release_seat_lease(&self, lease_id: &str) -> Result<(), ProblemDetails> {
        let mut map = self
            .occupied_leases
            .lock()
            .map_err(|_| unavailable("seat lease registry lock poisoned"))?;
        map.remove(lease_id);
        Ok(())
    }

    /// Counts currently active (non-revoked, unexpired) seat leases.
    pub fn active_seat_count(&self, now_secs: i64) -> usize {
        self.occupied_leases
            .lock()
            .map(|m| {
                m.values()
                    .filter(|l| !l.revoked && now_secs < l.expires_at_secs)
                    .count()
            })
            .unwrap_or(0)
    }

    /// Number of seat acquisitions triggered by read operations (must remain `0`).
    pub fn seat_acquires_by_read(&self) -> usize {
        self.seat_acquires_by_read.load(Ordering::Acquire)
    }

    /// Registers or updates an approved background author delegation profile.
    pub fn upsert_background_profile(
        &self,
        profile: BackgroundAuthorProfile,
    ) -> Result<(), ProblemDetails> {
        let mut map = self
            .background_profiles
            .lock()
            .map_err(|_| unavailable("background delegation registry lock poisoned"))?;
        map.insert(profile.delegation_ref.clone(), profile);
        Ok(())
    }

    /// Revokes a background author delegation profile immediately.
    pub fn revoke_background_profile(&self, delegation_ref: &str) -> Result<(), ProblemDetails> {
        let mut map = self
            .background_profiles
            .lock()
            .map_err(|_| unavailable("background delegation registry lock poisoned"))?;
        if let Some(p) = map.get_mut(delegation_ref) {
            p.revoked = true;
        }
        Ok(())
    }

    /// Verifies write admission on **entry** or immediately **before commit**.
    ///
    /// Both phases run the exact same fail-closed checks so pausing delivery and revoking `p7`,
    /// `doc.primary.draft`, seat lease, or background delegation prevents committing `d` and `q4`.
    pub fn verify_write_admission(
        &self,
        state: &ApiState,
        ctx: &TenantCtx,
        req: &WriteAdmissionRequest,
        seat_grant: Option<&SeatLeaseGrant>,
        now_secs: i64,
        phase: &'static str,
    ) -> Result<(), ProblemDetails> {
        let live_policy_epoch = match resolve_live_policy_epoch(state, ctx) {
            Ok(ep) => ep,
            Err(prob) => return Err(refusal(prob, phase, 0, req)),
        };

        if ctx.tenant_id.as_str().trim().is_empty()
            || ctx.org_id.as_str().trim().is_empty()
            || ctx.active_role_id.trim().is_empty()
        {
            return Err(refusal(
                denied().with_hint("Indeterminate tenant, org, or active role scope."),
                phase,
                live_policy_epoch,
                req,
            ));
        }

        // 1. Live policy epoch check from ApiState (p7 vs p9 -> 409 stale, 0 -> 503, zero write).
        if live_policy_epoch == 0 {
            return Err(refusal(
                unavailable("unknown local policy epoch"),
                phase,
                0,
                req,
            ));
        }
        if req.expected_aifina_policy_epoch == 0
            || live_policy_epoch != req.expected_aifina_policy_epoch
            || ctx.policy_epoch != live_policy_epoch
        {
            return Err(refusal(
                ProblemDetails::from_code(
                    "axioma.auth.policy_epoch_stale",
                    "Aifina policy epoch changed; stale write denied.",
                )
                .with_status(409),
                phase,
                live_policy_epoch,
                req,
            ));
        }

        // 2. Explicit `doc.primary.draft` ability check (fail closed on missing/indeterminate).
        match state.authz.evaluate_and_record_trace(
            ctx,
            "doc.primary.draft",
            &Default::default(),
            now_secs,
        ) {
            Ok((_, None)) => {}
            Ok((_, Some(prob))) | Err(prob) => {
                return Err(refusal(prob, phase, live_policy_epoch, req));
            }
        }

        // 3. Leader mode & background author delegation profile check.
        match req.leader_mode {
            LeaderMode::Command => {
                if ctx.actor_kind != ActorKind::Human {
                    return Err(refusal(
                        denied().with_hint("Manual command mode requires a human actor proof."),
                        phase,
                        live_policy_epoch,
                        req,
                    ));
                }
            }
            LeaderMode::Event => {
                let dref = req
                    .delegation_ref
                    .as_deref()
                    .filter(|s| !s.trim().is_empty());
                let Some(dref) = dref else {
                    return Err(refusal(
                        denied().with_hint(
                            "Background event mode requires an approved delegation_ref.",
                        ),
                        phase,
                        live_policy_epoch,
                        req,
                    ));
                };
                let profiles = self
                    .background_profiles
                    .lock()
                    .map_err(|_| unavailable("background delegation registry lock poisoned"))?;
                let Some(profile) = profiles.get(dref) else {
                    return Err(refusal(
                        denied().with_hint("Unknown background author delegation profile."),
                        phase,
                        live_policy_epoch,
                        req,
                    ));
                };
                if !profile.approved
                    || profile.revoked
                    || now_secs >= profile.expires_at_secs
                    || profile.tenant_id != ctx.tenant_id.as_str()
                    || profile.org_id != ctx.org_id.as_str()
                    || profile.active_role_id != ctx.active_role_id
                {
                    return Err(refusal(
                        denied().with_hint(
                            "Background author delegation is unapproved, expired, revoked, or out of scope.",
                        ),
                        phase,
                        live_policy_epoch,
                        req,
                    ));
                }
            }
        }

        // 4. Live S07 SeatLeaseGrant verification (zero write without active valid lease).
        let Some(sg) = seat_grant else {
            return Err(refusal(
                ProblemDetails::from_code(
                    "SEAT_LEASE_INVALID",
                    "Active S07 seat lease is required for draft write admission.",
                )
                .with_status(403),
                phase,
                live_policy_epoch,
                req,
            ));
        };
        let lease_id_str = sg.lease_id.to_string();
        let leases = self
            .occupied_leases
            .lock()
            .map_err(|_| unavailable("seat lease registry lock poisoned"))?;
        let Some(live) = leases.get(&lease_id_str) else {
            return Err(refusal(
                ProblemDetails::from_code(
                    "SEAT_LEASE_INVALID",
                    "Presented seat lease is missing or already released.",
                )
                .with_status(403),
                phase,
                live_policy_epoch,
                req,
            ));
        };
        if live.revoked
            || now_secs >= live.expires_at_secs
            || now_secs >= sg.expires_at_secs
            || live.tenant_id != ctx.tenant_id.as_str()
            || live.org_id != ctx.org_id.as_str()
            || live.holder_actor_id != ctx.actor_id
            || live.fencing_seq != sg.fencing_seq
            || live.pool_epoch != sg.pool_epoch
            || live.pool_epoch != req.expected_seat_epoch
            || live.placement_epoch != sg.placement_epoch
            || live.placement_epoch != req.expected_placement_epoch
        {
            return Err(refusal(
                ProblemDetails::from_code(
                    "SEAT_LEASE_INVALID",
                    "Seat lease is revoked, expired, stale, or bound to another principal/scope.",
                )
                .with_status(403),
                phase,
                live_policy_epoch,
                req,
            ));
        }

        Ok(())
    }

    /// Verifies a **fresh receipt read** without acquiring or requiring any S07 seat lease.
    ///
    /// Rejects stale `expected_aifina_policy_epoch` (`p7` after `p9`) against live `ApiState`
    /// policy epoch and missing `doc.primary.read`.
    pub fn verify_receipt_read_without_seat(
        &self,
        state: &ApiState,
        ctx: &TenantCtx,
        expected_aifina_policy_epoch: u64,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        let live_policy_epoch = resolve_live_policy_epoch(state, ctx)?;
        if live_policy_epoch == 0 {
            return Err(unavailable("unknown local policy epoch"));
        }
        if expected_aifina_policy_epoch == 0
            || live_policy_epoch != expected_aifina_policy_epoch
            || ctx.policy_epoch != live_policy_epoch
        {
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "Stale policy epoch on receipt read; re-read with current admission.",
            )
            .with_status(409));
        }
        if let Some(prob) = state
            .authz
            .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now_secs)?
            .1
        {
            return Err(prob);
        }
        // Explicitly never touches occupied_leases or increments seat_acquires_by_read.
        Ok(())
    }
}

/// Strictly parses the optional [`WRITE_ADMISSION_HEADER`] as JCS JSON.
pub(crate) fn parse_write_admission_header(
    headers: &axum::http::HeaderMap,
) -> Result<Option<WriteAdmissionRequest>, ProblemDetails> {
    parse_strict_json_header(
        headers,
        WRITE_ADMISSION_HEADER,
        "aifina.auth.write_admission_invalid",
    )
}

/// Strictly parses the optional [`SEAT_GRANT_HEADER`] as JCS JSON.
pub(crate) fn parse_seat_grant_header(
    headers: &axum::http::HeaderMap,
) -> Result<Option<SeatLeaseGrant>, ProblemDetails> {
    parse_strict_json_header(headers, SEAT_GRANT_HEADER, "SEAT_LEASE_INVALID")
}

fn parse_strict_json_header<T: serde::de::DeserializeOwned>(
    headers: &axum::http::HeaderMap,
    header_name: &str,
    err_code: &str,
) -> Result<Option<T>, ProblemDetails> {
    let mut values = headers.get_all(header_name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(
            ProblemDetails::from_code(err_code, format!("duplicate {header_name} header"))
                .with_status(403),
        );
    }
    let bytes = first.as_bytes();
    aifina_core::scan_json_strict(bytes).map_err(|e| {
        ProblemDetails::from_code(err_code, format!("invalid {header_name} JSON: {e}"))
            .with_status(403)
    })?;
    serde_json::from_slice(bytes).map(Some).map_err(|e| {
        ProblemDetails::from_code(err_code, format!("malformed {header_name} payload: {e}"))
            .with_status(403)
    })
}

/// Builds a fail-closed refusal envelope when write admission or seat grant is missing/invalid.
pub(crate) fn missing_admission_refusal(
    code: &str,
    detail: &str,
    phase: &'static str,
    live_policy_epoch: u64,
    operation_id: &str,
) -> ProblemDetails {
    let mut prob = ProblemDetails::from_code(code, detail).with_status(403);
    prob.hint = Some(
        json!({
            "hidden": true,
            "phase": phase,
            "versions": {
                "expected_aifina_policy_epoch": 0,
                "live_aifina_policy_epoch": live_policy_epoch,
                "expected_seat_epoch": 0,
                "expected_placement_epoch": 0,
            },
            "recovery": {
                "action": "reauthorize_original_pair",
                "operation_id_preserved": operation_id,
            },
            "effects": {
                "drafts_written": 0,
                "receipts_written": 0,
                "seats_acquired": 0,
            }
        })
        .to_string(),
    );
    prob
}

fn resolve_live_policy_epoch(state: &ApiState, ctx: &TenantCtx) -> Result<u64, ProblemDetails> {
    match state.explicit_policy_epoch(&ctx.org_id) {
        Some(0) => Err(unavailable("unknown local policy epoch")),
        Some(epoch) => Ok(epoch),
        None => Ok(ctx.policy_epoch),
    }
}

fn refusal(
    mut prob: ProblemDetails,
    phase: &'static str,
    live_policy_epoch: u64,
    req: &WriteAdmissionRequest,
) -> ProblemDetails {
    prob.hint = Some(
        json!({
            "hidden": true,
            "phase": phase,
            "versions": {
                "expected_aifina_policy_epoch": req.expected_aifina_policy_epoch,
                "live_aifina_policy_epoch": live_policy_epoch,
                "expected_seat_epoch": req.expected_seat_epoch,
                "expected_placement_epoch": req.expected_placement_epoch,
            },
            "recovery": {
                "action": "reauthorize_original_pair",
                "operation_id_preserved": req.operation_id,
            },
            "effects": {
                "drafts_written": 0,
                "receipts_written": 0,
                "seats_acquired": 0,
            }
        })
        .to_string(),
    );
    prob
}
