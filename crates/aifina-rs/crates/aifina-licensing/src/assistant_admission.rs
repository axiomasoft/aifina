//! Admission for an assistant operation using signed license and server-derived evidence.

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use ed25519_dalek::Signature;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{
    CANONICAL_HW_TRAITS, ClockAnchorCheckInput, CreditBudgetInvariant, EntitlementEvaluationInput,
    EntitlementEvaluationResult, EntitlementStateMachine, EnvelopeSeqOutcome, HwTraitKind,
    OperationLicenseClass, PlaneAState, ShamirShare, TrustedKeyRing, VerifiedAxlicEnvelope,
    decode_ed25519_verifying_key_b64, evaluate_envelope_seq, parse_and_verify_axlic,
    reconstruct_secret_3_of_5,
};

/// Trusted host observations scoped to the current account and installation.
pub struct AssistantEvidence<'a> {
    /// Authenticated account and optional installation from the host.
    pub account_id: &'a str,
    /// Expected signed instance ID. Unbound cloud installations use None.
    pub instance_id: Option<&'a str>,
    /// Last accepted sequence for this account and installation.
    pub stored_seq: i64,
    /// Payload hash at the last accepted sequence.
    pub stored_payload_sha256: Option<&'a str>,
    /// Persisted conflict latch.
    pub quarantined: bool,
    /// Persisted organization quota decision.
    pub over_quota: bool,
    /// Whether statutory completion for all paid periods is finished.
    pub paid_periods_closed: bool,
    /// Clock evidence including current time.
    pub clock: ClockAnchorCheckInput,
    /// Locally measured hardware trait values.
    pub traits: &'a BTreeMap<HwTraitKind, String>,
    /// Host egress policy.
    pub air_gapped: bool,
    /// Provider circuit breaker state.
    pub breaker_open: bool,
}

/// Server classification and supporting records for the underlying business operation.
pub struct AssistantOperation<'a> {
    /// Operation selected by the command or route registry.
    pub class: OperationLicenseClass,
    /// Server-resolved accounting period.
    pub period: Option<&'a str>,
    /// Existing authorized open close run.
    pub open_close_run: bool,
    /// Publication timestamp for a pack download, if applicable.
    pub package_published_at_secs: Option<i64>,
    /// Current TKS-enabled organization count.
    pub active_tks_orgs: u32,
}

/// Evidence for the requested provider.
pub enum AssistantProvider<'a> {
    /// Planned cloud reservation and current account balance.
    Cloud(CreditBudgetInvariant, i64),
    /// Provisioned shares and detached signature from the licensed local-AI key.
    Local(&'a [ShamirShare], &'a Signature),
    /// No model required.
    Deterministic,
}

/// Decision for an admitted business operation.
pub enum AssistantRoute {
    /// Issue the priced reservation before sending.
    Cloud,
    /// Secret recovered exclusively from signed, matching hardware shares.
    Local(Zeroizing<[u8; 32]>),
    /// Model-free operation with an optional commercial problem for the client.
    Deterministic(Option<Box<ProblemDetails>>),
}

fn denied(message: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", message)
}

/// Canonical signing payload for a provisioned local share bundle. Each index maps to the
/// corresponding one-based canonical hardware trait. Raw shares stay out of JSON.
pub fn local_share_signing_bytes(
    account: &str,
    instance: &str,
    payload_sha256: &str,
    shares: &[ShamirShare],
) -> Result<Vec<u8>, ProblemDetails> {
    let mut fingerprints = BTreeMap::new();
    for share in shares {
        if !(1..=5).contains(&share.index)
            || fingerprints
                .insert(
                    share.index.to_string(),
                    hex::encode(Sha256::digest(share.value_be.as_slice())),
                )
                .is_some()
        {
            return Err(denied("Invalid or repeated local hardware share index"));
        }
    }
    canonicalize_jcs_bytes(&(
        "aifina.local-ai.shares.v1",
        account,
        instance,
        payload_sha256,
        fingerprints,
    ))
    .map_err(|_| denied("Invalid local share binding"))
}

fn recover_local(
    envelope: &VerifiedAxlicEnvelope,
    state: &EntitlementEvaluationResult,
    shares: &[ShamirShare],
    signature: &Signature,
) -> Result<AssistantRoute, ProblemDetails> {
    let payload = &envelope.envelope.payload;
    let instance = payload
        .plane_a_instance
        .instance_id
        .as_deref()
        .ok_or_else(|| denied("Local AI requires a bound instance"))?;
    let key = payload
        .plane_c_tariffler
        .airgap_local_ai_ed25519_pub
        .as_deref()
        .ok_or_else(|| denied("Missing local AI verification key"))?;
    let bytes = local_share_signing_bytes(
        &payload.account_id,
        instance,
        &envelope.payload_sha256_hex,
        shares,
    )?;
    decode_ed25519_verifying_key_b64(key)?
        .verify_strict(&bytes, signature)
        .map_err(|_| denied("Invalid local AI share binding"))?;

    // evaluate_state ran verify_hw_quorum on the signed binding with these host traits.
    let hw = &state.verdict.plane_a;
    if hw.hw_matched_count.is_none() || hw.hw_drift {
        return Err(denied("Local AI requires a hardware quorum"));
    }
    let matched: Vec<_> = shares
        .iter()
        .filter(|s| {
            let kind = CANONICAL_HW_TRAITS[usize::from(s.index - 1)];
            !hw.hw_mismatched_traits
                .iter()
                .any(|name| name == kind.as_str())
        })
        .take(3)
        .cloned()
        .collect();
    reconstruct_secret_3_of_5(&matched)
        .map(AssistantRoute::Local)
        .map_err(|_| denied("Three valid matching local shares required"))
}

/// Verify the license and underlying operation before selecting a provider. The returned state
/// carries the monotonic high-water mark to persist with the caller's admission decision.
pub fn admit_assistant(
    raw_axlic: &str,
    ring: &TrustedKeyRing,
    evidence: &AssistantEvidence<'_>,
    op: &AssistantOperation<'_>,
    provider: AssistantProvider<'_>,
) -> Result<(EntitlementEvaluationResult, AssistantRoute), ProblemDetails> {
    let verified = parse_and_verify_axlic(raw_axlic, ring, None)?;
    let payload = &verified.envelope.payload;
    if payload.account_id != evidence.account_id
        || payload.plane_a_instance.instance_id.as_deref() != evidence.instance_id
    {
        return Err(denied(
            "License does not belong to this account and installation",
        ));
    }
    let seq = evaluate_envelope_seq(
        evidence.stored_seq,
        evidence.stored_payload_sha256,
        payload.envelope_seq,
        &verified.payload_sha256_hex,
    );
    if matches!(seq, EnvelopeSeqOutcome::StaleRejected { .. }) {
        return Err(ProblemDetails::from_code(
            "aifina.license.stale_envelope_seq",
            "Assistant license sequence is stale",
        )
        .with_status(409));
    }
    let mut clock = evidence.clock.clone();
    clock.envelope_clock_anchor_secs = Some(
        clock
            .envelope_clock_anchor_secs
            .unwrap_or(0)
            .max(payload.plane_a_instance.monotonic_clock_anchor_epoch_sec),
    );
    let state = EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
        payload,
        now_secs: clock.os_now_epoch_secs,
        expected_instance_id: evidence.instance_id,
        local_hw_traits: Some(evidence.traits),
        clock_input: clock,
        persisted_conflict_quarantine: evidence.quarantined
            || seq == EnvelopeSeqOutcome::ConflictQuarantine,
        over_quota_demoted: evidence.over_quota,
        all_paid_periods_closed: evidence.paid_periods_closed,
    })?;
    if state.plane_a_state == PlaneAState::TamperFailClosed {
        return Err(ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "Assistant clock evidence failed",
        ));
    }
    if state.plane_a_state == PlaneAState::EnvelopeConflictQuarantine {
        return Err(ProblemDetails::from_code(
            "aifina.license.envelope_conflict_quarantine",
            "Conflicting signed assistant license",
        )
        .with_status(409));
    }
    EntitlementStateMachine::check_operation_admission(
        &state,
        op.class,
        op.period,
        op.open_close_run,
        op.package_published_at_secs,
        op.active_tks_orgs,
    )?;
    if evidence.air_gapped && matches!(provider, AssistantProvider::Cloud(..)) {
        return Err(denied("Cloud inference is disabled on this installation"));
    }
    if evidence.breaker_open || matches!(provider, AssistantProvider::Deterministic) {
        return Ok((state, AssistantRoute::Deterministic(None)));
    }
    let slot = if matches!(provider, AssistantProvider::Local(..)) {
        "addon:local_ai_airgap"
    } else {
        "addon:ai_autopilot"
    };
    if let Err(problem) = EntitlementStateMachine::check_operation_admission(
        &state,
        OperationLicenseClass::SlotScopedMutation {
            required_slot: slot,
        },
        None,
        false,
        None,
        0,
    ) {
        return Ok((
            state,
            AssistantRoute::Deterministic(Some(Box::new(problem))),
        ));
    }
    let route = match provider {
        AssistantProvider::Cloud(mut balance, estimate) => {
            balance.verify()?;
            balance.limit_minor = balance
                .limit_minor
                .min(state.verdict.plane_c.monthly_ai_credits_minor);
            match balance.check_can_reserve(estimate) {
                Ok(()) => AssistantRoute::Cloud,
                Err(problem) if problem.status == 402 => {
                    AssistantRoute::Deterministic(Some(Box::new(
                        problem
                            .with_hint("Continue in Deterministic mode or replenish AI credits."),
                    )))
                }
                Err(problem) => return Err(problem),
            }
        }
        AssistantProvider::Local(shares, sig) => recover_local(&verified, &state, shares, sig)?,
        AssistantProvider::Deterministic => AssistantRoute::Deterministic(None),
    };
    Ok((state, route))
}
