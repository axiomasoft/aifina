use super::*;

impl AuthzCommandBus {
    pub(super) async fn fetch_sod_cp_live_epochs(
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

    pub(super) fn evaluate_command_sod(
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
                    )?;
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

    pub(super) fn commit_post_dispatch_sod_state(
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
