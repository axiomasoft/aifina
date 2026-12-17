//! Signing admission on a real PG host with no enrolled provider.
#![forbid(unsafe_code)]
#[path = "support/seat.rs"]
mod seat;
#[path = "support/seat_client.rs"]
mod seat_client;
use aifina_core::{ActorKind, SessionId};
use aifina_ports::HumanActorProof;
use aifina_store_pg::{TenantPrologueCtx, metadata_database as database, tenant_tx::begin_read_tx};
use aifina_testkit::{
    TestPg19,
    signature_claims_scenario::{ENV, Res},
};
use serde_json::{Value, json};
use std::sync::OnceLock;
#[path = "support/authenticated_http.rs"]
mod http;
#[expect(dead_code, reason = "Use authenticated HTTP for commands")]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::{ctx, initialize, placement};
const DB: &str = "signing_surface";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

#[tokio::test]
async fn only_the_proven_interactive_session_reaches_device_selection() -> Res {
    let pg = PG
        .get_or_init(|| TestPg19::start("signing-device", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let mut c = ctx();
    initialize(pg, &[&c]).await?.close().await;
    for (mode, expected, code) in [
        ("missing", 403, "aifina.auth.ai_execution_forbidden"),
        ("delegated", 403, "aifina.auth.ai_execution_forbidden"),
        ("ai", 403, "aifina.auth.ai_execution_forbidden"),
        ("human", 503, "aifina.infra.upstream_unavailable"),
    ] {
        c.actor_kind = if mode == "ai" {
            ActorKind::Ai
        } else {
            ActorKind::Human
        };
        c.session_id = SessionId::generate();
        let (pool, app) = http::open_http_host(
            pg,
            DB,
            &c,
            placement,
            |bus, _| Ok(bus),
            &[("operator", "chief_accountant")],
            |state| {
                state.register_human_actor_proof(HumanActorProof {
                    actor_user_id: c.actor_id.clone(),
                    session_id: c.session_id.clone(),
                    proof_token: "interactive".into(),
                    issued_at_epoch_seconds: jiff::Timestamp::now().as_second(),
                    max_age_seconds: 60,
                });
                state
                    .authz
                    .set_session_ai_delegated(c.session_id.as_str(), mode == "delegated");
            },
        )
        .await?;
        for action in ["prepare-sign", "submit-signature"] {
            let path = format!("/api/v1/edo/envelopes/{ENV}/{action}");
            let input = if mode == "missing" {
                json!({})
            } else {
                json!({"humanProofToken":"interactive"})
            };
            let (status, replay, bytes) = http::http_post_as(
                &app,
                "operator",
                &path,
                &format!("signing-{mode}-{action}"),
                &input,
            )
            .await?;
            let problem: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(status.as_u16(), expected, "{mode} {action} {problem}");
            assert_eq!(problem["status"], expected);
            assert_eq!(problem["code"], code, "{mode} {action} {problem}");
            assert!(!replay);
        }
        let p = TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
        let mut tx = begin_read_tx(&pool, &p).await?;
        let counts:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM doc_ukep_challenge WHERE org_id=$1),(SELECT count(*) FROM doc_ukep_signature WHERE org_id=$1)").bind(c.org_id.as_str()).fetch_one(tx.conn()).await?;
        assert_eq!(counts, (0, 0));
        tx.commit().await?;
        drop(app);
        pool.close().await;
    }
    Ok(())
}
