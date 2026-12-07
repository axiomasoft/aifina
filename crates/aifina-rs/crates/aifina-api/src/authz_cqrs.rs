//! `CommandBus` decorator enforcing P2.4 fail-closed PDP, `AiForbiddenCommitGuard`,
//! `HumanActorProof` operation/amount/account binding at commit, `AdaptiveSodEngine` (`SOD-01..10`),
//! server-verified dual-control consumption, same-TX PG SoD audit co-commit, and post-commit
//! `SOD-01` latch lifecycle.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aifina_authz::{
    AbacContext, AiForbiddenCommitGuard, BankAccountLatchState, BoundaryFreePayloadValidator,
    BreakGlassInput, ExecutionPhase, OperationProofBinding, PersonaId, PreparedAuthzCommand,
    SodAuditRecord, SodExecutionContext, SodGovernanceMode, WriteTier, lookup_ability,
};
use aifina_core::{OrgId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, HumanActorProof};
use aifina_store_pg::{
    PgTx2Hook, PlacementRouter, insert_sys_audit_record_in_tx, with_authz_valid_until_ms,
    with_pg_pre_commit_guard, with_pg_tx_hook,
};
use serde_json::{Value, json};

use crate::authz_control_cmds::handle_control_plane_command;
use crate::authz_runtime::{AuthzRuntime, StagedSodAuditSink};
use crate::partner_runtime::{fetch_live_cp_staff_epochs, verify_and_build_partner_commit_guard};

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
/// recheck at commit, `AdaptiveSodEngine`, and atomic PG persistence before delegating to `inner`.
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
    if let Some(ability) = crate::adapters::metadata::command_ability(command_key) {
        return Some(ability);
    }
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
        "ledger.period.soft_close" | "ledger.period.close" => Some("ledger.period.soft_close"),
        "partner.client.handover" => Some("partner.engagement.handover"),
        "party.bank_account.upsert" => Some("org.party.bank_account.upsert"),
        "treasury.payment_request.create" => Some("treasury.payment_request.create"),
        "treasury.payment_request.approve" => Some("treasury.payment_request.approve"),
        "studio.package.publish_prod" => Some("studio.package.publish_prod"),
        other => lookup_ability(other).map(|s| s.key),
    }
}

struct SodPreDispatchPlan {
    ability_key: &'static str,
    principal: String,
    resource_id: String,
    bank_account: Option<String>,
    staged_audit: Option<SodAuditRecord>,
    consumed_approval_id: Option<String>,
}

/// Computes canonical RFC 8785 JCS SHA-256 operation digest over the exact target operation and
/// payload (stripping ONLY `approvalId` and `breakGlassReason` so retries bind identically while
/// any payload mutation invalidates the digest).
fn compute_operation_digest(
    org_id: &OrgId,
    ability_key: &str,
    resource_id: &str,
    payload: &Value,
) -> Result<String, ProblemDetails> {
    let sanitized = match payload {
        Value::Object(map) => {
            let mut copy = map.clone();
            copy.remove("approvalId");
            copy.remove("breakGlassReason");
            Value::Object(copy)
        }
        other => other.clone(),
    };
    jcs_sha256_hex(&json!({
        "orgId": org_id.as_str(),
        "ability": ability_key,
        "resourceId": resource_id,
        "payload": sanitized,
    }))
    .map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("failed to compute canonical operation digest: {e}"),
        )
    })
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

            let prepared = if let Some(ability_key) = map_command_to_ability(&cmd.command_key) {
                Some(self.enforce_pdp_and_commit_proof(
                    ctx,
                    &cmd,
                    ability_key,
                    proof.as_ref(),
                    now_secs,
                )?)
            } else {
                None
            };

            // Enforce live CP partner/delegator epochs, ConveyorRole lane isolation, and prepare
            // the CP `FOR SHARE` + `Pdp::verify_prepared_at_commit` guard held across pod TX2 COMMIT.
            let (pre_commit_guard, valid_until_ms) = verify_and_build_partner_commit_guard(
                &self.authz,
                self.router.as_deref(),
                ctx,
                &cmd.command_key,
                prepared,
                Arc::clone(&self.clock_fn),
            )
            .await?;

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

            // Refresh live CP staff_epochs for current actor and any dual-control approvers
            // so `verify_and_consume` sees revocations from other replicas immediately (`OPUS-Z7-08`).
            let cp_live_epochs = self.fetch_sod_cp_live_epochs(ctx, &cmd).await?;
            let sod_plan =
                self.evaluate_command_sod(ctx, &cmd, proof.as_ref(), &cp_live_epochs, now_secs)?;

            // M2: Co-commit SoD exception audit INSIDE the exact same PG mutation TX via
            // `with_pg_tx_hook`, while holding CP `FOR SHARE` locks + `axioma.authz_valid_until`!
            let db_audit_written = Arc::new(AtomicBool::new(false));
            let dispatch_fut = async {
                if let Some(ref plan) = sod_plan
                    && let Some(ref audit_entry) = plan.staged_audit
                    && self.router.is_some()
                {
                    let entry_for_tx = audit_entry.clone();
                    let actor_kind = ctx.actor_kind;
                    let corr_id = ctx.correlation_id.to_string();
                    let now_ms = now_secs.saturating_mul(1000);
                    let flag = Arc::clone(&db_audit_written);
                    let hook: PgTx2Hook = Arc::new(move |tx| {
                        let entry = entry_for_tx.clone();
                        let corr = corr_id.clone();
                        let written = Arc::clone(&flag);
                        Box::pin(async move {
                            insert_sys_audit_record_in_tx(tx, &entry, actor_kind, &corr, now_ms)
                                .await?;
                            written.store(true, Ordering::SeqCst);
                            Ok(())
                        })
                    });
                    with_pg_tx_hook(hook, self.inner.dispatch(ctx, cmd)).await
                } else {
                    self.inner.dispatch(ctx, cmd).await
                }
            };
            let guarded_fut = async {
                if let Some(guard) = pre_commit_guard {
                    with_pg_pre_commit_guard(guard, dispatch_fut).await
                } else {
                    dispatch_fut.await
                }
            };
            let dispatch_res = if valid_until_ms.is_some() {
                with_authz_valid_until_ms(valid_until_ms, guarded_fut).await
            } else {
                guarded_fut.await
            };

            let receipt = match dispatch_res {
                Ok(r) => r,
                Err(err) => {
                    if let Some(ref plan) = sod_plan
                        && let Some(ref apr_id) = plan.consumed_approval_id
                    {
                        let _ = self.authz.with_lock(|st| {
                            st.sod.approvals.rollback_consumption(apr_id);
                            Ok(())
                        });
                    }
                    return Err(err);
                }
            };

            if let Some(plan) = sod_plan {
                // M3: An idempotent replay returned a cached receipt without re-executing the
                // mutation; NEVER mutate latches, lifecycle steps, or audit state on replay!
                if receipt.idempotency_replayed {
                    if let Some(ref apr_id) = plan.consumed_approval_id {
                        let _ = self.authz.with_lock(|st| {
                            st.sod.approvals.rollback_consumption(apr_id);
                            Ok(())
                        });
                    }
                    return Ok(receipt);
                }
                if plan.staged_audit.is_some()
                    && self.router.is_some()
                    && !db_audit_written.load(Ordering::SeqCst)
                {
                    if let Some(ref apr_id) = plan.consumed_approval_id {
                        let _ = self.authz.with_lock(|st| {
                            st.sod.approvals.rollback_consumption(apr_id);
                            Ok(())
                        });
                    }
                    return Err(ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "SoD exception audit did not co-commit inside PostgreSQL mutation transaction",
                    ));
                }
                self.commit_post_dispatch_sod_state(ctx, plan, now_secs)?;
            }

            Ok(receipt)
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
    ) -> Result<PreparedAuthzCommand, ProblemDetails> {
        let (delegated_by_ai, trusted_ev) = self.authz.with_lock(|st| {
            let del = st.ai_delegated_sessions.contains(ctx.session_id.as_str());
            let ev = proof.and_then(|p| st.trusted_mfa.get(&p.proof_token).cloned());
            Ok((del, ev))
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
        if spec.is_some_and(|s| {
            s.ai_forbidden || s.requires_mfa || s.write_tier == WriteTier::Tier3Critical
        }) {
            // B4: ALWAYS pass `Some(&binding)` — zero unbound-proof bypass for unsigned bank egress!
            AiForbiddenCommitGuard::check(
                ExecutionPhase::Commit,
                ability_key,
                ctx.actor_kind,
                delegated_by_ai,
                proof,
                trusted_ev.as_ref(),
                &ctx.actor_id,
                &ctx.session_id,
                Some(&binding),
                now_secs,
            )?;
        }

        // B1: ALWAYS evaluate live PDP against `PersonaRoleRegistry` (`0 TTL`, fail-closed).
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
        let (trace, denial) =
            self.authz
                .evaluate_and_record_trace(ctx, ability_key, &abac, now_secs)?;
        if let Some(prob) = denial {
            return Err(prob);
        }
        Ok(PreparedAuthzCommand {
            ability_key: ability_key.to_owned(),
            prepared_rules_version: trace.authz_rules_version,
            abac,
        })
    }

    async fn fetch_sod_cp_live_epochs(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
    ) -> Result<BTreeMap<String, u64>, ProblemDetails> {
        let Some(cp_pool) = self.router.as_deref().and_then(|r| r.cp_pool()) else {
            return Ok(BTreeMap::new());
        };
        let mut principals = vec![ctx.actor_id.to_string()];
        if let Some(apr_id) = cmd.payload.get("approvalId").and_then(Value::as_str)
            && let Ok(extra) = self.authz.with_lock(|st| {
                let mut ids = Vec::new();
                for a in st.sod.approvals.list_for_org(&ctx.org_id) {
                    if a.approval_id == apr_id {
                        ids.push(a.first_approver_id);
                        if let Some(sec) = a.second_approver_id {
                            ids.push(sec);
                        }
                    }
                }
                Ok(ids)
            })
        {
            principals.extend(extra);
        }
        fetch_live_cp_staff_epochs(cp_pool, ctx.org_id.as_str(), &principals).await
    }

    fn evaluate_command_sod(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
        proof: Option<&HumanActorProof>,
        cp_live_epochs: &BTreeMap<String, u64>,
        now_secs: i64,
    ) -> Result<Option<SodPreDispatchPlan>, ProblemDetails> {
        let Some(ability_key) = map_command_to_ability(&cmd.command_key) else {
            return Ok(None);
        };
        let resource_id = cmd
            .payload
            .get("resourceId")
            .and_then(Value::as_str)
            .unwrap_or(&cmd.idempotency_key)
            .to_owned();
        let bank_account = cmd
            .payload
            .get("bankAccount")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let amount_minor = cmd
            .payload
            .get("amount")
            .and_then(|a| a.get("minor"))
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i64>().ok());
        let op_digest =
            compute_operation_digest(&ctx.org_id, ability_key, &resource_id, &cmd.payload)?;

        self.authz.with_lock(|st| {
            // B2: Principal is derived strictly from server-verified context, NEVER cmd.payload!
            let principal = st.resolve_verified_principal(ctx);
            let mode = st
                .governance_modes
                .get(ctx.org_id.as_str())
                .copied()
                .unwrap_or(SodGovernanceMode::ControlledMatrix);

            // B3: Evaluate SoD AND organization dual-control policy for ALL commands (including
            // step-A lifecycle commands such as `treasury.payment_request.create` and
            // `org.party.bank_account.upsert`); post-dispatch latches/steps still commit ONLY after
            // `inner.dispatch` succeeds without replay.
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
            sod_ctx.bank_account_key = bank_account.clone();
            sod_ctx.amount_minor = amount_minor;
            sod_ctx.three_way_match_limit_minor =
                st.three_way_match_limits.get(ctx.org_id.as_str()).copied();
            sod_ctx.reason = cmd
                .payload
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            // B3: Server policy determines dual control, NEVER client payload!
            let requires_dc =
                st.requires_dual_control(&ctx.org_id, mode, ability_key, amount_minor);
            sod_ctx.requires_dual_control = requires_dc;
            let supplied_approval_id = cmd
                .payload
                .get("approvalId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            sod_ctx.completed_approval_id = supplied_approval_id.clone();
            sod_ctx.operation_digest = Some(op_digest.clone());
            let mut live_epochs = st.staff_epochs.clone();
            live_epochs
                .entry(ctx.actor_id.to_string())
                .or_insert(ctx.staff_epoch);
            for (uid, ep) in cp_live_epochs {
                live_epochs.insert(uid.clone(), *ep);
            }
            sod_ctx.live_staff_epochs = live_epochs;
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
            let persona = PersonaId::parse(&ctx.active_role_id).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!("invalid active_role_id `{}`", ctx.active_role_id),
                )
            })?;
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

            let mut sink = StagedSodAuditSink {
                staged: Vec::new(),
                inject_failure: st.inject_sod_audit_failure,
            };
            let res = st
                .sod
                .evaluate_and_record(&sod_ctx, bg_input.as_ref(), &mut sink);
            if let Err(mut prob) = res {
                if prob.code == "aifina.auth.dual_control_required"
                    && supplied_approval_id.is_none()
                {
                    let first_epoch = st
                        .staff_epochs
                        .get(&principal)
                        .copied()
                        .unwrap_or(ctx.staff_epoch);
                    let apr = st.sod.approvals.create_pending(
                        ctx.org_id.clone(),
                        "command_resource",
                        resource_id,
                        ability_key,
                        op_digest,
                        principal,
                        first_epoch,
                        "usr_second_approver",
                        None,
                        now_secs,
                        None,
                    );
                    prob.detail = format!("{} (approvalId={})", prob.detail, apr.approval_id);
                }
                return Err(prob);
            }
            let consumed_approval_id = if requires_dc && bg_input.is_none() {
                supplied_approval_id
            } else {
                None
            };
            Ok(Some(SodPreDispatchPlan {
                ability_key,
                principal,
                resource_id,
                bank_account,
                staged_audit: sink.staged.pop(),
                consumed_approval_id,
            }))
        })
    }

    fn commit_post_dispatch_sod_state(
        &self,
        ctx: &TenantCtx,
        plan: SodPreDispatchPlan,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        self.authz.with_lock(|st| {
            if let Some(entry) = plan.staged_audit {
                st.sod_audit_log.push(entry);
            }
            // M3: Latch bank account change ONLY after mutation succeeds, and release latch on
            // first successful payment/approval by a distinct principal!
            if plan.ability_key == "org.party.bank_account.upsert"
                && let Some(ref acct) = plan.bank_account
            {
                st.sod
                    .latch_bank_account_change(&ctx.org_id, acct, &plan.principal, now_secs);
            }
            if matches!(
                plan.ability_key,
                "treasury.payment_request.approve"
                    | "bank.payment.sign_send"
                    | "bank.draft.push_signed"
            ) && let Some(ref acct) = plan.bank_account
                && matches!(
                    st.sod.bank_account_latch(&ctx.org_id, acct),
                    Some(BankAccountLatchState::UnverifiedFirstPayment {
                        creator_principal_id,
                        ..
                    }) if creator_principal_id != &plan.principal
                )
            {
                st.sod.confirm_first_successful_payment(
                    &ctx.org_id,
                    acct,
                    &plan.principal,
                    now_secs,
                )?;
            }
            if matches!(
                plan.ability_key,
                "treasury.payment_request.create"
                    | "payroll.run.calculate"
                    | "payroll.run.post"
                    | "ledger.entry.reverse"
                    | "doc.primary.post_incoming"
                    | "inventory.stocktake.record"
                    | "studio.package.edit_sandbox"
            ) {
                st.lifecycle_steps.insert(
                    (ctx.org_id.as_str().to_owned(), plan.resource_id),
                    (plan.principal, plan.ability_key.to_owned()),
                );
            }
            Ok(())
        })
    }
}
