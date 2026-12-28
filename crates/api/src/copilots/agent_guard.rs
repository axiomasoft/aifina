//! Agent budget, surface policy, human-proof, and idempotent voice-metering guards.
//!
//! Enforces the operational invariants shared across autonomous copilots
//! (bank statement autopilot, auditor, CFO what-if, legal RAG, radar),
//! voice (`Loqum`), and external widget hosts.

use std::collections::BTreeSet;

/// Entry surface through which an agent action is requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSurface {
    /// First-party desktop/mobile/web UI.
    TrustedUi,
    /// Voice interface (`Loqum`).
    VoiceLoqum,
    /// External host widget surface.
    ExternalWidget,
}

/// Action class evaluated by the surface and human-proof guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentActionKind {
    /// Read-only query or draft preparation.
    ReadOrDraft,
    /// External legal action (e.g. submitting a signed container).
    ExternalLegal,
    /// External banking action (e.g. pushing a payment order draft).
    ExternalBanking,
}

/// Explicit budget cap and kill/stop control attached to an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentBudget {
    /// Agent identifier (non-empty).
    pub agent_id: String,
    /// Hard budget cap in minor currency units (`i64`, must be `> 0`).
    pub cap_minor: i64,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Already consumed budget in minor currency units (`i64`, `>= 0`).
    pub spent_minor: i64,
    /// Emergency kill/stop switch.
    pub stopped: bool,
}

impl AgentBudget {
    /// Creates a new active budget guard for an agent.
    ///
    /// # Errors
    /// Returns [`AgentGuardError::InvalidBudget`] if `agent_id` is empty or `cap_minor <= 0`.
    pub fn new(
        agent_id: impl Into<String>,
        cap_minor: i64,
        currency: impl Into<String>,
    ) -> Result<Self, AgentGuardError> {
        let agent_id = agent_id.into();
        if agent_id.trim().is_empty() || cap_minor <= 0 {
            return Err(AgentGuardError::InvalidBudget);
        }
        Ok(Self {
            agent_id,
            cap_minor,
            currency: currency.into(),
            spent_minor: 0,
            stopped: false,
        })
    }

    /// Immediately stops the agent from executing any further actions.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// Reserves `amount_minor` against the agent budget.
    ///
    /// # Errors
    /// - [`AgentGuardError::AgentStopped`] if the agent has been stopped.
    /// - [`AgentGuardError::InvalidAmount`] if `amount_minor < 0`.
    /// - [`AgentGuardError::BudgetExceeded`] if spending would overflow or exceed `cap_minor`.
    pub fn charge(&mut self, amount_minor: i64, currency: &str) -> Result<(), AgentGuardError> {
        if self.stopped {
            return Err(AgentGuardError::AgentStopped);
        }
        if amount_minor < 0 {
            return Err(AgentGuardError::InvalidAmount);
        }
        if currency != self.currency {
            return Err(AgentGuardError::CurrencyMismatch);
        }
        let next = self
            .spent_minor
            .checked_add(amount_minor)
            .ok_or(AgentGuardError::BudgetExceeded)?;
        if next > self.cap_minor {
            return Err(AgentGuardError::BudgetExceeded);
        }
        self.spent_minor = next;
        Ok(())
    }
}

/// Errors returned by [`AgentBudget`], [`authorize_agent_action`], and [`SttMeter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentGuardError {
    /// Budget cap must be strictly positive and agent id must be non-empty.
    InvalidBudget,
    /// Charge amount must be non-negative.
    InvalidAmount,
    /// Charge currency does not match budget currency.
    CurrencyMismatch,
    /// Agent has been stopped via its kill/stop control.
    AgentStopped,
    /// Request would exceed the agent's explicit budget cap.
    BudgetExceeded,
    /// Policy denied the action (cannot be bypassed by voice or widget surfaces).
    PolicyDenied,
    /// External legal or banking action requires a valid `HumanActorProof`.
    HumanActorProofRequired,
}

/// Evaluates whether an agent action may proceed on the given surface.
///
/// Enforces:
/// 1. Explicit policy denials are never bypassed via `VoiceLoqum` or `ExternalWidget`.
/// 2. The agent must not be stopped.
/// 3. External legal or banking actions require a present `human_actor_proof`.
///
/// # Errors
/// Returns the corresponding [`AgentGuardError`] variant when blocked.
pub fn authorize_agent_action(
    budget: &AgentBudget,
    _surface: AgentSurface,
    action: AgentActionKind,
    policy_allowed: bool,
    human_actor_proof: Option<&str>,
) -> Result<(), AgentGuardError> {
    if !policy_allowed {
        return Err(AgentGuardError::PolicyDenied);
    }
    if budget.stopped {
        return Err(AgentGuardError::AgentStopped);
    }
    if matches!(
        action,
        AgentActionKind::ExternalLegal | AgentActionKind::ExternalBanking
    ) {
        let has_proof = human_actor_proof.is_some_and(|p| !p.trim().is_empty());
        if !has_proof {
            return Err(AgentGuardError::HumanActorProofRequired);
        }
    }
    Ok(())
}

/// Idempotent `stt_ms` metering ledger keyed by utterance/request ID.
#[derive(Debug, Default)]
pub struct SttMeter {
    seen_request_ids: BTreeSet<String>,
    total_stt_ms: u64,
}

impl SttMeter {
    /// Creates an empty STT meter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `stt_ms` strictly once per `request_id`.
    ///
    /// Returns `true` if the duration was newly recorded, or `false` if the
    /// `request_id` was already metered (duplicate/retry).
    pub fn record_once(&mut self, request_id: &str, stt_ms: u64) -> bool {
        if !self.seen_request_ids.insert(request_id.to_owned()) {
            return false;
        }
        self.total_stt_ms = self.total_stt_ms.saturating_add(stt_ms);
        true
    }

    /// Total unique metered speech-to-text milliseconds.
    #[must_use]
    pub fn total_stt_ms(&self) -> u64 {
        self.total_stt_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_budget_enforces_cap_currency_and_stop_control() {
        assert_eq!(
            AgentBudget::new("", 100, "RUB"),
            Err(AgentGuardError::InvalidBudget)
        );
        assert_eq!(
            AgentBudget::new("agt_01", 0, "RUB"),
            Err(AgentGuardError::InvalidBudget)
        );

        let mut budget = AgentBudget::new("agt_01", 1_000, "RUB").expect("valid budget");
        assert_eq!(
            budget.charge(100, "USD"),
            Err(AgentGuardError::CurrencyMismatch)
        );
        assert_eq!(budget.charge(600, "RUB"), Ok(()));
        assert_eq!(
            budget.charge(500, "RUB"),
            Err(AgentGuardError::BudgetExceeded)
        );
        assert_eq!(budget.spent_minor, 600);

        budget.stop();
        assert_eq!(budget.charge(1, "RUB"), Err(AgentGuardError::AgentStopped));
    }

    #[test]
    fn policy_denial_cannot_be_bypassed_via_voice_or_widget() {
        let budget = AgentBudget::new("agt_02", 5_000, "RUB").expect("valid budget");
        for surface in [
            AgentSurface::TrustedUi,
            AgentSurface::VoiceLoqum,
            AgentSurface::ExternalWidget,
        ] {
            assert_eq!(
                authorize_agent_action(
                    &budget,
                    surface,
                    AgentActionKind::ReadOrDraft,
                    false,
                    Some("proof_01"),
                ),
                Err(AgentGuardError::PolicyDenied)
            );
        }
    }

    #[test]
    fn external_legal_and_banking_actions_require_human_actor_proof() {
        let budget = AgentBudget::new("agt_03", 5_000, "RUB").expect("valid budget");
        for action in [
            AgentActionKind::ExternalLegal,
            AgentActionKind::ExternalBanking,
        ] {
            assert_eq!(
                authorize_agent_action(&budget, AgentSurface::TrustedUi, action, true, None),
                Err(AgentGuardError::HumanActorProofRequired)
            );
            assert_eq!(
                authorize_agent_action(&budget, AgentSurface::VoiceLoqum, action, true, Some("  ")),
                Err(AgentGuardError::HumanActorProofRequired)
            );
            assert_eq!(
                authorize_agent_action(
                    &budget,
                    AgentSurface::ExternalWidget,
                    action,
                    true,
                    Some("hap_01JXYZ"),
                ),
                Ok(())
            );
        }
    }

    #[test]
    fn stt_ms_metering_is_idempotent_per_request_id() {
        let mut meter = SttMeter::new();
        assert!(meter.record_once("utt_01", 1_250));
        assert!(!meter.record_once("utt_01", 1_250));
        assert!(!meter.record_once("utt_01", 9_999));
        assert!(meter.record_once("utt_02", 750));
        assert_eq!(meter.total_stt_ms(), 2_000);
    }
}
