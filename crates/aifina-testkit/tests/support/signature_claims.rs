//! Shared typed port driver compiled in both hosts so testkit needs no store dependency.
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::*;
use aifina_store_sqlite::engines::ukep::*;
use aifina_testkit::{document_scenario::Call, signature_claims_scenario::*};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

pub(super) struct Host<'a> {
    pub(super) ctx: TenantCtx,
    pub(super) bus: &'a dyn CommandBus,
    pub(super) query: &'a dyn SemanticQuery,
    pub(super) cas: &'a dyn FileCustodyPort,
    pub(super) root: &'a Path,
    pub(super) services: Arc<Services>,
}
pub(super) struct Claim {
    submit: Call,
    receipt: CommandReceiptId,
    enhance: Call,
}
struct Request {
    ctx: TenantCtx,
    cmd: CommandEnvelope,
    prepared: Prepared,
}
impl Request {
    async fn run(self, bus: &dyn CommandBus) -> Result<CommandReceipt, ProblemDetails> {
        self.prepared.run(bus.dispatch(&self.ctx, self.cmd)).await
    }
}
const STAGED: &str = "CADES_BES_STAGED_OFFLINE";
const COMPLETE: &str = "CADES_X_LONG_TYPE1";
const CONFLICT: &str = "aifina.edo.conflict";
const DENIED: &str = "aifina.authz.access_denied";
fn target() -> Value {
    json!({"envelopeId":ENV})
}

impl Host<'_> {
    fn runtime(&self, version: &str) -> Res<Runtime> {
        let settings = json!({"signers":[{"actorId":self.ctx.actor_id,"orgId":self.ctx.org_id,"principalInn":"7700000001","certThumbprint":"ab".repeat(32),"vaultId":VAULT,"requiresMandate":true}],
            "mandateDir":self.root,"libcadesPath":"","skziProduct":"CryptoPro CSP","skziVersion":version,"tsaUrl":"","cprrUrl":"https://registry.test/check","cprrPin":"12".repeat(32)});
        Ok(Runtime::new(
            serde_json::from_value(settings)?,
            SigningKey::from_bytes(&[17; 32]),
            self.services.clone(),
            self.services.clone(),
        )?)
    }

    fn factors(&self, key: &str) -> Factors {
        let now = jiff::Timestamp::now().as_second();
        let c = &self.ctx;
        (
            HumanActorProof {
                actor_user_id: c.actor_id.clone(),
                session_id: c.session_id.clone(),
                proof_token: "verified".into(),
                issued_at_epoch_seconds: now,
                max_age_seconds: 300,
            },
            TrustedMfaEvidence {
                actor_user_id: c.actor_id.clone(),
                session_id: c.session_id.clone(),
                factor_kind: "webauthn_passkey".into(),
                verified: true,
                issued_at_epoch_seconds: now,
                payment_scope: None,
                bound_operation: command_ability(key).map(str::to_owned),
                bound_amount_minor: None,
                bound_account: None,
            },
        )
    }
    async fn prepare(&self, call: Call) -> Result<Request, ProblemDetails> {
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        let runtime = self
            .runtime("5.0")
            .map_err(|_| unavailable())?
            .with_provider(self.services.clone());
        let prepared = runtime
            .preflight(
                &ctx,
                call.key,
                &call.body,
                (self.query, self.cas),
                Some(&self.factors(call.key)),
                true,
            )
            .await?;
        Ok(Request {
            ctx,
            cmd: CommandEnvelope {
                command_key: call.key.into(),
                idempotency_key: call.idempotency,
                payload: call.body,
            },
            prepared,
        })
    }

    pub(super) async fn dispatch(&self, call: Call) -> Result<CommandReceipt, ProblemDetails> {
        self.prepare(call).await?.run(self.bus).await
    }

    pub(super) async fn signatures(&self, c: &TenantCtx) -> Result<Value, ProblemDetails> {
        self.query
            .execute(
                c,
                QueryRequest {
                    view_key: SIGNATURES.into(),
                    filters: json!({}),
                    limit: 100,
                    cursor: None,
                },
            )
            .await
            .map(|p| p.data)
    }

    pub(super) async fn challenge(&self) -> Res<Call> {
        let receipt = self
            .dispatch(Call::new(PREPARE, "prepare", target()))
            .await?;
        assert_eq!(receipt.data["aggregateId"], ENV);
        assert_eq!(receipt.data["payloadB64"], "z+7k7+jx/A0K");
        assert_eq!(receipt.data["challenge"]["ttlSeconds"], 60);
        let mut b = target();
        b["challenge"] = receipt.data["challenge"].clone();
        b["signature"] = json!({"cmsBytes":b"bes","certThumbprintStribog":"ab".repeat(32),"signedAtEpochSeconds":jiff::Timestamp::now().as_second()});
        b["offline"] = json!(true);
        let call = Call::new(SUBMIT, "claim", b);
        let cmd = CommandEnvelope {
            command_key: SUBMIT.into(),
            payload: call.body.clone(),
            idempotency_key: call.idempotency.clone(),
        };
        problem(self.bus.dispatch(&self.ctx, cmd).await, 403, DENIED)?;
        let runtime = self.runtime("4.0")?;
        let check = async |f: &Factors| {
            runtime
                .preflight(
                    &self.ctx,
                    SUBMIT,
                    &call.body,
                    (self.query, self.cas),
                    Some(f),
                    true,
                )
                .await
        };
        problem(
            check(&self.factors(SUBMIT)).await,
            422,
            "aifina.crypto.expired_skzi",
        )?;
        let mut unbound = self.factors(SUBMIT);
        unbound.1.bound_operation = None;
        problem(check(&unbound).await, 403, DENIED)?;
        for field in ["actor", "session", "purpose", "stale"] {
            let mut f = self.factors(SUBMIT);
            match field {
                "actor" => f.1.actor_user_id = aifina_core::ActorId::generate(),
                "session" => f.1.session_id = aifina_core::SessionId::generate(),
                "purpose" => f.1.bound_operation = Some("edo.mchd.manage".into()),
                _ => {
                    f.0.issued_at_epoch_seconds -= 301;
                    f.1.issued_at_epoch_seconds = f.0.issued_at_epoch_seconds;
                }
            }
            problem(check(&f).await, 403, "aifina.auth.ai_execution_forbidden")?;
        }
        let mut bad = call.clone();
        bad.body["challenge"]["jwsCompact"] = json!("changed");
        problem(
            self.prepare(bad).await,
            400,
            "aifina.validation.invalid_payload",
        )?;
        let mut wide = call.clone();
        wide.body["signature"]["cmsBytes"] = json!(b"wide");
        wide.body["offline"] = json!(false);
        self.services.select("wide");
        let p = self.prepare(wide).await?;
        assert_eq!(json!(p.prepared.receipt())["status"], COMPLETE);
        self.services.select("active");
        let p = self.prepare(call.clone()).await?;
        let mut wrong = p.cmd;
        wrong.payload["offline"] = json!(false);
        problem(
            p.prepared.run(self.bus.dispatch(&p.ctx, wrong)).await,
            403,
            DENIED,
        )?;
        Ok(call)
    }

    async fn compete(&self, call: Call, race: bool) -> Res<(Call, CommandReceiptId)> {
        let expected = if call.key == SUBMIT { STAGED } else { COMPLETE };
        let first = self.prepare(call.clone()).await?;
        let (winner, r) = if race {
            let mut other = call.clone();
            other.idempotency.push_str("-other");
            let second = self.prepare(other.clone()).await?;
            let barrier = tokio::sync::Barrier::new(2);
            let run = async |req: Request| {
                barrier.wait().await;
                req.run(self.bus).await
            };
            let (a, b) = tokio::join!(run(first), run(second));
            match (a, b) {
                (Ok(r), loser) => {
                    problem(loser, 409, CONFLICT)?;
                    (call, r)
                }
                (loser, Ok(r)) => {
                    problem(loser, 409, CONFLICT)?;
                    (other, r)
                }
                (Err(e), Err(other)) => return Err(format!("both failed {e:?} {other:?}").into()),
            }
        } else {
            (call, first.run(self.bus).await?)
        };
        status(&r, expected, false)?;
        Ok((winner, r.cmd_receipt_id))
    }

    pub(super) async fn claim(&self, call: Call, race: bool) -> Res<Claim> {
        assert_eq!(self.signatures(&self.ctx).await?, json!([]));
        let (submit, receipt) = self.compete(call, race).await?;
        let rows = self.signatures(&self.ctx).await?;
        let id = rows[0]["id"].as_str().ok_or("missing signature")?;
        aifina_core::DocumentId::parse(id)?;
        assert_eq!(
            rows,
            json!([{"id":id,"envelope_id":ENV,"signer_vault_id":VAULT,"cades_level":"CADES_BES","queue_state":"PENDING"}])
        );
        let enhance = Call::new(
            ENHANCE,
            "enhance",
            json!({"envelopeId":ENV,"signatureId":id}),
        );
        if race {
            problem(
                self.query
                    .execute(
                        &self.ctx,
                        QueryRequest {
                            view_key: "edo.signature.enhancement_source".into(),
                            filters: enhance.body.clone(),
                            cursor: None,
                            limit: 1,
                        },
                    )
                    .await,
                403,
                DENIED,
            )?;
            for (mode, code, http) in [
                ("tsa", "aifina.infra.upstream_unavailable", 503),
                ("ocsp", "aifina.crypto.cades_enhancement_incomplete", 422),
                (
                    "missing25",
                    "aifina.crypto.cades_enhancement_incomplete",
                    422,
                ),
                ("unavailable", "aifina.infra.upstream_unavailable", 503),
            ] {
                self.services.select(mode);
                problem(self.dispatch(enhance.clone()).await, http, code)?;
            }
            self.services.select("active");
            problem(
                self.dispatch(enhance.clone()).await,
                500,
                "aifina.tax.storage_error",
            )?;
        }
        Ok(Claim {
            submit,
            receipt,
            enhance,
        })
    }

    pub(super) async fn recover(&self, c: Claim, race: bool) -> Res<Claim> {
        self.replay(&c.submit, &c.receipt, STAGED).await?;
        let (enhance, receipt) = self.compete(c.enhance, race).await?;
        Ok(Claim {
            submit: c.submit,
            receipt,
            enhance,
        })
    }
    async fn replay(&self, call: &Call, id: &CommandReceiptId, expected: &str) -> Res {
        let r = self.dispatch(call.clone()).await?;
        status(&r, expected, true)?;
        assert_eq!(&r.cmd_receipt_id, id);
        let duplicate = Call::new(call.key, "new-key", call.body.clone());
        problem(self.dispatch(duplicate).await, 409, CONFLICT)
    }

    pub(super) async fn finish(&self, c: &Claim) -> Res {
        self.replay(&c.enhance, &c.receipt, COMPLETE).await?;
        assert_eq!(
            self.signatures(&self.ctx).await?,
            json!([{"id":c.enhance.body["signatureId"],"envelope_id":ENV,"signer_vault_id":VAULT,"cades_level":COMPLETE,"queue_state":"DONE","t_sig_ms":"1775037600000"}])
        );
        Ok(())
    }

    pub(super) async fn validation(
        &self,
        inspect: impl AsyncFn() -> Res<(String, i64, i64)>,
    ) -> Res {
        let path = self
            .root
            .join(self.ctx.org_id.as_str())
            .join(ENV)
            .join(format!("{DIGEST}.json"));
        mandates(
            &self.services,
            &path,
            async |call| {
                let req = self.prepare(call).await?;
                let pending = req.prepared.pending();
                let receipt = req.run(self.bus).await?;
                assert_eq!(pending, receipt.data["status"] == "IN_PENDING_CPRR_RETRY");
                Ok(receipt)
            },
            inspect,
        )
        .await
    }

    pub(super) async fn changed(
        &self,
        call: &Call,
        refs: &str,
        write: impl AsyncFn(String) -> Res,
    ) -> Res {
        let update = |s: &str| {
            format!(
                "UPDATE doc_edo_artifact SET custody_refs_jcs='{}' WHERE org_id='{}' AND id='{ENV}'",
                s.replace('\'', "''"),
                self.ctx.org_id
            )
        };
        let mut bytes = ORIGINAL.to_vec();
        bytes[0] = 0xce;
        let alternate = self
            .cas
            .put_immutable_blob(
                &self.ctx.org_id,
                &bytes,
                "application/octet-stream",
                "changed",
            )
            .await?;
        let mut changed: Value = serde_json::from_str(refs)?;
        changed[0] = json!(alternate.blob_ref);
        let prepared = self.prepare(call.clone()).await?;
        write(update(&aifina_core::canonicalize_jcs_string(&changed)?)).await?;
        problem(prepared.run(self.bus).await, 409, CONFLICT)?;
        problem(
            self.prepare(call.clone()).await,
            503,
            "aifina.infra.upstream_unavailable",
        )?;
        write(update(refs)).await?;
        let path = self
            .root
            .join(self.ctx.org_id.as_str())
            .join(ENV)
            .join(format!("{DIGEST}.json"));
        let original = std::fs::read(&path)?;
        let mut different: Value = serde_json::from_slice(&original)?;
        different["documentAmount"]["minor"] = json!("1");
        std::fs::write(&path, aifina_core::canonicalize_jcs_bytes(&different)?)?;
        problem(self.dispatch(call.clone()).await, 409, CONFLICT)?;
        std::fs::write(path, original)?;
        Ok(())
    }

    pub(super) async fn interrupted(&self, call: &Call) -> Res {
        problem(
            self.dispatch(call.clone()).await,
            500,
            "aifina.tax.storage_error",
        )?;
        assert_eq!(self.signatures(&self.ctx).await?, json!([]));
        Ok(())
    }
}

impl Host<'_> {
    pub(super) async fn isolated(&self, other: &TenantCtx) -> Res {
        let valid = self.prepare(Call::new(PREPARE, "cross", target())).await?;
        assert_eq!(
            self.signatures(&self.ctx).await?.as_array().map(Vec::len),
            Some(1)
        );
        assert_eq!(self.signatures(other).await?, json!([]));
        problem(
            valid
                .prepared
                .run(self.bus.dispatch(other, valid.cmd))
                .await,
            403,
            DENIED,
        )?;
        assert_eq!(self.signatures(other).await?, json!([]));
        Ok(())
    }
}
