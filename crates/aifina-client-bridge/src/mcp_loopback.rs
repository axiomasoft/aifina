//! MCP transport on the unlocked native core. The FRB caller supplies only the RPC envelope.
use super::{LocalCoreEngine, problem_from_core};
use crate::{adapters::NativeSemanticQuery, api::ProblemDetailsDto};
use aifina_api::{
    authz_queries::AuthzSemanticQuery, authz_runtime::AuthzRuntime, mcp::McpServices,
};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, ProblemDetails, SessionId, TenantCtx};
use std::sync::Arc;

/// One PDP and scrubber per unlocked host, shared by its in-process requests.
pub(super) struct EmbeddedLoopbackMcpHost {
    authz: AuthzRuntime,
    query: AuthzSemanticQuery,
    assistant: Option<aifina_api::copilots::assistant_provider::AssistantHost>,
    agent: Option<ActorId>,
    session: SessionId,
}

impl EmbeddedLoopbackMcpHost {
    fn new(engine: &LocalCoreEngine, ctx: &TenantCtx) -> Result<Self, ProblemDetails> {
        let authz = AuthzRuntime::default();
        authz.bind_app_store(engine.host.clone())?;
        use aifina_store_sqlite::adapters::hitl::invalid;
        let agent = std::env::var("AIFINA_HITL_AGENT_ACTOR_ID")
            .ok()
            .map(|s| ActorId::parse(&s).map_err(invalid))
            .transpose()?;
        let session = SessionId::generate();
        let owners = std::iter::once((&ctx.actor_id, &ctx.session_id));
        for (actor, session) in owners.chain(agent.as_ref().map(|id| (id, &session))) {
            let role = UserRoleAssignment {
                id: session.to_string(),
                org_id: ctx.org_id.clone(),
                user_id: actor.to_string(),
                role_id: PersonaId::ChiefAccountant.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: ctx.actor_id.to_string(),
                grant_reason: "Unlocked standalone accounting workbench".into(),
            };
            authz.grant_role(role, SodGovernanceMode::SoloFasttrack)?;
        }
        let query = AuthzSemanticQuery::new(
            Arc::new(NativeSemanticQuery(engine.host.clone())),
            authz.clone(),
            None,
            Arc::new(|| jiff::Timestamp::now().as_second()),
        );
        Ok(Self {
            authz,
            query,
            assistant: aifina_api::copilots::assistant_provider::AssistantHost::configured()?,
            agent,
            session,
        })
    }
}
impl LocalCoreEngine {
    pub(crate) async fn mcp_loopback(&self, raw: &str) -> Result<String, ProblemDetailsDto> {
        let mut ctx = self.local_tenant_context(CommandReceiptId::generate())?;
        if ctx.active_role_id != "standalone_owner" {
            return Err(problem_from_core(
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "standalone owner role required",
                )
                .with_status(403),
            ));
        }
        // The unlocked standalone principal owns the local chief-accountant
        // workbench. MCP uses that persona's PDP ceiling and all AI locks.
        ctx.actor_kind = ActorKind::Ai;
        ctx.active_role_id = PersonaId::ChiefAccountant.as_str().into();
        let host = self
            .mcp_host
            .get_or_init(|| EmbeddedLoopbackMcpHost::new(self, &ctx))
            .as_ref()
            .map_err(|e| problem_from_core(e.clone()))?;
        host.invoke(self, ctx, raw).await.map_err(problem_from_core)
    }
}
impl EmbeddedLoopbackMcpHost {
    fn services<'a>(&'a self, engine: &'a LocalCoreEngine) -> McpServices<'a> {
        McpServices {
            authz: &self.authz,
            assistant: self.assistant.as_ref(),
            session_keys: engine.session_keys.clone(),
            semantic_query: &self.query,
            command_bus: engine.command_bus.as_ref(),
            custody: engine.cas.as_ref(),
        }
    }
    async fn invoke(
        &self,
        engine: &LocalCoreEngine,
        mut ctx: TenantCtx,
        raw: &str,
    ) -> Result<String, ProblemDetails> {
        use aifina_store_sqlite::adapters::hitl::{TOOL, denied, invalid};
        let mut rpc: serde_json::Value = serde_json::from_str(raw).map_err(invalid)?;
        let mut encoded = None;
        let mut token = None;
        let app_proof = rpc["method"] == "app/approve";
        if rpc["method"] == "tools/call"
            && matches!(
                rpc["params"]["name"].as_str(),
                Some(
                    "app__commit_approved"
                        | "app.commit_approved"
                        | "ui__highlight_control"
                        | "ui.highlight_control"
                )
            )
        {
            ctx.actor_kind = ActorKind::Human;
        }
        if app_proof || rpc["method"] == "tools/call" && rpc["params"]["name"] == TOOL {
            aifina_core::scan_json_strict(raw.as_bytes()).map_err(invalid)?;
            if app_proof || rpc["params"]["_meta"]["confirmation"]["action"].is_string() {
                ctx.actor_kind = ActorKind::Human;
                if let Some(envelope) = rpc.as_object_mut().and_then(|v| v.remove("nativeApproval"))
                {
                    let env: crate::api::CommandEnvelopeDto =
                        serde_json::from_value(envelope).map_err(invalid)?;
                    let body: serde_json::Value =
                        serde_json::from_str(&env.payload_jcs).map_err(invalid)?;
                    let challenge = body["challenge"].as_str().ok_or_else(denied)?;
                    let (proof, ev) = super::tks_approval::verify_factor(
                        &ctx,
                        &env,
                        &body,
                        challenge,
                        "AIFINA_HITL_HUMAN_KEYS",
                    )?;
                    if app_proof {
                        rpc["params"]["proofToken"] = serde_json::json!(proof.proof_token);
                    } else {
                        rpc["params"]["_meta"]["confirmation"]["proofToken"] =
                            serde_json::json!(proof.proof_token);
                    }
                    self.authz.register_verified_mfa(&proof.proof_token, ev);
                    token = Some(proof.proof_token);
                    encoded = Some(aifina_core::canonicalize_jcs_string(&rpc).map_err(invalid)?);
                } else if app_proof
                    || rpc["params"]["_meta"]["confirmation"]["proofToken"].is_string()
                {
                    return Err(denied());
                }
            } else {
                ctx.actor_id = self.agent.clone().ok_or_else(denied)?;
                ctx.session_id = self.session.clone();
            }
        }
        let now = jiff::Timestamp::now().as_second();
        if self.assistant.is_some() {
            aifina_api::copilots::assistant_provider::recover(&self.services(engine), &ctx).await?;
        }
        let reply = self
            .services(engine)
            .loopback(&ctx, encoded.as_deref().unwrap_or(raw), now)
            .await;
        if let Some(k) = token {
            self.authz.with_lock(|s| Ok(s.trusted_mfa.remove(&k)))?;
        }
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::super::journal_host::initialize;
    use crate::api::query_metadata;
    use aifina_core::{OrgId, canonicalize_jcs_string};
    use aifina_ports::{CustodyBlobRef, FileCustodyPort};
    use serde_json::{Value, json};
    #[tokio::test]
    async fn assistant_metering_native_report_receipt_and_custody()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, _db, _seal, org, init) = initialize().await?;
        let grant = super::super::journal_host::license_envelope(
            &org,
            "assistant-entitlement",
            super::super::licensing::entitlement("addon:ai_metered")?,
        )?;
        crate::api::dispatch_command(&init.core, grant)
            .await
            .map_err(|e| e.to_string())?;
        let engine = &init.core.engine;
        let tx = engine.host.begin_immediate_write().await?;
        tx.conn()?.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str()])?;
        tx.commit()?;
        let ctx = engine.local_tenant_context(aifina_core::CommandReceiptId::generate())?;
        let mut host = super::EmbeddedLoopbackMcpHost::new(engine, &ctx)?;
        host.authz
            .seed_known_pii_names(&org, vec!["person@example.com".into()]);
        let config = json!({"mode":"cloud","gateway_config":"test","endpoint":"https://provider.invalid","pin":"0".repeat(64),"limits":[1,1,2000,1001,21],"rates":[1,1,1,1,1]});
        host.assistant = Some(
            aifina_api::copilots::assistant_provider::AssistantHost::from_config(
                config.to_string().as_bytes(),
                |_| {
                    Ok(Box::new(
                        aifina_testkit::payroll_egress::ReceiptJournal::default(),
                    ))
                },
            )?,
        );
        engine
            .mcp_host
            .set(Ok(host))
            .map_err(|_| "host already installed")?;
        let rpc = async |id: u32,
                         method: &str,
                         params: Value|
               -> Result<Value, Box<dyn std::error::Error>> {
            let raw = canonicalize_jcs_string(
                &json!({"jsonrpc":"2.0","method":method,"id":id,"params":params}),
            )?;
            Ok(serde_json::from_str(
                &query_metadata(&init.core, "/mcp/v1".into(), raw).await?,
            )?)
        };
        let request =
            json!({"name":"aifina_skd_close_export_osv_xlsx","arguments":{"period":"2026-03"}});
        let reply = rpc(7, "tools/call", request.clone()).await?;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(rpc(7, "tools/call", request).await?, reply);
        let uri = reply["result"]["content"][0]["uri"]
            .as_str()
            .ok_or("missing URI")?;
        assert!(uri.starts_with("mcp://aifina/exports/"));
        let resource = rpc(8, "resources/read", json!({"uri":uri})).await?;
        let claim: Value = serde_json::from_str(
            resource["result"]["contents"][0]["text"]
                .as_str()
                .ok_or("missing claim")?,
        )?;
        let blob: CustodyBlobRef = serde_json::from_value(claim["uri"].clone())?;
        let bytes = engine.cas.get_blob_stream(&org, &blob, None, None).await?;
        assert!(bytes.starts_with(b"PK"));
        assert_eq!(claim["sizeBytes"], bytes.len());
        let foreign = engine
            .cas
            .put_immutable_blob(
                &OrgId::generate(),
                b"foreign",
                "application/xml",
                "foreign-fixture",
            )
            .await?;
        let denied=rpc(9,"tools/call",json!({"name":"aifina_tax_validate_return_xsd_ks","arguments":{"blob_ref":foreign.blob_ref}})).await?;
        assert_eq!(denied["status"], 403, "{denied}");
        assert_eq!(denied["detail"], "ERR_VAULT_CROSS_TENANT_FORBIDDEN");
        let tx = engine.host.begin_immediate_write().await?;
        let (count,result,receipt):(i64,String,String)=tx.conn()?.query_row("SELECT count(*),e.result,c.result_jcs FROM agt_events e JOIN local_cmd_receipt c ON c.org_id=e.org_id AND c.idempotency_key=e.metadata->>'request' WHERE e.org_id=?1",[org.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        assert_eq!(count, 1);
        assert_eq!(result, canonicalize_jcs_string(&reply["result"])?);
        assert_eq!(
            serde_json::from_str::<Value>(&receipt)?["toolResult"],
            reply["result"]
        );
        let installed:bool=tx.conn()?.query_row("SELECT EXISTS(SELECT 1 FROM cllm_metering_records m JOIN agt_run r ON (r.org_id,r.id)=(m.org_id,m.run_id) JOIN agt_taint_envelope v ON (v.org_id,v.session_id)=(r.org_id,r.session_id) WHERE m.org_id=?1 AND m.state='settled' AND r.reserved_microcredits=0 AND length(v.pii_surrogate_vault_cipher)>40)",[org.as_str()],|r|r.get(0))?;
        assert!(installed);
        tx.commit()?;
        let changed = rpc(
            7,
            "tools/call",
            json!({"name":"aifina_skd_close_export_osv_xlsx","arguments":{"period":"2026-04"}}),
        )
        .await?;
        assert_eq!(changed["status"], 409);
        let req = json!({"name":"aifina_skd_close_export_osv_xlsx","arguments":{"period":"2026-03"},"_meta":{"assistant":"cloud"}});
        // A failure in the send transaction leaves a real, committed reservation to cancel.
        let tx = engine.host.begin_immediate_write().await?;
        tx.conn()?.execute_batch("CREATE TRIGGER interrupt_assistant_delivery BEFORE UPDATE OF state ON cllm_metering_records WHEN NEW.state='sending' BEGIN SELECT RAISE(ABORT,'interrupted'); END")?;
        tx.commit()?;
        let interrupted = rpc(21, "tools/call", req.clone()).await?;
        assert!(interrupted["status"].is_number(), "{interrupted}");
        let mut cancel = req.clone();
        cancel["_meta"]["cancel"] = json!(true);
        let released = rpc(21, "tools/call", cancel.clone()).await?;
        assert_eq!(released["result"]["state"], "released", "{released}");
        assert_eq!(rpc(21, "tools/call", cancel).await?, released);
        let tx = engine.host.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch("DROP TRIGGER interrupt_assistant_delivery")?;
        tx.commit()?;
        let uncertain = rpc(22, "tools/call", req.clone()).await?;
        assert_eq!(uncertain["status"], 503, "{uncertain}");
        let tx = engine.host.begin_immediate_write().await?;
        assert_eq!(tx.conn()?.execute("UPDATE cllm_metering_records SET expires_at_ms=0 WHERE org_id=?1 AND state='sending' AND reserved_microcredits=8",[org.as_str()])?,1);
        tx.commit()?;
        let settled = rpc(22, "tools/call", req.clone()).await?;
        assert_eq!(settled["result"]["isError"], false, "{settled}");
        assert!(!settled.to_string().contains("person@example.com"));
        assert_eq!(rpc(22, "tools/call", req).await?, settled);
        let tx = engine.host.begin_immediate_write().await?;
        let charged:bool=tx.conn()?.query_row("SELECT EXISTS(SELECT 1 FROM cllm_metering_records m JOIN agt_run r ON (r.org_id,r.id)=(m.org_id,m.run_id) JOIN lic_ai_credit_budget b ON b.org_id=r.org_id WHERE m.org_id=?1 AND m.provider_id='receipt-1' AND m.state='settled' AND r.reserved_microcredits=0 AND r.captured_microcredits=7 AND b.reserved_minor=0 AND b.spent_minor=7)",[org.as_str()],|r|r.get(0))?;
        assert!(charged);
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "confirmation_smoke.rs"]
mod confirmation_smoke;
