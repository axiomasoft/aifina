//! Side-effect-free admission of one bank statement categorization.
use crate::dedup::StatementRow;
use aifina_authz::{
    HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence, xpia::FrozenPlanBounds,
};
use aifina_core::{ActorKind, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_ports::{HumanActorProof, scenario::StandingAuthorization};

const POST: &str = "aifina_bank_post_tx_categorization";

/// Standing authority backed by trusted MFA at issuance. Recheck revocation at admission.
pub struct VerifiedAuthorization<'a>(&'a StandingAuthorization);

impl<'a> VerifiedAuthorization<'a> {
    /// Challenge bound to tenant, bank account, grant ID, expiry and exact limits.
    pub fn challenge(grant: &StandingAuthorization) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(grant)
            .map(|hash| format!("bank.statement.post/grant/{hash}"))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            })
    }

    /// Verify at issuance. A raw token or client-asserted approval cannot admit a grant.
    pub fn issue(
        grant: &'a StandingAuthorization,
        ctx: &TenantCtx,
        proof: Option<&HumanActorProof>,
        evidence: &TrustedMfaEvidence,
        now: i64,
    ) -> Result<Self, ProblemDetails> {
        if ctx.actor_kind != ActorKind::Human
            || ctx.org_id != grant.org_id
            || ctx.actor_id != grant.grantor_id
            || grant.max_amount.minor <= 0
            || grant.minimum_confirmations == 0
            || !(1..=1_000_000_000).contains(&grant.minimum_confidence_nano)
            || grant.maximum_z_nano <= 0
            || grant.expires_at <= now
            || grant.starts_at >= grant.expires_at
            || evidence.bound_operation.is_none()
            || evidence.payment_scope.is_some()
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "standing authorization does not cover this operation",
            ));
        }
        HumanActorProofVerifier::verify(
            proof,
            Some(evidence),
            &ctx.actor_id,
            &ctx.session_id,
            Some(&OperationProofBinding {
                ability_key: Self::challenge(grant)?,
                amount_minor: Some(grant.max_amount.minor),
                account: Some(grant.account_id.to_string()),
                payment_scope: None,
            }),
            now,
        )?;
        Ok(Self(grant))
    }
}

/// Trusted, account-scoped statistical evidence for a categorization plan.
#[derive(Clone, Copy, Debug)]
pub struct CategoryHistory {
    /// Number of confirmations of the proposed category.
    pub confirmations: u32,
    /// Confidence on the closed interval [0, 10^9].
    pub confidence_rate_nano: i64,
    /// Median of historical amounts, in the statement currency.
    pub median_minor: i64,
    /// Median absolute deviation in the same currency.
    pub mad_minor: i64,
}

/// All live evidence is supplied for the same statement row and organization.
pub struct PostingEvidence<'a> {
    /// Frozen amount, target and authorized ability.
    pub plan: &'a FrozenPlanBounds,
    /// Output of account-scoped statement deduplication.
    pub row: &'a StatementRow,
    /// Verified grant from the authorization store, absent after revocation or without proof.
    pub grant: Option<&'a VerifiedAuthorization<'a>>,
    /// Risk service positively identified a green counterparty.
    pub counterparty_green: bool,
    /// Current lock for the target posting period.
    pub period: PeriodLockState,
    /// Tenant-local evidence for the proposed category.
    pub history: CategoryHistory,
}

/// Decision only. Application code dispatches an admitted ledger posting through CommandBus.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PostingDecision {
    /// No bank-side effects or signing are expressible on this path.
    Forbidden,
    /// Human review required. One-based index of the first failed gate.
    Tier2(u8),
    /// Post the specified internal bank categorization.
    Tier3,
}

/// Nine conjunctive gates over trusted facts.
pub struct Tier3NineGatesEvaluator;

impl Tier3NineGatesEvaluator {
    /// Compare the modified Z-score to the signed limit without division or truncation.
    pub fn within_mad(amount: i64, median: i64, mad: i64, maximum_z_nano: i64) -> bool {
        let deviation = (i128::from(amount) - i128::from(median)).abs();
        mad >= 0
            && maximum_z_nano > 0
            && deviation * 674_500_000 <= i128::from(mad) * i128::from(maximum_z_nano)
    }

    /// Only catalog tool 022 can receive Tier 3. A grant can never authorize payment or signing.
    pub fn evaluate(tool: &str, e: PostingEvidence<'_>, now: i64) -> PostingDecision {
        let terms = e.grant.map(|verified| verified.0);
        Self::evaluate_terms(tool, e, terms, now)
    }

    /// Evaluate persisted terms after the transaction has established their live grant and ownership.
    pub fn evaluate_terms(
        tool: &str,
        e: PostingEvidence<'_>,
        terms: Option<&StandingAuthorization>,
        now: i64,
    ) -> PostingDecision {
        if tool != POST {
            return PostingDecision::Forbidden;
        }
        let row = e.row;
        let amount = row.entry.amount;
        let plan = e.plan.proposal();
        let Some(grant) = terms else {
            return PostingDecision::Tier2(1);
        };
        let gates = [
            grant.org_id == row.scope.org
                && grant.account_id == row.scope.account
                && grant.starts_at <= now
                && now < grant.expires_at,
            plan.org_id == row.scope.org
                && plan.target_id == row.id
                && plan.preview.after == amount
                && plan.ability_key == "bank.statement.post",
            row.needs_posting() && !row.expired,
            e.period.is_open_for_rewind(),
            e.counterparty_green,
            grant.max_amount.currency == amount.currency
                && (1..=grant.max_amount.minor).contains(&amount.minor),
            e.history.confirmations >= grant.minimum_confirmations,
            (grant.minimum_confidence_nano..=1_000_000_000)
                .contains(&e.history.confidence_rate_nano),
            Self::within_mad(
                amount.minor,
                e.history.median_minor,
                e.history.mad_minor,
                grant.maximum_z_nano,
            ),
        ];
        (1_u8..)
            .zip(gates)
            .find(|(_, pass)| !pass)
            .map_or(PostingDecision::Tier3, |(gate, _)| {
                PostingDecision::Tier2(gate)
            })
    }
}
