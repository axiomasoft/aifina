//! Safe document actions. Only the server chooses the command and posting payload.
use super::*;
use aifina_ports::HumanActorProof;
impl Call<'_> {
    async fn write(&self, key: &str, payload: Value) -> Result<Value> {
        let ctx = self.ctx;
        let idempotency_key =
            jcs_sha256_hex(&(key, &ctx.org_id, &ctx.actor_id, &payload)).map_err(invalid)?;
        let receipt = self
            .host
            .command_bus
            .dispatch(
                ctx,
                CommandEnvelope {
                    command_key: key.into(),
                    payload,
                    idempotency_key,
                },
            )
            .await?;
        Ok(json!({"content":[],"structuredContent":{"receiptId":receipt.cmd_receipt_id}}))
    }
    pub(super) async fn stage(&self, draft: &Value) -> Result<Value> {
        self.permit("doc.primary.draft")?;
        self.host.authz.app.taint(self.ctx, true)?;
        let key = if draft.get("addedLines").is_some() {
            "doc.draft.patch_lines"
        } else {
            "doc.draft.create"
        };
        self.write(key, draft.clone()).await
    }
    async fn resolved(&self, id: &str) -> Result<Value> {
        self.permit("doc.primary.read")?;
        self.permit("doc.primary.post")?;
        let draft = self.query("doc.header", json!({"docId":id})).await?;
        if draft["docId"] != id || draft["status"] != "DRAFT" || !draft["draftRevision"].is_i64() {
            return Err(denied());
        }
        Ok(draft)
    }
    fn principal(&self) -> Result<String> {
        self.host.authz.with_lock(|s| {
            if s.ai_delegated_sessions
                .contains(self.ctx.session_id.as_str())
            {
                return Err(denied());
            }
            Ok(s.resolve_verified_principal(self.ctx))
        })
    }
    pub(super) async fn propose(&self, id: &str) -> Result<Value> {
        let draft = self.resolved(id).await?;
        let principal = self.principal()?;
        let challenge = Binding {
            ctx: self.ctx,
            principal: &principal,
        }
        .challenge(&draft)?;
        let tainted = self.host.authz.app.taint(self.ctx, false)?;
        Ok(
            json!({"content":[],"_meta":{"hitl":{"challenge":challenge,"tainted":tainted,"source":"ServerResolved","draft":draft,"afterStatus":"POSTED"}}}),
        )
    }
    pub(super) async fn approval(&self, args: &Value, issue: bool) -> Result<Value> {
        let ctx = self.ctx;
        if ctx.actor_kind != ActorKind::Human
            || (!issue && args.as_object().is_none_or(|o| o.len() != 2))
        {
            return Err(denied());
        }
        let principal = self.principal()?;
        let binding = Binding {
            ctx,
            principal: &principal,
        };
        let draft = &args["draft"];
        let app = &self.host.authz.app;
        let codec = app.codec()?;
        let bearer = field(
            args,
            if issue {
                "proofToken"
            } else {
                "approval_token"
            },
        )
        .map_err(|_| denied())?;
        let nonce = if issue {
            None
        } else {
            Some(binding.verify(codec, draft, bearer, self.now)?)
        };
        let id = field(draft, "docId").map_err(|_| denied())?;
        // Always recompute the HITL diff, including after host restart or a change of thread.
        let live = self.resolved(id).await?;
        if &live != draft {
            return Err(denied());
        }
        if let Some(nonce) = nonce {
            let claim = aifina_bridges::sibling::Claim {
                jti: &nonce,
                correlation_id: &ctx.correlation_id,
                sibling_policy_epoch: ctx.policy_epoch,
            };
            let now = self.now.checked_mul(1000).ok_or_else(denied)?;
            if let Some(cp) = self
                .state
                .and_then(|s| s.placement_router.as_ref()?.cp_pool())
            {
                aifina_store_pg::adapters::sibling::claim(cp, &claim, now).await
            } else {
                let local = self
                    .state
                    .and_then(|s| s.sibling.sqlite.as_ref())
                    .or_else(|| app.sqlite.get())
                    .ok_or_else(denied)?;
                aifina_store_sqlite::adapters::sibling::claim(local, &claim, now).await
            }
            .map_err(|_| denied())?;
            return self
                .write(
                    "doc.register.post",
                    json!({"docId":id,"expectedDraftRevision":live["draftRevision"]}),
                )
                .await;
        }
        let (proof, ev) = if let Some(state) = self.state
            && bearer.contains('.')
        {
            let challenge = binding.challenge(&live)?;
            let proof = crate::router::bff_auth::verify_and_consume_stepup_jws(
                state, ctx, &challenge, &live, bearer, self.now,
            )
            .await
            .map_err(|_| denied())?;
            let mut ev = self
                .host
                .authz
                .with_lock(|s| s.trusted_mfa.remove(&proof.proof_token).ok_or_else(denied))?;
            ev.bound_operation = Some(challenge);
            (proof, ev)
        } else {
            let ev = self
                .host
                .authz
                .with_lock(|s| s.trusted_mfa.get(bearer).cloned().ok_or_else(denied))?;
            (
                HumanActorProof {
                    actor_user_id: ctx.actor_id.clone(),
                    session_id: ctx.session_id.clone(),
                    proof_token: bearer.into(),
                    issued_at_epoch_seconds: ev.issued_at_epoch_seconds,
                    max_age_seconds: 60,
                },
                ev,
            )
        };
        let token = binding.issue(codec, &live, &proof, &ev, self.now)?;
        Ok(json!({"content":[],"_meta":{"approval_token":token}}))
    }
}
