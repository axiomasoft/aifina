//! 4-barrier `RegHub` Kill-Switch (`ArcSwap` `< 50 ns`, Dekker `SeqCst` drain, sticky
//! `SECURITY_REVOKED`, `work_step_log` parking), Apps 2B webhooks, and `Apps2bCircuitBreaker`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::domain::types::{
    FLAG_ACTIVE, FLAG_DRAINING, FLAG_HARD_REVOKED, KillReason, PluginSlotState, TripOutcome,
    WorkStepRecord, WorkStepState,
};

type HmacSha256 = Hmac<Sha256>;

/// Maximum allowed clock skew for Apps 2B `Standard Webhooks` (`±300 s`).
pub const STANDARD_WEBHOOK_MAX_SKEW_SECS: u64 = 300;

/// Errors raised when reconciling a `PARKED_IN_DOUBT` step in `work_step_log`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KillSwitchReconcileError {
    /// Step is not in `PARKED_IN_DOUBT`.
    #[error("work step state {0:?} != PARKED_IN_DOUBT")]
    NotParkedInDoubt(WorkStepState),
    /// Outbound idempotency key is empty.
    #[error("outbound_idem_key is empty")]
    MissingIdempotencyKey,
    /// Origin release SHA-256 is security-revoked.
    #[error("origin release `{0}` is security-revoked")]
    OriginReleaseRevoked(String),
}

/// RAII in-flight guard decrementing the per-module active counter on drop.
pub struct InFlightGuard {
    counter: Arc<AtomicU32>,
}
impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Release);
    }
}

/// Lock-free immutable snapshot published via `ArcSwap`.
#[derive(Debug, Clone)]
pub struct PluginEpochSnapshot {
    /// Monotonic global snapshot counter.
    pub global_epoch: u64,
    /// Per-module Kill-Switch slot table keyed by `module_id`.
    pub slots: HashMap<String, PluginSlotState>,
}

/// 4-barrier Kill-Switch coordinator shared across ingress, `TenantTx`, sandboxes, and workers.
pub struct FourBarrierKillSwitchCoordinator {
    epoch_seq: AtomicU64,
    snapshot: ArcSwap<PluginEpochSnapshot>,
}

impl FourBarrierKillSwitchCoordinator {
    /// Initializes a coordinator with initial module slots.
    #[must_use]
    pub fn new(slots: HashMap<String, PluginSlotState>) -> Self {
        let snap = PluginEpochSnapshot {
            global_epoch: 1,
            slots,
        };
        Self {
            epoch_seq: AtomicU64::new(1),
            snapshot: ArcSwap::from_pointee(snap),
        }
    }

    /// Barrier 1 (`< 50 ns` lock-free) + Dekker `SeqCst` handshake with Barrier-2 drain.
    pub fn acquire_in_flight(
        &self,
        module_id: &str,
    ) -> Result<(InFlightGuard, Arc<AtomicU8>, u64), KillReason> {
        let snap = self.snapshot.load();
        match snap.slots.get(module_id) {
            Some(PluginSlotState::Active {
                generation,
                runtime_flag,
                in_flight,
                ..
            }) => {
                in_flight.fetch_add(1, Ordering::SeqCst);
                let g = InFlightGuard {
                    counter: Arc::clone(in_flight),
                };
                match runtime_flag.load(Ordering::SeqCst) {
                    FLAG_ACTIVE => Ok((g, Arc::clone(runtime_flag), *generation)),
                    FLAG_HARD_REVOKED => Err(KillReason::SecurityRevoked),
                    _ => Err(match self.snapshot.load().slots.get(module_id) {
                        Some(PluginSlotState::ParkedByKillSwitch { reason, .. }) => *reason,
                        _ => KillReason::AdminPark,
                    }),
                }
            }
            Some(PluginSlotState::ParkedByKillSwitch { reason, .. }) => Err(*reason),
            None => Err(KillReason::AdminPark),
        }
    }

    /// Atomically trips Kill-Switch: bumps per-module `generation`, preserves sticky
    /// `SecurityRevoked`, and raises Barrier-3 `runtime_flag` via `fetch_max(SeqCst)`.
    pub fn trip(&self, module_id: &str, reason: KillReason) -> Option<TripOutcome> {
        let new_ep = self.epoch_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let mut outcome = None;
        self.snapshot.rcu(|old| {
            let Some(slot) = old.slots.get(module_id) else {
                outcome = None;
                return Arc::clone(old);
            };
            let (g, prev, rf, inf) = match slot {
                PluginSlotState::Active {
                    generation,
                    runtime_flag,
                    in_flight,
                    ..
                } => (
                    *generation,
                    None,
                    Arc::clone(runtime_flag),
                    Arc::clone(in_flight),
                ),
                PluginSlotState::ParkedByKillSwitch {
                    generation,
                    reason,
                    runtime_flag,
                    in_flight,
                } => (
                    *generation,
                    Some(*reason),
                    Arc::clone(runtime_flag),
                    Arc::clone(in_flight),
                ),
            };
            let eff = if reason == KillReason::SecurityRevoked
                || prev == Some(KillReason::SecurityRevoked)
            {
                KillReason::SecurityRevoked
            } else {
                reason
            };
            let mut next = old.slots.clone();
            let next_g = g + 1;
            next.insert(
                module_id.to_owned(),
                PluginSlotState::ParkedByKillSwitch {
                    generation: next_g,
                    reason: eff,
                    runtime_flag: rf,
                    in_flight: Arc::clone(&inf),
                },
            );
            outcome = Some(TripOutcome {
                generation: next_g,
                effective_reason: eff,
                in_flight: inf,
            });
            Arc::new(PluginEpochSnapshot {
                global_epoch: old.global_epoch.max(new_ep),
                slots: next,
            })
        });
        if let Some(out) = &outcome
            && let Some(PluginSlotState::ParkedByKillSwitch { runtime_flag, .. }) =
                self.snapshot.load().slots.get(module_id)
        {
            let f = if out.effective_reason == KillReason::SecurityRevoked {
                FLAG_HARD_REVOKED
            } else {
                FLAG_DRAINING
            };
            runtime_flag.fetch_max(f, Ordering::SeqCst);
        }
        outcome
    }

    /// Returns `true` once all in-flight invocations have released their `InFlightGuard`.
    #[must_use]
    pub fn is_drained(out: &TripOutcome) -> bool {
        out.in_flight.load(Ordering::SeqCst) == 0
    }

    /// Exports per-module `generation` map for transaction-local GUC `axioma.module_epochs`.
    #[must_use]
    pub fn module_epochs_map(&self) -> BTreeMap<String, u64> {
        let mut m = BTreeMap::new();
        for (k, v) in &self.snapshot.load().slots {
            let g = match v {
                PluginSlotState::Active { generation, .. }
                | PluginSlotState::ParkedByKillSwitch { generation, .. } => *generation,
            };
            m.insert(k.clone(), g);
        }
        m
    }

    /// Barrier-4 parking: `Prepared -> ParkedByKillSwitch`, `Sent -> ParkedInDoubt`.
    pub fn park_work_step(step: &mut WorkStepRecord, ts: i64) -> WorkStepState {
        step.state = match step.state {
            WorkStepState::Prepared => WorkStepState::ParkedByKillSwitch,
            WorkStepState::Sent => WorkStepState::ParkedInDoubt,
            other => return other,
        };
        step.updated_at_ms = ts;
        step.state
    }

    /// Reconciles `PARKED_IN_DOUBT` by verified `outbound_idem_key` and non-revoked release SHA.
    pub fn reconcile_parked_in_doubt(
        step: &mut WorkStepRecord,
        acked: bool,
        revoked: &[&str],
        ts: i64,
    ) -> Result<WorkStepState, KillSwitchReconcileError> {
        if step.state != WorkStepState::ParkedInDoubt {
            return Err(KillSwitchReconcileError::NotParkedInDoubt(step.state));
        }
        if step.outbound_idem_key.trim().is_empty() {
            return Err(KillSwitchReconcileError::MissingIdempotencyKey);
        }
        if revoked
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&step.payload_origin_release_sha))
        {
            return Err(KillSwitchReconcileError::OriginReleaseRevoked(
                step.payload_origin_release_sha.clone(),
            ));
        }
        step.state = if acked {
            WorkStepState::Acked
        } else {
            WorkStepState::Prepared
        };
        step.updated_at_ms = ts;
        Ok(step.state)
    }
}

/// Signs an Apps 2B Standard Webhook header (`v1,<b64>`) with HMAC-SHA256.
pub fn sign_standard_webhook(
    id: &str,
    ts: i64,
    body: &[u8],
    secret: &[u8],
) -> Result<String, &'static str> {
    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| "invalid webhook secret")?;
    for p in [id.as_bytes(), b".", ts.to_string().as_bytes(), b".", body] {
        mac.update(p);
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    Ok(format!("v1,{b64}"))
}

/// Verifies an Apps 2B Standard Webhook across rotated secrets (`±300 s`, panic-free on `i64::MIN`).
#[must_use]
pub fn verify_standard_webhook(
    id: &str,
    ts: i64,
    now: i64,
    body: &[u8],
    hdr: &str,
    keys: &[&[u8]],
) -> bool {
    if now.abs_diff(ts) > STANDARD_WEBHOOK_MAX_SKEW_SECS {
        return false;
    }
    keys.iter().any(|k| {
        sign_standard_webhook(id, ts, body, k).is_ok_and(|exp| {
            hdr.split_whitespace()
                .any(|c| bool::from(c.as_bytes().ct_eq(exp.as_bytes())))
        })
    })
}

/// State of [`Apps2bCircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    /// Normal closed circuit.
    Closed,
    /// Open circuit until cooldown elapses.
    Open {
        /// Timestamp when circuit opened.
        opened_at: Instant,
    },
    /// Probe state after cooldown.
    HalfOpen,
}

/// Integer-only Apps 2B Circuit Breaker (`>= 35%` errors & `>= 100` samples / 5m; 2m cooldown).
pub struct Apps2bCircuitBreaker {
    window: VecDeque<(Instant, bool)>,
    state: BreakerState,
    window_dur: Duration,
    cooldown_dur: Duration,
    min_samples: usize,
    error_pct_threshold: usize,
}
impl Default for Apps2bCircuitBreaker {
    fn default() -> Self {
        Self::new()
    }
}
impl Apps2bCircuitBreaker {
    /// Creates a breaker with normative Apps 2B thresholds (`35% / 100 / 300s / 120s`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            window: VecDeque::with_capacity(256),
            state: BreakerState::Closed,
            window_dur: Duration::from_secs(300),
            cooldown_dur: Duration::from_secs(120),
            min_samples: 100,
            error_pct_threshold: 35,
        }
    }
    /// Returns `true` if a request may proceed, transitioning `Open -> HalfOpen` after cooldown.
    pub fn allow_request(&mut self, now: Instant) -> bool {
        match self.state {
            BreakerState::Closed | BreakerState::HalfOpen => true,
            BreakerState::Open { opened_at }
                if now.duration_since(opened_at) >= self.cooldown_dur =>
            {
                self.state = BreakerState::HalfOpen;
                true
            }
            BreakerState::Open { .. } => false,
        }
    }
    /// Records one outcome at `now` and returns the updated [`BreakerState`].
    pub fn record_outcome(&mut self, now: Instant, is_error: bool) -> BreakerState {
        while self
            .window
            .front()
            .is_some_and(|(ts, _)| now.duration_since(*ts) > self.window_dur)
        {
            self.window.pop_front();
        }
        self.window.push_back((now, is_error));
        match self.state {
            BreakerState::HalfOpen if is_error => {
                self.state = BreakerState::Open { opened_at: now }
            }
            BreakerState::HalfOpen => {
                self.window.clear();
                self.state = BreakerState::Closed;
            }
            BreakerState::Closed if self.window.len() >= self.min_samples => {
                let errs = self.window.iter().filter(|(_, e)| *e).count();
                if errs.saturating_mul(100)
                    >= self.window.len().saturating_mul(self.error_pct_threshold)
                {
                    self.state = BreakerState::Open { opened_at: now };
                }
            }
            _ => {}
        }
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::moderation::{AfpkgManifest, AfpkgModerationPipeline, ModerationError};
    use crate::domain::types::{
        CompatGateAxes, PackageTier, ReleaseStatus, SandboxKind, TargetOs, UiIsolationMode,
    };
    use aifina_core::{OrgId, PrefixedUlid};
    type Ks = FourBarrierKillSwitchCoordinator;

    #[tokio::test]
    async fn reghub_moderation_tuf_airgap_and_4barrier_killswitch()
    -> Result<(), Box<dyn std::error::Error>> {
        let (pipe, sdk, sha) = (
            AfpkgModerationPipeline,
            semver::Version::parse("0.1.0")?,
            "a".repeat(64),
        );
        let mut m = AfpkgManifest {
            module_id: "ext.d".into(),
            version: "1.2.0".into(),
            tier: PackageTier::ThirdParty,
            sandbox_kind: SandboxKind::ThirdPartyWasm,
            ui_isolation_mode: UiIsolationMode::Sep1865IframeWebview,
            compat: CompatGateAxes {
                sdk_semver_req: ">=0.1.0, <1.0.0".into(),
                wit_world_version: "aifina:docs@1.0.0".into(),
                wasi_version: "0.2".into(),
                toolchain: "javy-9.1.0".into(),
                target_os: TargetOs::Linux,
                max_linear_memory_bytes: 16 * 1024 * 1024,
                max_fuel_budget: 10_000_000,
                declared_scopes: vec!["docs:invoice:read".into()],
            },
            afpkg_sha256: sha.clone(),
            wasm_imports: vec!["wasi:io/streams@0.2.0".into()],
            sep1865_protocol_version: Some("2026-01-26".into()),
        };
        let sa = pipe.validate_stage_a(&m, &sdk)?;
        assert_eq!(
            (sa.compat_axes_passed, pipe.validate_stage_b(&m, &sa, true)?),
            (8, ReleaseStatus::Published)
        );
        m.ui_isolation_mode = UiIsolationMode::FirstPartyMf2;
        assert_eq!(
            pipe.validate_stage_a(&m, &sdk),
            Err(ModerationError::ThirdPartyMf2Forbidden)
        );
        m.ui_isolation_mode = UiIsolationMode::Sep1865IframeWebview;
        m.compat.wasi_version = "0.1".into();
        assert!(matches!(
            pipe.validate_stage_a(&m, &sdk),
            Err(ModerationError::UnsupportedWasiVersion(_))
        ));
        m.compat.wasi_version = "0.2".into();
        for tc in ["componentize-js", "componentize-py"] {
            m.compat.toolchain = tc.into();
            assert!(matches!(
                pipe.validate_stage_a(&m, &sdk),
                Err(ModerationError::BannedToolchain(_))
            ));
        }

        #[cfg(feature = "tuf")]
        {
            use crate::application::tuf_verifier::{
                RegHubTufRepositoryAndVerifier as Tv, TufVerifyError as Te,
                test_support::build_airgap_usb,
            };
            use sha2::Digest;
            let body = b"afpkg-signed-bytes";
            let psha = hex::encode(Sha256::digest(body));
            let (u1, u2, u3) = (
                tempfile::tempdir()?,
                tempfile::tempdir()?,
                tempfile::tempdir()?,
            );
            let r1 = build_airgap_usb(u1.path(), "p.afpkg", body, 2, &[])?;
            assert_eq!(
                Tv.verify_airgap_usb_dir(&r1, u1.path(), "p.afpkg", 1)
                    .await?
                    .afpkg_sha256,
                psha
            );
            std::fs::remove_file(u1.path().join("metadata/revocations.json"))?;
            assert!(matches!(
                Tv.verify_airgap_usb_dir(&r1, u1.path(), "p.afpkg", 1).await,
                Err(Te::RevocationsInvalid(_))
            ));
            let r2 = build_airgap_usb(u2.path(), "p.afpkg", body, 2, &[("ext.d", &psha)])?;
            assert!(matches!(
                Tv.verify_airgap_usb_dir(&r2, u2.path(), "p.afpkg", 1).await,
                Err(Te::ReleaseRevoked { .. })
            ));
            let r3 = build_airgap_usb(u3.path(), "p.afpkg", body, 1, &[])?;
            assert!(matches!(
                Tv.verify_airgap_usb_dir(&r3, u3.path(), "p.afpkg", 1).await,
                Err(Te::RootPolicyRejected(_))
            ));
        }

        let (rf, inf) = (
            Arc::new(AtomicU8::new(FLAG_ACTIVE)),
            Arc::new(AtomicU32::new(0)),
        );
        let slot = PluginSlotState::Active {
            generation: 1,
            artifact_sha256: [7; 32],
            runtime_flag: Arc::clone(&rf),
            in_flight: inf,
        };
        let coord = Ks::new(HashMap::from([("ext.d".into(), slot)]));
        let (g, fr, g0) = coord.acquire_in_flight("ext.d").map_err(|r| r.as_str())?;
        assert_eq!((g0, fr.load(Ordering::SeqCst)), (1, FLAG_ACTIVE));
        let p = coord.trip("ext.d", KillReason::AdminPark).ok_or("slot")?;
        assert!(p.effective_reason.is_retryable() && p.generation == 2 && !Ks::is_drained(&p));
        drop(g);
        assert!(Ks::is_drained(&p));
        let rv = coord
            .trip("ext.d", KillReason::SecurityRevoked)
            .ok_or("slot")?;
        assert!(
            !rv.effective_reason.is_retryable() && rf.load(Ordering::SeqCst) == FLAG_HARD_REVOKED
        );
        assert_eq!(
            coord
                .trip("ext.d", KillReason::AdminPark)
                .ok_or("slot")?
                .effective_reason,
            KillReason::SecurityRevoked
        );
        assert_eq!(
            coord.acquire_in_flight("ext.d").err(),
            Some(KillReason::SecurityRevoked)
        );

        let mut st = WorkStepRecord {
            job_id: PrefixedUlid::from_parts("job", 1, 0, 1)?,
            step_no: 0,
            org_id: OrgId::from_parts(1, 0, 1),
            module_id: "ext.d".into(),
            outbound_idem_key: "idem-1".into(),
            payload_origin_release_sha: sha.clone(),
            state: WorkStepState::Prepared,
            attempt_count: 2,
            updated_at_ms: 100,
        };
        assert_eq!(
            (Ks::park_work_step(&mut st, 200), st.attempt_count),
            (WorkStepState::ParkedByKillSwitch, 2)
        );
        st.state = WorkStepState::Sent;
        assert_eq!(
            Ks::park_work_step(&mut st, 200),
            WorkStepState::ParkedInDoubt
        );
        assert!(matches!(
            Ks::reconcile_parked_in_doubt(&mut st, false, &[sha.as_str()], 300),
            Err(KillSwitchReconcileError::OriginReleaseRevoked(_))
        ));
        assert_eq!(
            Ks::reconcile_parked_in_doubt(&mut st, true, &[], 300)?,
            WorkStepState::Acked
        );

        let (k1, k2) = (
            b"whsec_old_0000000000000000000001",
            b"whsec_new_0000000000000000000002",
        );
        let sig = sign_standard_webhook("m1", 1_700_000_000, br#"{"ok":true}"#, k1)?;
        let chk = |ts, now, ks: &[&[u8]]| {
            verify_standard_webhook("m1", ts, now, br#"{"ok":true}"#, &sig, ks)
        };
        assert!(
            chk(1_700_000_000, 1_700_000_250, &[k2, k1])
                && !chk(1_700_000_000, 1_700_000_301, &[k1])
                && !chk(i64::MIN, 1_700_000_000, &[k1])
        );

        let (mut cb, t0) = (Apps2bCircuitBreaker::new(), Instant::now());
        let mut last = BreakerState::Closed;
        for i in 0..100 {
            last = cb.record_outcome(t0, i < 35);
        }
        assert!(
            matches!(last, BreakerState::Open { .. })
                && !cb.allow_request(t0 + Duration::from_secs(60))
        );
        assert!(cb.allow_request(t0 + Duration::from_secs(120)));
        assert_eq!(
            cb.record_outcome(t0 + Duration::from_secs(121), false),
            BreakerState::Closed
        );
        Ok(())
    }
}
