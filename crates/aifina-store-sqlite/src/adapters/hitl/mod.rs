//! Transaction-bound human decisions shared by the two production stores.
pub mod lease;
mod transaction;
use aifina_authz::{
    TrustedMfaEvidence,
    xpia::{ConfirmedDecision, FrozenPlanBounds, TwoSessionTaintAirlock},
};
use aifina_core::{
    Money, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ledger::domain::journal::PostingGroup;
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, HitlDecision, HumanActorProof, Proposal,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
pub use transaction::{apply, lock_periods};

/// Only calls carrying an authenticated execution scope may reach this command.
pub const COMMAND: &str = "agent.confirm_primary";
/// Canonical MCP wire name.
pub const TOOL: &str = "aifina_edo_post_primary_doc";
/// Signed source projection. Account alternatives come from the document issuer.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Source {
    /// Owning organization.
    pub org_id: aifina_core::OrgId,
    /// Signed placement and grant versions used by the source resolver.
    pub placement_epoch: i64,
    /// Grant required for this posting.
    pub grant_id: PrefixedUlid,
    /// Effective engagement at preparation.
    pub engagement_epoch: i64,
    /// Source draft revision.
    pub revision: i64,
    /// Gross from the source document.
    pub gross: Money,
    /// VAT from the source document.
    pub vat: Money,
    /// Signed rule code.
    pub rate_code: String,
    /// Exact rate and explicit rounding used by the issuer.
    pub rate: aifina_core::RationalRate,
    /// Rounding rule.
    pub rounding: aifina_core::RoundingMode,
    /// Authorized journal projections keyed by expense account.
    pub postings: std::collections::BTreeMap<String, PostingGroup>,
}
/// Authenticated transaction inputs. No proof token or confirmation secret enters a receipt.
pub type CommitAuthorizer = dyn Fn(&TenantCtx, i64) -> Result<(), ProblemDetails> + Send + Sync;
/// Verified execution scope supplied by the MCP service.
pub struct Action {
    /// Re-evaluate the currently installed PDP at execution time.
    pub authorize: Arc<CommitAuthorizer>,
    /// Original immutable proposal.
    pub proposal: Proposal,
    /// Digest of the secret in the authenticated request state.
    pub token_digest: [u8; 32],
    /// Confirmation expiry, epoch milliseconds.
    pub expires: i64,
    /// Expected resource version and exact amounts.
    pub source: Source,
    /// Selected signed projection.
    pub account: String,
    /// Initial expense account.
    pub initial_account: String,
    /// Selected decision, or initial prepare.
    pub choice: Option<(HitlDecision, HumanActorProof, TrustedMfaEvidence)>,
    /// Canonical MCP result of a successful transaction.
    pub response: String,
}
tokio::task_local! { static ACTIVE: Arc<Action>; }
/// RFC 9457 validation response.
pub fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        .with_status(422)
        .with_hint("Review the document and prepare the proposal again.")
}
/// Confirmation state or proof does not authorize this request.
pub fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "Authenticated confirmation required",
    )
    .with_status(403)
    .with_hint("Use the owning organization and an independent enrolled human session.")
}
impl Action {
    /// Read trusted state inside its CQRS scope.
    pub fn current() -> Result<Arc<Self>, ProblemDetails> {
        ACTIVE.try_with(Arc::clone).map_err(|_| denied())
    }
    /// Bind the human ceremony to the complete journal projection as well as the plan revision.
    pub fn challenge(&self, choice: &HitlDecision) -> Result<String, ProblemDetails> {
        let plan = FrozenPlanBounds::freeze(self.proposal.clone())?;
        self.bound_challenge(plan.decision(choice)?.challenge())
    }
    fn bound_challenge(&self, challenge: &str) -> Result<String, ProblemDetails> {
        let digest = jcs_sha256_hex(&(&self.source, &self.account)).map_err(invalid)?;
        Ok(format!("{challenge}/{digest}"))
    }
    fn verify_choice(
        &self,
        ctx: &TenantCtx,
        now: i64,
        plan: &FrozenPlanBounds,
        (choice, proof, evidence): &(HitlDecision, HumanActorProof, TrustedMfaEvidence),
    ) -> Result<(ConfirmedDecision, String), ProblemDetails> {
        let decision = plan.decision(choice)?;
        let challenge = self.bound_challenge(decision.challenge())?;
        if evidence.bound_operation.as_deref() != Some(challenge.as_str()) {
            return Err(denied());
        }
        // The compound ceremony includes the frozen-plan challenge as its exact prefix.
        let mut plan_evidence = evidence.clone();
        plan_evidence.bound_operation = Some(decision.challenge().into());
        let verified = decision.verify(
            ctx,
            &TwoSessionTaintAirlock::new(ctx.org_id.clone(), ctx.session_id.clone(), false),
            proof,
            &plan_evidence,
            now / 1000,
        )?;
        Ok((verified, challenge))
    }
    /// Submit only a digest in the general-purpose outbox and idempotency payload.
    pub async fn dispatch(
        self,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        key: String,
    ) -> Result<Value, ProblemDetails> {
        if let Some(input) = &self.choice {
            let plan = FrozenPlanBounds::freeze(self.proposal.clone())?;
            self.verify_choice(ctx, jiff::Timestamp::now().as_millisecond(), &plan, input)?;
        }
        let fingerprint = jcs_sha256_hex(&(
            &ctx.actor_id,
            &ctx.session_id,
            &self.source,
            &self.account,
            self.choice
                .as_ref()
                .map(|(c, _, _)| (&self.proposal.plan_id, c)),
        ))
        .map_err(invalid)?;
        let cmd = CommandEnvelope {
            command_key: COMMAND.into(),
            idempotency_key: key,
            payload: json!({"fingerprint":fingerprint}),
        };
        let mut receipt: CommandReceipt =
            ACTIVE.scope(Arc::new(self), bus.dispatch(ctx, cmd)).await?;
        receipt
            .data
            .get_mut("toolResult")
            .map(Value::take)
            .ok_or_else(|| invalid("missing confirmation result"))
    }
    /// Durable receipt envelope shared by direct and routed commands.
    pub fn receipt(&self) -> Result<String, ProblemDetails> {
        let value: Value = serde_json::from_str(&self.response).map_err(invalid)?;
        canonicalize_jcs_string(&json!({"aggregateId":self.proposal.target_id,"toolResult":value}))
            .map_err(invalid)
    }
}
/// Apply using the native writer's active BEGIN IMMEDIATE transaction.
pub fn sqlite(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    action: &Action,
    key: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    use futures_util::FutureExt;
    if conn.is_autocommit() {
        return Err(invalid("active writer transaction required"));
    }
    if let Some(payload) = apply(
        &mut super::tax::transaction::Transaction(conn),
        ctx,
        action,
        now,
        key,
        false,
    )
    .now_or_never()
    .ok_or_else(|| invalid("SQLite transaction yielded"))?
    .map_err(sqlite_error)?
    {
        super::metadata::dispatch(conn, ctx, "doc.primary.post", &payload, key, now, false)?;
    }
    Ok(())
}

// BEFORE INSERT runs even for ON CONFLICT DO NOTHING. Both SQLite hosts must
// treat an immutable (tainted or foreign) session as an authorization failure.
fn sqlite_error(error: ProblemDetails) -> ProblemDetails {
    if error.code == "aifina.tax.storage_error" && error.detail == "ERR_SESSION_IMMUTABLE" {
        denied()
    } else {
        error
    }
}

#[test]
fn only_immutable_session_storage_errors_are_denied() {
    use aifina_tax::adapters::storage::failure;
    assert_eq!(sqlite_error(failure("ERR_SESSION_IMMUTABLE")), denied());
    for other in [
        failure("ERR_SESSION_IMMUTABLE: unexpected detail"),
        invalid("ERR_SESSION_IMMUTABLE"),
    ] {
        assert_eq!(sqlite_error(other.clone()), other);
    }
}
