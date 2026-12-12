//! Recover an authenticated pending request and exercise the real decision route.
use super::{Test, decision, journal_host, write};
use aifina_api::mcp::catalog::ToolCatalog;
use aifina_ports::Proposal;
use aifina_store_sqlite::adapters::hitl::{denied, invalid};
use serde::{Deserialize, Serialize};
type Result<T, E = aifina_core::ProblemDetails> = std::result::Result<T, E>;
#[path = "../../src/mcp/hitl/codec.rs"]
mod codec;
use aifina_api::{
    ApiConfig, ApiState,
    mcp::{McpJsonRpcRequest, dispatch_stateless_mcp},
};
use aifina_core::{ActorKind, CommandReceiptId, PrefixedUlid, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, with_pg_custody_context,
};
use aifina_store_sqlite::adapters::hitl::{Source, TOOL};
use aifina_testkit::{document_scenario::Call, journal_fixture::cash_and_receivable_accounts};
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use std::sync::atomic::{AtomicUsize, Ordering};
struct Observed(PgCommandBus, AtomicUsize);
impl CommandBus for Observed {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            let reply = self.0.dispatch(ctx, cmd).await?;
            assert_eq!(
                reply.idempotency_replayed,
                self.1.fetch_add(1, Ordering::Relaxed) == 1
            );
            Ok(reply)
        })
    }
}

const SOURCE: &str =
    include_str!("../../../aifina-client-bridge/tests/fixtures/confirmation_source.json");
const DRAFT: &str =
    include_str!("../../../aifina-client-bridge/tests/fixtures/confirmation_draft.json");
const DOC: &str = "doc_01J00000000000000000000023";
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
    let request = McpJsonRpcRequest {
        jsonrpc: "2.0".into(),
        method: "tools/call".into(),
        id: Some(json!(7)),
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
        assert_eq!(wire["id"], 7);
        assert_eq!(wire["result"]["resultType"], expect.1);
    }
    Ok(wire["result"].take())
}

async fn signed(pool: &PgPool, state: &ApiState, agent: &TenantCtx, source: &Source) -> Test {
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
    let (proposal, _) = decision::proposal(agent, source)?;
    let tool = ToolCatalog::canonical()?.get(TOOL).ok_or("posting tool")?;
    let aad = canonicalize_jcs_bytes(&(
        &agent.tenant_id,
        &agent.org_id,
        agent.policy_epoch,
        agent.staff_epoch,
        source.engagement_epoch,
        source.placement_epoch,
        TOOL,
        tool.descriptor()?,
        &args,
    ))?;
    let pending = codec::State {
        proposal,
        expires: jiff::Timestamp::now().as_millisecond() + 300_000,
        persona: agent.active_role_id.clone(),
    };
    let codec = codec::Codec::load()?;
    let (sealed, digest) = codec.seal(&pending, &aad)?;
    let err = codec
        .open(&sealed, b"unrelated request")
        .err()
        .ok_or("wrong context")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    seed_pending(pool, agent, &pending.proposal, digest, pending.expires).await?;
    let reject = json!({"requestState":sealed,"action":"reject"});
    let human = decision::person(agent);
    decision::grant(&state.authz, &human)?;
    let challenge = call(
        state,
        &human,
        &args,
        reject.clone(),
        (200, "input_required"),
    )
    .await?;
    assert_eq!(
        challenge["proposal"]["preview"]["after"],
        json!({"currency":"USD","minor":"43"})
    );
    let mut meta = reject;
    meta["proofToken"] = json!("missing-factor");
    call(
        state,
        &human,
        &args,
        meta.clone(),
        (403, "aifina.auth.permission_denied"),
    )
    .await?;
    for (actor, status, code) in [
        (&human, 200, "completed"),
        (&human, 200, "completed"),
        (&decision::person(agent), 410, "aifina.tx2.plan_terminal"),
    ] {
        if status == 410 {
            decision::grant(&state.authz, actor)?
        }
        let proof = PrefixedUlid::generate("mfa")?;
        state.authz.register_verified_mfa(proof.as_str(),serde_json::from_value(json!({
            "actorUserId":actor.actor_id,"sessionId":actor.session_id,"issuedAtEpochSeconds":jiff::Timestamp::now().as_second(),
            "factorKind":"webauthn_passkey","verified":true,"boundOperation":challenge["challenge"]
        }))?);
        meta["proofToken"] = json!(proof);
        let reply = call(state, actor, &args, meta.clone(), (status, code)).await?;
        if status == 200 {
            assert_eq!(reply["decision"], "reject");
            assert_eq!(reply["revision"], 1);
        }
    }
    Ok(())
}

pub(super) async fn exercise(
    admin: &PgPool,
    pool: &PgPool,
    bus: &PgCommandBus,
    c: &TenantCtx,
    delegated: bool,
) -> Test {
    let org = c.org_id.as_str();
    let agent = TenantCtx {
        actor_kind: ActorKind::Ai,
        ..decision::person(c)
    };
    let mut source: Source = serde_json::from_str(SOURCE)?;
    source.org_id = c.org_id.clone();
    source.grant_id = PrefixedUlid::generate("grt")?;
    let mut tx = write(admin, c).await?;
    let accounts = cash_and_receivable_accounts(org, "USD").replace("'51'", "'26'");
    sqlx::raw_sql(AssertSqlSafe(accounts))
        .execute(tx.conn())
        .await?;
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
    for (key, body) in draft {
        let ctx = decision::person(c);
        journal_host::command(bus, &ctx, Call::new(key, key, body)).await?;
    }
    let router = journal_host::placement(pool, &[c]);
    let limit = Arc::new(PerOrgTokenBucket::new());
    let observed = Arc::new(Observed(
        PgCommandBus::new(router.clone(), limit.clone()),
        AtomicUsize::new(0),
    ));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        limit.clone(),
        observed.clone(),
        Arc::new(PgSemanticQuery::new(router)),
        CancellationToken::new(),
    );
    signed(pool, &state, &agent, &source).await?;
    assert_eq!(observed.1.load(Ordering::Relaxed), 2);
    let (proposal, digest) = decision::proposal(&agent, &source)?;
    seed_pending(
        pool,
        &agent,
        &proposal,
        digest,
        jiff::Timestamp::now().as_millisecond() + 300_000,
    )
    .await?;
    decision::exercise(
        bus,
        &agent,
        &source,
        delegated,
        (!delegated).then_some(c),
        Some((proposal, digest)),
    )
    .await?;
    Ok(())
}

pub(super) async fn effects(pool: &PgPool, reads: &PgSemanticQuery, c: &TenantCtx) -> Test {
    let header = journal_host::query(reads, c, "doc.header", json!({"docId":DOC})).await?;
    assert_eq!(header["status"], "DRAFT");
    assert_eq!(header["total"], json!({"minor":"43","currency":"USD"}));
    let mut tx = write(pool, c).await?;
    let rows = sqlx::query_scalar::<_, String>(decision::LINES)
        .bind(c.org_id.as_str())
        .fetch_all(tx.conn())
        .await?;
    assert!(rows.is_empty());
    let events=sqlx::query_scalar::<_,String>("SELECT t.status||':'||t.revision||':'||e.hitl_decision||':'||(e.metadata::jsonb->>'event')
        FROM agt_confirmation_tokens t LEFT JOIN agt_events e ON (e.org_id,e.run_id,e.confirmation_id)=(t.org_id,t.run_id,t.id)
        JOIN cmd_receipt r ON r.org_id=e.org_id AND r.id=(e.metadata::jsonb->>'cmdReceiptId') AND r.status='COMPLETED'
        WHERE t.org_id=$1 AND length(t.token_digest)=32 AND e.metadata NOT LIKE '%mfa_%' AND e.result NOT LIKE '%proofToken%' ORDER BY 1")
        .bind(c.org_id.as_str()).fetch_all(tx.conn()).await?;
    assert_eq!(
        events,
        [
            "rejected:1:reject:ACTION_REJECTED",
            "rejected:1:reject:ACTION_REJECTED"
        ]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT used_minor FROM agt_autonomy_grants WHERE org_id=$1")
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?,
        0
    );
    tx.commit().await?;
    Ok(())
}

// Fixture for an already pending decision. Only the authenticated digest
// and frozen proposal hash belong in the persisted token row.
async fn seed_pending(
    pool: &PgPool,
    agent: &TenantCtx,
    proposal: &Proposal,
    digest: [u8; 32],
    expires: i64,
) -> Test {
    use aifina_core::jcs_sha256_hex;
    use aifina_store_sqlite::adapters::agent_events::{RUN, SESSION};
    let id = proposal.plan_id.as_str();
    let org = agent.org_id.as_str();
    let actor = agent.actor_id.as_str();
    let session = agent.session_id.as_str();
    let now = jiff::Timestamp::now().as_millisecond();
    let mut tx = write(pool, agent).await?;
    sqlx::query(SESSION)
        .bind(org)
        .bind(session)
        .bind(actor)
        .bind(now)
        .execute(tx.conn())
        .await?;
    sqlx::query(RUN)
        .bind(org)
        .bind(id)
        .bind(session)
        .bind(now)
        .bind(actor)
        .execute(tx.conn())
        .await?;
    sqlx::query("INSERT INTO agt_confirmation_tokens(org_id,id,run_id,plan_id,revision,initiator_actor_id,plan_sha256,token_digest,expires_at_ms)
        VALUES($1,$2,$2,$2,1,$3,$4,$5,$6)").bind(org).bind(id).bind(actor)
        .bind(hex::decode(jcs_sha256_hex(proposal)?)?).bind(digest.as_slice()).bind(expires).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}
