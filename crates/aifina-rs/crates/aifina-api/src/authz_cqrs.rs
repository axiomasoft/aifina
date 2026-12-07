//! `CommandBus` decorator enforcing P2.4 PDP, `AiForbiddenCommitGuard`,
//! `HumanActorProof` recheck at commit, and `AdaptiveSodEngine` (`SOD-01..10`).

use std::sync::Arc;

use aifina_authz::{
    AbacContext, AiForbiddenCommitGuard, BoundaryFreePayloadValidator, BreakGlassInput,
    ExecutionPhase, OperationProofBinding, PersonaId, SodExecutionContext, SodGovernanceMode,
    lookup_ability, resolve_effective_principal,
};
use aifina_core::{ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, HumanActorProof};
use aifina_store_pg::{
    PlacementRouter, TenantPrologueCtx, TenantTx, TenantTxPrologue, insert_sys_audit_record_in_tx,
};
use serde_json::{Value, json};

use crate::authz_control_cmds::handle_control_plane_command;
use crate::authz_runtime::{AuthzRuntime, RuntimeSodAuditSink};

tokio::task_local! {
    static CURRENT_HUMAN_PROOF: Option<HumanActorProof>;
}

/// Scopes an optional verified [`HumanActorProof`] for commit-time `CommandBus` re-verification.
pub async fn with_human_proof_ctx<F: std::future::Future>(
    proof: Option<HumanActorProof>,
    fut: F,
) -> F::Output {
    CURRENT_HUMAN_PROOF.scope(proof, fut).await
}

fn current_human_proof() -> Option<HumanActorProof> {
    CURRENT_HUMAN_PROOF.try_with(Clone::clone).ok().flatten()
}

/// `CommandBus` decorator enforcing P2.4 authz, `ai_forbidden` commit checks, `HumanActorProof`
/// recheck at commit, `AdaptiveSodEngine`, and PG persistence before delegating to `inner`.
pub struct AuthzCommandBus {
    inner: Arc<dyn CommandBus>,
    authz: AuthzRuntime,
    router: Option<Arc<PlacementRouter>>,
    clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl AuthzCommandBus {
    /// Creates an [`AuthzCommandBus`] wrapping `inner`.
    pub fn new(
        inner: Arc<dyn CommandBus>,
        authz: AuthzRuntime,
        router: Option<Arc<PlacementRouter>>,
        clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            inner,
            authz,
            router,
            clock_fn,
        }
    }
}

pub(crate) fn map_command_to_ability(command_key: &str) -> Option<&'static str> {
    match command_key {
        "personas.activate" => Some("authz.persona.switch"),
        "personas.approvals.decide" => Some("authz.approval.decide"),
        "authz.roles.clone" => Some("authz.role.clone_edit"),
        "authz.roles.grant" => Some("authz.role.grant"),
        "bank.push_payment_order_draft" | "bank.draft.push_unsigned" => {
            Some("bank.draft.push_unsigned")
        }
        "bank.batch_sign_payment_orders" | "bank.payment.sign_send" => {
            Some("bank.payment.sign_send")
        }
        "bank.draft.push_signed" => Some("bank.draft.push_signed"),
        "statutory.submit_report" | "tax.declaration.sign_submit" => {
            Some("tax.declaration.sign_submit")
        }
        "edo.document.sign_ukep" => Some("edo.document.sign_ukep"),
        "ledger.period.hard_seal" => Some("ledger.period.hard_seal"),
        "pii.subject.shred" => Some("pii.subject.shred"),
        "lic.envelope.override" => Some("lic.envelope.override"),
        "ledger.post_manual_memo" => Some("ledger.entry.post"),
        "ledger.red_storno" => Some("ledger.entry.reverse"),
        "ledger.period.soft_close" => Some("ledger.period.soft_close"),
        "party.bank_account.upsert" => Some("org.party.bank_account.upsert"),
        "treasury.payment_request.create" => Some("treasury.payment_request.create"),
        "treasury.payment_request.approve" => Some("treasury.payment_request.approve"),
        "studio.package.publish_prod" => Some("studio.package.publish_prod"),
        other => lookup_ability(other).map(|s| s.key),
    }
}

impl CommandBus for AuthzCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if !matches!(
                cmd.command_key.as_str(),
                "org.switch" | "authority.claim_dr_writer"
            ) {
                BoundaryFreePayloadValidator::validate_json(&cmd.payload, "")?;
            }
            let now_secs = (self.clock_fn)();
            let proof = current_human_proof();

            if let Some(ability_key) = map_command_to_ability(&cmd.command_key) {
                self.enforce_pdp_and_commit_proof(
                    ctx,
                    &cmd,
                    ability_key,
                    proof.as_ref(),
                    now_secs,
                )?;
            }

            if let Some(res) = handle_control_plane_command(
                &self.authz,
                self.router.as_deref(),
                ctx,
                &cmd,
                now_secs,
            )
            .await?
            {
                return Ok(res);
            }

            let sod_audit = self.evaluate_command_sod(ctx, &cmd, proof.as_ref(), now_secs)?;
            if let Some(entry) = sod_audit
                && let Some(router) = &self.router
                && let Ok(route) = router.resolve(ctx.org_id.as_str()).await
            {
                let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
                    ctx,
                    route.placement_epoch,
                    aifina_store_pg::current_pg_sandbox_mode(),
                )
                .map_err(|e| e.to_problem_details())?;
                let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                    .await
                    .map_err(|e| e.to_problem_details())?;
                insert_sys_audit_record_in_tx(
                    &mut tx,
                    &entry,
                    ctx.actor_kind,
                    ctx.correlation_id.as_str(),
                    now_secs * 1000,
                )
                .await
                .map_err(|e| e.to_problem_details())?;
                tx.commit().await.map_err(|e| e.to_problem_details())?;
            }

            self.inner.dispatch(ctx, cmd).await
        })
    }
}

impl AuthzCommandBus {
    fn enforce_pdp_and_commit_proof(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
        ability_key: &str,
        proof: Option<&HumanActorProof>,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        let (delegated_by_ai, trusted_ev, enrolled) = self.authz.with_lock(|st| {
            let del = st.ai_delegated_sessions.contains(ctx.session_id.as_str());
            let ev = proof.and_then(|p| st.trusted_mfa.get(&p.proof_token).cloned());
            let enr = st
                .enrolled_users
                .contains(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()));
            Ok((del, ev, enr))
        })?;

        let binding = OperationProofBinding {
            ability_key: ability_key.to_owned(),
            amount_minor: cmd
                .payload
                .get("amount")
                .and_then(|a| a.get("minor"))
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok()),
            account: cmd
                .payload
                .get("bankAccount")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };

        let spec = lookup_ability(ability_key);
        if spec.is_some_and(|s| s.ai_forbidden || s.requires_mfa || s.write_tier as u8 == 3)
            && (enrolled
                || spec.is_some_and(|s| s.ai_forbidden)
                || proof.is_some()
                || cmd
                    .payload
                    .get("requireProofCheck")
                    .and_then(Value::as_bool)
                    == Some(true))
            && spec.is_some_and(|s| s.ai_forbidden || s.requires_mfa)
        {
            let strict_binding = cmd.command_key != "bank.push_payment_order_draft"
                || enrolled
                || trusted_ev
                    .as_ref()
                    .and_then(|e| e.bound_operation.as_ref())
                    .is_some();
            let binding_opt = strict_binding.then_some(&binding);
            AiForbiddenCommitGuard::check(
                ExecutionPhase::Commit,
                ability_key,
                ctx.actor_kind,
                delegated_by_ai,
                proof,
                trusted_ev.as_ref(),
                &ctx.actor_id,
                &ctx.session_id,
                binding_opt,
                now_secs,
            )?;
        }

        if enrolled {
            let abac = AbacContext {
                resource_amount_minor: binding.amount_minor,
                resource_direction_id: cmd
                    .payload
                    .get("directionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                resource_created_by: cmd
                    .payload
                    .get("createdBy")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                resource_status: cmd
                    .payload
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                resource_book_code: cmd
                    .payload
                    .get("bookCode")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                resource_id: cmd
                    .payload
                    .get("resourceId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                is_executive_secret: cmd
                    .payload
                    .get("isExecutiveSecret")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let (_trace, denial) =
                self.authz
                    .evaluate_and_record_trace(ctx, ability_key, &abac, now_secs)?;
            if let Some(prob) = denial {
                return Err(prob);
            }
        }
        Ok(())
    }

    fn evaluate_command_sod(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
        proof: Option<&HumanActorProof>,
        now_secs: i64,
    ) -> Result<Option<aifina_authz::SodAuditRecord>, ProblemDetails> {
        let Some(ability_key) = map_command_to_ability(&cmd.command_key) else {
            return Ok(None);
        };
        let principal = resolve_effective_principal(
            cmd.payload.get("onBehalfOf").and_then(Value::as_str),
            cmd.payload.get("initiatorUserId").and_then(Value::as_str),
            ctx.actor_id.as_str(),
        )
        .to_owned();
        let resource_id = cmd
            .payload
            .get("resourceId")
            .and_then(Value::as_str)
            .unwrap_or(&cmd.idempotency_key)
            .to_owned();

        self.authz.with_lock(|st| {
            let mode = st
                .governance_modes
                .get(ctx.org_id.as_str())
                .copied()
                .unwrap_or(SodGovernanceMode::ControlledMatrix);

            if ability_key == "org.party.bank_account.upsert"
                && let Some(acct) = cmd.payload.get("bankAccount").and_then(Value::as_str)
            {
                st.sod
                    .latch_bank_account_change(&ctx.org_id, acct, &principal, now_secs);
            }
            if matches!(
                ability_key,
                "treasury.payment_request.create"
                    | "payroll.run.calculate"
                    | "payroll.run.post"
                    | "ledger.entry.reverse"
                    | "doc.primary.post_incoming"
                    | "inventory.stocktake.record"
                    | "studio.package.edit_sandbox"
            ) {
                st.lifecycle_steps.insert(
                    (ctx.org_id.as_str().to_owned(), resource_id.clone()),
                    (principal.clone(), ability_key.to_owned()),
                );
                return Ok(None);
            }

            let prior = st
                .lifecycle_steps
                .get(&(ctx.org_id.as_str().to_owned(), resource_id.clone()))
                .cloned();
            let mut sod_ctx = SodExecutionContext::new(
                ctx.org_id.clone(),
                principal.clone(),
                ability_key,
                "command_resource",
                resource_id.clone(),
                now_secs,
            );
            sod_ctx.mode = Some(mode);
            if let Some((pp, pa)) = prior {
                sod_ctx.prior_step_principal_id = Some(pp);
                sod_ctx.prior_step_ability = Some(pa);
            }
            sod_ctx.bank_account_key = cmd
                .payload
                .get("bankAccount")
                .and_then(Value::as_str)
                .map(str::to_owned);
            sod_ctx.amount_minor = cmd
                .payload
                .get("amount")
                .and_then(|a| a.get("minor"))
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<i64>().ok());
            sod_ctx.three_way_match_limit_minor =
                st.three_way_match_limits.get(ctx.org_id.as_str()).copied();
            sod_ctx.reason = cmd
                .payload
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            sod_ctx.requires_dual_control = cmd
                .payload
                .get("requiresDualControl")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            sod_ctx.completed_approval_id = cmd
                .payload
                .get("approvalId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            sod_ctx.solo_mfa_verified = proof.is_some();
            sod_ctx.publish_gates_passed = cmd
                .payload
                .get("publishGatesPassed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            sod_ctx.statutory_retain_until_secs = cmd
                .payload
                .get("statutoryRetainUntilSecs")
                .and_then(Value::as_i64);

            let break_glass_reason = cmd.payload.get("breakGlassReason").and_then(Value::as_str);
            let trusted_ev = proof.and_then(|p| st.trusted_mfa.get(&p.proof_token).cloned());
            let persona = PersonaId::parse(&ctx.active_role_id).unwrap_or(PersonaId::Owner);
            let bg_input = break_glass_reason.map(|r| BreakGlassInput {
                active_persona: persona,
                actor_kind: ctx.actor_kind,
                actor_user_id: &ctx.actor_id,
                session_id: &ctx.session_id,
                reason: r,
                proof,
                trusted_evidence: trusted_ev.as_ref(),
                now_secs,
            });

            let before_len = st.sod_audit_log.len();
            let mut sink = RuntimeSodAuditSink {
                log: &mut st.sod_audit_log,
                inject_failure: st.inject_sod_audit_failure,
            };
            let res = st
                .sod
                .evaluate_and_record(&sod_ctx, bg_input.as_ref(), &mut sink);
            if let Err(mut prob) = res {
                if prob.code == "aifina.auth.dual_control_required" {
                    let digest = jcs_sha256_hex(&json!({
                        "ability": ability_key,
                        "resourceId": resource_id,
                    }))
                    .unwrap_or_else(|_| "digest".to_owned());
                    let apr = st.sod.approvals.create_pending(
                        ctx.org_id.clone(),
                        "command_resource",
                        resource_id,
                        ability_key,
                        digest,
                        principal,
                        ctx.staff_epoch,
                        "usr_second_approver",
                        None,
                        now_secs,
                        None,
                    );
                    prob.detail = format!("{} (approvalId={})", prob.detail, apr.approval_id);
                }
                return Err(prob);
            }
            Ok((st.sod_audit_log.len() > before_len)
                .then(|| st.sod_audit_log.last().cloned())
                .flatten())
        })
    }
}
