//! Prepare signed documents through MCP and verify durable posting after restart.
use super::{Test, decision, journal_host, seated_bus::SeatedBus, write};
use aifina_api::{
    ApiConfig, ApiState,
    mcp::{McpJsonRpcRequest, dispatch_stateless_mcp},
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, PrefixedUlid, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, licensing::seat_lease::SeatLeaseGrant,
};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery,
    licensing::seat_lease_repo::with_seat_grant, with_pg_custody_context,
};
use aifina_store_sqlite::adapters::hitl::{Source, TOOL};
use aifina_testkit::journal_fixture::cash_and_receivable_accounts;
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

async fn dispatch_seated(
    bus: &PgCommandBus,
    fallback: &SeatLeaseGrant,
    owner: &ActorId,
    ctx: &TenantCtx,
    cmd: CommandEnvelope,
) -> Result<CommandReceipt, aifina_core::ProblemDetails> {
    if &ctx.actor_id == owner {
        return with_seat_grant(Some(fallback.clone()), bus.dispatch(ctx, cmd)).await;
    }
    let acq = CommandEnvelope {
        command_key: "lic.seat.acquire".into(),
        idempotency_key: CommandReceiptId::generate().to_string(),
        payload: json!({"productCode": aifina_licensing::PRODUCT_CODE,
            "executionContextId": ctx.session_id, "clientKind": "kiosk_pos"}),
    };
    let Ok(r) = bus.dispatch(ctx, acq).await else {
        return with_seat_grant(Some(fallback.clone()), bus.dispatch(ctx, cmd)).await;
    };
    let Ok(grant) = serde_json::from_value::<SeatLeaseGrant>(r.data) else {
        return with_seat_grant(Some(fallback.clone()), bus.dispatch(ctx, cmd)).await;
    };
    let res = with_seat_grant(Some(grant.clone()), bus.dispatch(ctx, cmd)).await;
    let rel = CommandEnvelope {
        command_key: "lic.seat.release".into(),
        idempotency_key: CommandReceiptId::generate().to_string(),
        payload: json!({}),
    };
    let _ = with_seat_grant(Some(grant), bus.dispatch(ctx, rel)).await;
    res
}

struct Observed(SeatedBus, ActorId, Mutex<Vec<(CommandReceiptId, bool)>>);
impl CommandBus for Observed {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            let reply = dispatch_seated(&self.0.bus, &self.0.grant, &self.1, ctx, cmd).await?;
            self.2
                .lock()
                .await
                .push((reply.cmd_receipt_id.clone(), reply.idempotency_replayed));
            Ok(reply)
        })
    }
}

const SOURCE: &str =
    include_str!("../../../aifina-client-bridge/tests/fixtures/confirmation_source.json");
const DRAFT: &str =
    include_str!("../../../aifina-client-bridge/tests/fixtures/confirmation_draft.json");
const DOC: &str = "doc_01J00000000000000000000023";
const APPROVAL_DOC: &str = "doc_01J00000000000000000000024";
const CHILD: &str = "AIFINA_SIGNED_POSTING_CHILD";
pub(super) fn spawn_signed_host() -> Test<bool> {
    if std::env::var_os(CHILD).is_some() {
        return Ok(false);
    }
    let key = SigningKey::from_bytes(&[71; 32]);
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "approval_history_and_signed_posting",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("AIFINA_HITL_STATE_KEY_HEX", hex::encode([19; 32]))
        .env(
            "AIFINA_HITL_SOURCE_VERIFY_KEY_HEX",
            hex::encode(key.verifying_key().as_bytes()),
        )
        .status()?;
    assert!(status.success());
    Ok(true)
}

async fn call(
    state: &ApiState,
    c: &TenantCtx,
    args: &Value,
    confirmation: Value,
    expect: (u16, &str),
) -> Test<Value> {
    let id = CommandReceiptId::generate();
    let request = McpJsonRpcRequest {
        jsonrpc: "2.0".into(),
        method: "tools/call".into(),
        id: Some(json!(id)),
        params: json!({"name":TOOL,"arguments":args,"_meta":{"confirmation":confirmation}}),
    };
    let ctx = TenantCtx {
        correlation_id: CommandReceiptId::generate(),
        ..c.clone()
    };
    let response = with_pg_custody_context(
        ctx.clone(),
        false,
        dispatch_stateless_mcp(state, &ctx, request, jiff::Timestamp::now().as_second()),
    )
    .await;
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await?.to_bytes();
    let mut wire: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        parts.status.as_u16(),
        expect.0,
        "{} {}",
        wire["code"],
        wire["detail"]
    );
    if expect.0 != 200 {
        assert_eq!(
            parts.headers["content-type"],
            "application/problem+json; charset=utf-8"
        );
        assert_eq!(wire["status"], expect.0);
        assert_eq!(wire["code"], expect.1);
        assert!(wire["type"].is_string());
    } else {
        assert_eq!(wire["id"], id.as_str());
        assert_eq!(wire["result"]["resultType"], expect.1);
    }
    Ok(wire["result"].take())
}

async fn signed(state: &ApiState, agent: &TenantCtx, source: &Source) -> Test {
    let key = SigningKey::from_bytes(&[71; 32]);
    let sig = hex::encode(key.sign(&canonicalize_jcs_bytes(source)?).to_bytes());
    let bytes = canonicalize_jcs_bytes(&json!({"source":source,"signature":sig}))?;
    let blob = with_pg_custody_context(
        agent.clone(),
        false,
        state
            .custody
            .put_immutable_blob(&agent.org_id, &bytes, "application/json", "source"),
    )
    .await?;
    let args = json!({"doc_id":DOC,"accounting_date":"2026-03-15","cost_account":"26","expected_gross_minor":"43",
        "expected_vat_minor":"0","vat_rate_code":"VAT_0","expected_revision":1,"vaulter_blob_ref":blob.blob_ref});
    decision::grant(&state.authz, agent)?;
    for action in ["reject", "approve"] {
        let prepared = call(state, agent, &args, json!({}), (200, "input_required")).await?;
        assert!(prepared["requestState"].is_string());
        assert_eq!(
            prepared["proposal"]["preview"]["after"],
            json!({"currency":"USD","minor":"43"})
        );
        let human = decision::person(agent);
        decision::grant(&state.authz, &human)?;
        let mut meta = json!({"requestState":prepared["requestState"],"action":action});
        let denied = (403, "aifina.auth.permission_denied");
        let mut changed = args.clone();
        changed["cost_account"] = json!("44.01");
        call(state, &human, &changed, meta.clone(), denied).await?;
        let challenge = call(state, &human, &args, meta.clone(), (200, "input_required")).await?;
        assert_eq!(challenge["proposal"], prepared["proposal"]);
        meta["proofToken"] = json!("missing-factor");
        call(state, &human, &args, meta.clone(), denied).await?;
        let attest = |actor: &TenantCtx| -> Test<Value> {
            let proof = PrefixedUlid::generate("mfa")?;
            state.authz.register_verified_mfa(proof.as_str(),serde_json::from_value(json!({
                "actorUserId":actor.actor_id,"sessionId":actor.session_id,"issuedAtEpochSeconds":jiff::Timestamp::now().as_second(),
                "factorKind":"webauthn_passkey","verified":true,"boundOperation":challenge["challenge"]
            }))?);
            Ok(json!(proof))
        };
        meta["proofToken"] = attest(&human)?;
        for _ in 0..2 {
            let reply = call(state, &human, &args, meta.clone(), (200, "completed")).await?;
            assert_eq!(reply["decision"], action);
            assert_eq!(reply["revision"], 1);
            assert_eq!(reply["planId"], prepared["proposal"]["planId"]);
        }
        if action == "reject" {
            let retry = decision::person(agent);
            decision::grant(&state.authz, &retry)?;
            meta["proofToken"] = attest(&retry)?;
            call(
                state,
                &retry,
                &args,
                meta,
                (410, "aifina.tx2.plan_terminal"),
            )
            .await?;
        }
    }
    Ok(())
}

pub(super) async fn exercise(
    admin: &PgPool,
    pool: &PgPool,
    _bus: &PgCommandBus,
    c: &TenantCtx,
    delegated: bool,
) -> Test {
    let org = c.org_id.as_str();
    let mut tx = write(admin, c).await?;
    let accounts = cash_and_receivable_accounts(org, "USD").replace("'51'", "'26'");
    sqlx::raw_sql(AssertSqlSafe(accounts))
        .execute(tx.conn())
        .await?;
    if delegated {
        // The direct approver was already tainted before the first pool restart.
        assert_eq!(
            sqlx::query("UPDATE agt_session SET is_tainted=true WHERE org_id=$1 AND id=$2")
                .bind(org)
                .bind(c.session_id.as_str())
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
    }
    tx.commit().await?;
    let router = journal_host::placement(pool, &[c]);
    let limit = Arc::new(PerOrgTokenBucket::new());
    let seated = SeatedBus::open(router.clone(), c, true).await?;
    let observed = Arc::new(Observed(seated, c.actor_id.clone(), Mutex::default()));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        limit,
        observed.clone(),
        Arc::new(PgSemanticQuery::new(router)),
        CancellationToken::new(),
    );
    // Separate drafts and grants keep the MCP and Tier 2 commits independent.
    for doc in [DOC, APPROVAL_DOC] {
        let agent = TenantCtx {
            actor_kind: ActorKind::Ai,
            ..decision::person(c)
        };
        let mut source: Source = serde_json::from_str(SOURCE)?;
        source.org_id = c.org_id.clone();
        source.grant_id = PrefixedUlid::generate("grt")?;
        for group in source.postings.values_mut() {
            group.document_id = Some(aifina_core::DocumentId::parse(doc)?);
        }
        let mut tx = write(admin, c).await?;
        sqlx::query(
            "INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency)
            VALUES($1,$2,$3,$4,100,'USD')",
        )
        .bind(source.grant_id.as_str())
        .bind(c.tenant_id.as_str())
        .bind(org)
        .bind(agent.actor_id.as_str())
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        let draft: Vec<(&str, Value)> = serde_json::from_str(DRAFT)?;
        for (key, mut body) in draft {
            if key == "register.period.open" {
                if doc != DOC {
                    continue;
                }
            } else {
                body["docId"] = json!(doc);
                if key == "doc.draft.patch_lines" {
                    body["addedLines"][0]["id"] = json!(PrefixedUlid::generate("lin")?);
                }
            }
            let person = decision::person(c);
            dispatch_seated(
                &observed.0.bus,
                &observed.0.grant,
                &observed.1,
                &person,
                CommandEnvelope {
                    command_key: key.into(),
                    idempotency_key: format!("{doc}-{key}"),
                    payload: body,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        }
        if doc == DOC {
            signed(&state, &agent, &source).await?;
        } else {
            decision::exercise(observed.as_ref(), &agent, &source, delegated, Some(c), None)
                .await?;
        }
    }
    let receipts = observed.2.lock().await;
    assert_eq!(receipts.len(), 9);
    for [prepare, decision, replay] in receipts.as_chunks::<3>().0 {
        assert!(!prepare.1 && !decision.1 && replay.1);
        assert_ne!(prepare.0, decision.0);
        assert_eq!(decision.0, replay.0);
    }
    Ok(())
}

pub(super) async fn effects(pool: &PgPool, reads: &PgSemanticQuery, c: &TenantCtx) -> Test {
    let mut tx = write(pool, c).await?;
    let rows = sqlx::query_as::<_, (String, String)>(decision::LINES)
        .bind(c.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    assert_eq!(rows.len(), 8);
    for doc in [DOC, APPROVAL_DOC] {
        let header = journal_host::query(reads, c, "doc.header", json!({"docId":doc})).await?;
        assert_eq!(header["status"], "POSTED");
        assert_eq!(header["total"], json!({"minor":"43","currency":"USD"}));
        let lines: Vec<_> = rows
            .iter()
            .filter(|(_, id)| id == doc)
            .map(|(line, _)| line.as_str())
            .collect();
        assert_eq!(
            lines,
            [
                "MGMT:debit:26:43:USD",
                "MGMT:credit:62:43:USD",
                "RSBU:debit:26:43:USD",
                "RSBU:credit:62:43:USD",
            ]
        );
    }
    let events=sqlx::query_scalar::<_,String>("SELECT (r.result_json::jsonb->>'aggregateId')||':'||t.status||':'||t.revision||':'||e.hitl_decision||':'||(e.metadata::jsonb->>'event')
        FROM agt_confirmation_tokens t JOIN agt_events e ON (e.org_id,e.run_id,e.confirmation_id)=(t.org_id,t.run_id,t.id)
        JOIN cmd_receipt r ON r.org_id=e.org_id AND r.id=(e.metadata::jsonb->>'cmdReceiptId') AND r.status='COMPLETED'
        WHERE t.org_id=$1 AND length(t.token_digest)=32 AND r.result_json::jsonb->'toolResult'=e.result::jsonb
            AND e.result::jsonb->>'planId'=t.plan_id AND e.result::jsonb->>'decision'=e.hitl_decision ORDER BY 1")
        .bind(c.org_id.as_str()).fetch_all(tx.conn()).await?;
    assert_eq!(
        events,
        [
            format!("{DOC}:committed:1:approve:ACTION_COMMITTED"),
            format!("{DOC}:rejected:1:reject:ACTION_REJECTED"),
            format!("{APPROVAL_DOC}:committed:1:approve:ACTION_COMMITTED"),
        ]
    );
    let totals:(i64,i64,i64,i64)=sqlx::query_as("SELECT
        (SELECT count(*) FROM agt_confirmation_tokens WHERE org_id=$1),
        (SELECT count(*) FROM agt_events WHERE org_id=$1 AND confirmation_id IS NOT NULL),
        (SELECT count(*) FROM cmd_receipt WHERE org_id=$1 AND command_type='agent.confirm_primary' AND status='COMPLETED'),
        (SELECT count(*) FROM agt_events e WHERE org_id=$1 AND e::text ~ 'mfa_|proofToken|missing-factor') +
        (SELECT count(*) FROM cmd_receipt r WHERE org_id=$1 AND r::text ~ 'mfa_|proofToken|missing-factor')")
        .bind(c.org_id.as_str()).fetch_one(tx.conn()).await?;
    assert_eq!(totals, (3, 3, 6, 0));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT used_minor FROM agt_autonomy_grants WHERE org_id=$1")
            .bind(c.org_id.as_str())
            .fetch_all(tx.conn())
            .await?,
        [43, 43]
    );
    tx.commit().await?;
    Ok(())
}
