//! Multi-replica PG19 verification for C15c (Z258 & Z259):
//! F1 delegated-read confirmation binding, C14 grant enforcement, dual-policy epoch checks (`c4`/`p7`),
//! cross-replica single-use `jti` replay protection in `aifina_cp.auth_jti_seen`, key rotation/revocation,
//! resolver & replay-store outage fail-closed, and rollback preservation.
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/pg_database.rs"]
mod pg_database;
#[path = "support/seat.rs"]
mod seat;

use aifina_api::{ApiState, DelegatedReadGrant, PgServerConfig, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{DELEGATED_READ_PROFILE_V1, body_sha256_hex};
use aifina_core::{ActorId, CommandReceiptId, OrgId, SessionId, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg as pg;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use base64::{
    Engine as _, engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD,
};
use ed25519_dalek::{Signer, SigningKey};
use pg_database::TestDatabase;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool};
use std::{process::Command, sync::Arc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const ORG: &str = "org_01J00000000000000000000001";
const OTHER: &str = "org_01J0000000000000000000000B";
const TEN: &str = "ten_01J00000000000000000000001";
const USER: &str = "usr_01J00000000000000000000001";
const DIR: &str = "dir_00000000000000000000000006";
const ACCOUNT_EXT: &str = "01963a80-7c10-7000-8000-112233445566";
const COMPANY_EXT: &str = "01963a80-7c10-7000-8000-aabbccddeeff";
const FOREIGN_COMPANY_EXT: &str = "01963a80-7c10-7000-8000-000000000001";
const DEAL_PATH: &str = "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices";
const NOW: i64 = 1_800_000_000;
const PLACES: &str = include_str!("fixtures/sibling/placements.json");

fn admin_ctx() -> Result<TenantCtx> {
    Ok(serde_json::from_value(json!({
        "tenantId": TEN,
        "orgId": ORG,
        "actorId": USER,
        "actorKind": "human",
        "activeRoleId": "chief_accountant",
        "sessionId": SessionId::generate(),
        "correlationId": CommandReceiptId::generate(),
        "policyEpoch": 7,
        "staffEpoch": 1,
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?)
}

fn seed_sql() -> Result<String> {
    let seed = include_str!("../../aifina-testkit/fixtures/primary_document/seed.sql")
        .replace("{org}", ORG);
    let links = include_str!("fixtures/sibling/identities.sql").replace("'SIBLING'", "'EXT_DEALS'");
    let (currency, rest) = seed.split_once(';').ok_or("currency parent")?;
    Ok(format!("{currency};{links}{rest}"))
}

#[derive(Clone)]
struct Replica {
    seat: Option<axum::http::HeaderValue>,
    state: Arc<ApiState>,
    app: Router,
}

impl Replica {
    async fn start(stop: CancellationToken) -> Result<Self> {
        let s = ApiState::new_production_pg(Default::default(), PgServerConfig::from_env()?, stop)
            .await?;
        s.set_clock_override_epoch_secs(Some(NOW));
        for org in [ORG, OTHER] {
            s.mark_org_boot_verified(org, "sibling", 1);
            let org_id = OrgId::parse(org)?;
            s.set_policy_epoch(&org_id, 7);
            s.authz
                .set_governance_mode(&org_id, SodGovernanceMode::SoloFasttrack);
            for role in ["builtin.chief_accountant", "builtin.org_admin"] {
                s.authz.grant_role(
                    UserRoleAssignment {
                        id: format!("grant-{org}-{role}"),
                        org_id: org_id.clone(),
                        user_id: USER.into(),
                        role_id: role.into(),
                        valid_from_secs: 0,
                        valid_to_secs: None,
                        granted_by: "owner".into(),
                        grant_reason: "sibling".into(),
                    },
                    SodGovernanceMode::SoloFasttrack,
                )?;
            }
            s.authz.with_lock(|a| {
                a.direction_scopes
                    .insert((org.into(), USER.into()), vec![DIR.into()]);
                Ok(())
            })?;
        }
        let state = Arc::new(s);
        Ok(Self {
            seat: None,
            app: build_router(state.clone()),
            state,
        })
    }

    async fn send_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        token: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<(u16, Value, axum::http::HeaderMap)> {
        let mut builder = Request::builder().method(method).uri(path);
        for &(k, v) in extra_headers {
            builder = builder.header(k, v);
        }
        if !token.is_empty() {
            builder = builder.header("X-Axioma-Sibling-Token", token);
        }
        if let Some(grant) = &self.seat {
            builder = builder.header("x-seat-grant", grant.clone());
        }
        let req = match body {
            Some(bytes) => builder
                .header("Content-Type", "application/json")
                .body(Body::from(bytes.to_vec()))?,
            None => builder.body(Body::empty())?,
        };
        let resp = self.app.clone().oneshot(req).await?;
        let (parts, resp_body) = resp.into_parts();
        let bytes = to_bytes(resp_body, 1 << 20).await?;
        let value: Value = serde_json::from_slice(&bytes)?;
        Ok((parts.status.as_u16(), value, parts.headers))
    }
}

fn make_f1_claims(
    jti: &str,
    iat: i64,
    ttl: i64,
    c_epoch: u64,
    p_epoch: u64,
    target: &str,
) -> Value {
    let mut c = launch::claims(jti, iat);
    c["exp"] = json!(iat + ttl);
    c["sibling_policy_epoch"] = json!(c_epoch);
    c["aifina_policy_epoch"] = json!(p_epoch);
    c["request_binding"] = json!({
        "profile": DELEGATED_READ_PROFILE_V1,
        "method": "GET",
        "operation": "deals.invoices.list",
        "target": target,
        "body_sha256": body_sha256_hex(b""),
        "mapping_version": 3,
        "assignment_epoch": 7,
        "seat_allocation_id": "seat_s6",
        "seat_epoch": 6
    });
    c
}

fn direct_crm_ticket(typ: &str, ttl: i64) -> Result<String> {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let header = json!({"alg": "EdDSA", "kid": "old", "typ": typ});
    let payload = json!({
        "iss": "https://identity.flex1.ru",
        "sub": "01963a80-7c10-7000-8000-998877665544",
        "aud": "https://aifina.internal.flex1.ru",
        "jti": format!("direct-{ttl}"),
        "iat": NOW,
        "exp": NOW + ttl
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header)?),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload)?)
    );
    let sig = URL_SAFE_NO_PAD.encode(signer.sign(signing_input.as_bytes()).to_bytes());
    Ok(format!("{signing_input}.{sig}"))
}

async fn jti_count(cp: &PgPool) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM aifina_cp.auth_jti_seen")
            .fetch_one(cp)
            .await?,
    )
}

async fn write_effect_counts(replica: &Replica) -> Result<(i64, i64, i64)> {
    let router = replica.state.placement_router.as_deref().ok_or("router")?;
    let pool = router.rw_pool_for_pod("sibling").ok_or("dp pool")?;
    let mut tx = pg::begin_read_tx(
        &pool,
        &pg::TenantPrologueCtx::from_verified_tenant_ctx(&admin_ctx()?, 1, false)?,
    )
    .await?;
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM cmd_receipt), \
                (SELECT count(*) FROM doc_primary_header), \
                (SELECT count(*) FROM sync_outbox)",
    )
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(counts)
}

async fn run_multi_replica_scenario() -> Result {
    let stop_a = CancellationToken::new();
    let stop_b = CancellationToken::new();
    let mut a = Replica::start(stop_a.clone()).await?;
    let mut b = Replica::start(stop_b.clone()).await?;

    // Activate test license and acquire seat grant once for PG19 entitlement gate.
    let license = aifina_testkit::license::signed_license_for_account(
        &aifina_testkit::license::test_signing_key(),
        TEN,
        1,
        "2029-12-31T23:59:59Z",
    )?;
    let signed: Value = serde_json::from_str(&license)?;
    let raw = aifina_core::canonicalize_jcs_string(&signed["envelope"])?;
    if let Some(store) = &a.state.entitlement_store {
        let mut boot = admin_ctx()?;
        boot.active_role_id = "builtin.instance_admin".into();
        for org in [ORG, OTHER] {
            boot.org_id = OrgId::parse(org)?;
            store
                .activate_axlic_for_ctx(&boot, &raw, jiff::Timestamp::now().as_second())
                .await?;
        }
    }
    let seat_grant = seat::acquire(a.state.command_bus.as_ref(), &admin_ctx()?).await?;
    let seat_hdr: axum::http::HeaderValue =
        aifina_core::canonicalize_jcs_string(&seat_grant)?.parse()?;
    a.seat = Some(seat_hdr.clone());
    b.seat = Some(seat_hdr);

    let cp_a = a
        .state
        .placement_router
        .as_deref()
        .and_then(|r| r.cp_pool())
        .ok_or("cp_a")?;
    // Seed shared PG19 Control Plane policy epoch for ORG to (1, 7) matching p7.
    for _ in 1..7 {
        pg::cp_bump_auth_epoch(cp_a, "policy", ORG, false).await?;
    }
    assert_eq!(
        pg::cp_get_auth_epoch(cp_a, "policy", ORG).await?,
        pg::EpochPair::new(1, 7)
    );

    let base_grant = DelegatedReadGrant {
        account_id: ACCOUNT_EXT.into(),
        company_id: COMPANY_EXT.into(),
        actor_id: ActorId::parse(USER)?,
        active_role_id: "role_chief_accountant".into(),
        mapping_version: 3,
        assignment_epoch: 7,
        seat_allocation_id: "seat_s6".into(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: NOW + 900,
        revoked: false,
    };

    // Configure both replicas with F1 enabled, C14 grant, and c4=4 / p7=7.
    for r in [&a, &b] {
        r.state.set_f1_delegated_read_enabled(true);
        r.state
            .set_sibling_policy_epoch(ACCOUNT_EXT, COMPANY_EXT, 4);
        r.state.upsert_delegated_read_grant(base_grant.clone());
    }

    // === Z258: Direct CRM tickets (launch 60s, OBO 900s), TTL=46s, wrong aud, iat=n+6, exp+51 ===
    for raw_ticket in [
        direct_crm_ticket("flexcrm.sibling.launch+jwt", 60)?,
        direct_crm_ticket("at+jwt", 900)?,
    ] {
        let (st, body, _) = a.send_raw("GET", DEAL_PATH, None, &raw_ticket, &[]).await?;
        assert_eq!(
            (st, body["code"].as_str()),
            (401, Some("axioma.auth.unauthenticated"))
        );
    }

    let ttl46 = launch::sign(
        "old",
        7,
        &make_f1_claims("z258-ttl46", NOW, 46, 4, 7, DEAL_PATH),
    )?;
    let (st, body, _) = a.send_raw("GET", DEAL_PATH, None, &ttl46, &[]).await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (401, Some("axioma.auth.unauthenticated"))
    );

    let mut bad_aud = make_f1_claims("z258-aud", NOW, 45, 4, 7, DEAL_PATH);
    bad_aud["aud"] = json!("urn:axioma:wrong");
    let (st, body, _) = a
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign("old", 7, &bad_aud)?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (401, Some("axioma.auth.unauthenticated"))
    );

    let future_iat = launch::sign(
        "old",
        7,
        &make_f1_claims("z258-iat6", NOW + 6, 45, 4, 7, DEAL_PATH),
    )?;
    let (st, _, _) = a.send_raw("GET", DEAL_PATH, None, &future_iat, &[]).await?;
    assert_eq!(st, 401);

    let expired_51 = launch::sign(
        "old",
        7,
        &make_f1_claims("z258-exp51", NOW - 51, 45, 4, 7, DEAL_PATH),
    )?;
    let (st, _, _) = a.send_raw("GET", DEAL_PATH, None, &expired_51, &[]).await?;
    assert_eq!(st, 401);
    assert_eq!(jti_count(cp_a).await?, 0);

    // === Z258: One fresh F1 confirmation succeeds on Replica A; replay of same jti on Replica B fails ===
    let fresh_1 = launch::sign(
        "old",
        7,
        &make_f1_claims("z258-jti-1", NOW, 45, 4, 7, DEAL_PATH),
    )?;
    let (st, body, _) = a.send_raw("GET", DEAL_PATH, None, &fresh_1, &[]).await?;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["data"]["invoices"], json!([]));
    assert_eq!(jti_count(cp_a).await?, 1);

    // Replay exact same token on Replica B -> 401 axioma.auth.sibling_token_replayed.
    let (st, body, _) = b.send_raw("GET", DEAL_PATH, None, &fresh_1, &[]).await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (401, Some("axioma.auth.sibling_token_replayed"))
    );
    assert_eq!(jti_count(cp_a).await?, 1);

    // Concurrent race of one fresh jti across Replica A and Replica B: exactly one 200, one 401 replay.
    let race_tok = launch::sign(
        "old",
        7,
        &make_f1_claims("z258-race", NOW, 45, 4, 7, DEAL_PATH),
    )?;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let (ra, rb) = {
        let ba = barrier.clone();
        let bb = barrier.clone();
        let ta = race_tok.clone();
        let tb = race_tok;
        let rep_a = a.clone();
        let rep_b = b.clone();
        tokio::join!(
            tokio::spawn(async move {
                ba.wait().await;
                rep_a
                    .send_raw("GET", DEAL_PATH, None, &ta, &[])
                    .await
                    .map_err(|e| e.to_string())
            }),
            tokio::spawn(async move {
                bb.wait().await;
                rep_b
                    .send_raw("GET", DEAL_PATH, None, &tb, &[])
                    .await
                    .map_err(|e| e.to_string())
            })
        )
    };
    let mut race_statuses = [ra??.0, rb??.0];
    race_statuses.sort_unstable();
    assert_eq!(race_statuses, [200, 401]);
    assert_eq!(jti_count(cp_a).await?, 2);

    // F1 write (POST create-invoice) and MCP are rejected before JTI claim (0 accounting commands).
    let mut f1_post = make_f1_claims("z258-f1-write", NOW, 45, 4, 7, DEAL_PATH);
    let post_body = canonicalize_jcs_bytes(&json!({"directionId": DIR}))?;
    f1_post["request_binding"]["method"] = json!("POST");
    f1_post["request_binding"]["body_sha256"] = json!(body_sha256_hex(&post_body));
    let (st, body, _) = a
        .send_raw(
            "POST",
            DEAL_PATH,
            Some(&post_body),
            &launch::sign("old", 7, &f1_post)?,
            &[("Idempotency-Key", "c15c-no-write")],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (403, Some("axioma.auth.permission_denied"))
    );

    let mcp_body =
        canonicalize_jcs_bytes(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))?;
    let mut f1_mcp = make_f1_claims("z258-f1-mcp", NOW, 45, 4, 7, "/mcp/v1");
    f1_mcp["request_binding"]["method"] = json!("POST");
    f1_mcp["request_binding"]["body_sha256"] = json!(body_sha256_hex(&mcp_body));
    let (st, body, _) = b
        .send_raw(
            "POST",
            "/mcp/v1",
            Some(&mcp_body),
            &launch::sign("old", 7, &f1_mcp)?,
            &[
                ("MCP-Protocol-Version", "2026-07-28"),
                ("Mcp-Method", "tools/list"),
                ("Mcp-Name", "-"),
            ],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (403, Some("axioma.auth.permission_denied"))
    );
    assert_eq!(jti_count(cp_a).await?, 2);
    assert_eq!(write_effect_counts(&a).await?, (0, 0, 0));

    // === C15C-B1: Unknown policy versions fail closed on PG19 (0 new JTI) ===
    let mut zero_c = make_f1_claims("z259-zero-c", NOW, 45, 0, 7, DEAL_PATH);
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign("old", 7, &zero_c)?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (401, Some("axioma.auth.unauthenticated"))
    );
    zero_c["sibling_policy_epoch"] = json!(4);
    zero_c["aifina_policy_epoch"] = json!(0);
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign("old", 7, &zero_c)?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (401, Some("axioma.auth.unauthenticated"))
    );
    b.state.clear_sibling_policy_epoch(ACCOUNT_EXT, COMPANY_EXT);
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "old",
                7,
                &make_f1_claims("z259-unknown-c", NOW, 45, 4, 7, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (503, Some("axioma.infra.upstream_unavailable"))
    );
    b.state
        .set_sibling_policy_epoch(ACCOUNT_EXT, COMPANY_EXT, 4);
    let org_id = OrgId::parse(ORG)?;
    b.state.set_policy_epoch(&org_id, 0);
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "old",
                7,
                &make_f1_claims("z259-unknown-p0", NOW, 45, 4, 7, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (503, Some("axioma.infra.upstream_unavailable"))
    );
    b.state.set_policy_epoch(&org_id, 7);

    // === C15C-B3: C14 grant boundaries on PG19 (mapping, assignment, seat, expiry T) -> 403, 0 JTI ===
    let mut bad_map = make_f1_claims("z259-bad-map", NOW, 45, 4, 7, DEAL_PATH);
    bad_map["request_binding"]["mapping_version"] = json!(4);
    let mut bad_assign = make_f1_claims("z259-bad-assign", NOW, 45, 4, 7, DEAL_PATH);
    bad_assign["request_binding"]["assignment_epoch"] = json!(8);
    let mut bad_seat = make_f1_claims("z259-bad-seat", NOW, 45, 4, 7, DEAL_PATH);
    bad_seat["request_binding"]["seat_epoch"] = json!(7);
    for c in [bad_map, bad_assign, bad_seat] {
        let (st, body, _) = b
            .send_raw("GET", DEAL_PATH, None, &launch::sign("old", 7, &c)?, &[])
            .await?;
        assert_eq!(
            (st, body["code"].as_str()),
            (403, Some("axioma.auth.permission_denied"))
        );
    }
    let mut expired_grant = base_grant.clone();
    expired_grant.expires_at_secs = NOW;
    b.state.upsert_delegated_read_grant(expired_grant);
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "old",
                7,
                &make_f1_claims("z259-grant-expired", NOW, 45, 4, 7, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (403, Some("axioma.auth.permission_denied"))
    );
    b.state.upsert_delegated_read_grant(base_grant.clone());
    assert_eq!(jti_count(cp_a).await?, 2);

    // === Z259 (clean copy): change ONLY c4 -> c5 while p7 stays 7 ===
    let stop_c = CancellationToken::new();
    let mut c_clean = Replica::start(stop_c.clone()).await?;
    c_clean.seat = a.seat.clone();
    let mut grant_c5 = base_grant.clone();
    grant_c5.sibling_policy_epoch = 5;
    c_clean.state.set_f1_delegated_read_enabled(true);
    c_clean
        .state
        .set_sibling_policy_epoch(ACCOUNT_EXT, COMPANY_EXT, 5);
    c_clean.state.upsert_delegated_read_grant(grant_c5.clone());
    let stale_c = launch::sign(
        "old",
        7,
        &make_f1_claims("z259-c4-clean", NOW, 45, 4, 7, DEAL_PATH),
    )?;
    let (st, body, _) = c_clean
        .send_raw("GET", DEAL_PATH, None, &stale_c, &[])
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (409, Some("axioma.auth.policy_epoch_stale"))
    );
    assert_eq!(jti_count(cp_a).await?, 2);
    stop_c.cancel();
    if let Some(router) = c_clean.state.placement_router.as_ref() {
        if let Some(cp) = router.cp_pool() {
            cp.close().await;
        }
        if let Some(dp) = router.rw_pool_for_pod("sibling") {
            dp.close().await;
        }
    }

    // === Z259 / C15C-B2: Cross-replica p7 -> p8 via shared PG19 Control Plane WITHOUT mutating Replica B RAM ===
    let bumped_p = pg::cp_bump_auth_epoch(cp_a, "policy", ORG, false).await?;
    assert_eq!(bumped_p, pg::EpochPair::new(1, 8));
    let stale_p = launch::sign(
        "old",
        7,
        &make_f1_claims("z259-p7-cp", NOW, 45, 4, 7, DEAL_PATH),
    )?;
    let (st, body, hdrs) = b.send_raw("GET", DEAL_PATH, None, &stale_p, &[]).await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (409, Some("axioma.auth.policy_epoch_stale"))
    );
    assert_eq!(hdrs["X-Axioma-Current-Policy-Epoch"], "8");
    assert_eq!(jti_count(cp_a).await?, 2);

    // Advance c4 -> c5 on Replica A & B for subsequent outage, revocation, and key rotation checks.
    for r in [&a, &b] {
        r.state
            .set_sibling_policy_epoch(ACCOUNT_EXT, COMPANY_EXT, 5);
        r.state.upsert_delegated_read_grant(grant_c5.clone());
    }

    // Disable resolver -> 503 on both replicas.
    for r in [&a, &b] {
        r.state.set_sibling_resolver_available(false);
    }
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "old",
                7,
                &make_f1_claims("z259-res-off", NOW, 45, 5, 8, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (503, Some("axioma.infra.upstream_unavailable"))
    );
    for r in [&a, &b] {
        r.state.set_sibling_resolver_available(true);
    }

    // Revoke C14 grant -> 403 on Replica B.
    let actor_id = ActorId::parse(USER)?;
    for r in [&a, &b] {
        r.state.revoke_delegated_read_grant(
            ACCOUNT_EXT,
            COMPANY_EXT,
            &actor_id,
            "role_chief_accountant",
        );
    }
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "old",
                7,
                &make_f1_claims("z259-revoked", NOW, 45, 5, 8, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (403, Some("axioma.auth.permission_denied"))
    );

    // Rotate key to "rot-3" (seed 11), revoke "old", restore grant with c5 (p8 stays in shared PG19 CP without touching Replica B RAM).
    let rot_key = SigningKey::from_bytes(&[11; 32]).verifying_key();
    for r in [&a, &b] {
        r.state.upsert_delegated_read_grant(grant_c5.clone());
        r.state.rotate_sibling_verifying_key("rot-3", rot_key);
        r.state.revoke_sibling_verifying_key("old");
    }
    let (st, body, _) = a
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "old",
                7,
                &make_f1_claims("z259-old-kid", NOW, 45, 5, 8, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (401, Some("axioma.auth.unauthenticated"))
    );

    let mut foreign = make_f1_claims("z259-foreign", NOW, 45, 5, 8, DEAL_PATH);
    foreign["company_id"] = json!(FOREIGN_COMPANY_EXT);
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign("rot-3", 11, &foreign)?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (403, Some("axioma.auth.permission_denied"))
    );

    let fresh_rot = launch::sign(
        "rot-3",
        11,
        &make_f1_claims("z259-ok-rot", NOW, 45, 5, 8, DEAL_PATH),
    )?;
    let (st, body, _) = b.send_raw("GET", DEAL_PATH, None, &fresh_rot, &[]).await?;
    assert_eq!(st, 200, "{body}");
    assert_eq!(jti_count(cp_a).await?, 3);
    // Replay of fresh_rot on Replica A fails closed with 401.
    let (st, body, _) = a.send_raw("GET", DEAL_PATH, None, &fresh_rot, &[]).await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (401, Some("axioma.auth.sibling_token_replayed"))
    );

    // === Rollback check: disable F1 -> 503; links preserved; independent compatible read succeeds ===
    a.state.set_f1_delegated_read_enabled(false);
    let (st, body, _) = a
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "rot-3",
                11,
                &make_f1_claims("z259-rb-f1", NOW, 45, 5, 8, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (503, Some("axioma.infra.upstream_unavailable"))
    );
    let mut compat = launch::claims("z259-rb-compat", NOW);
    compat["sibling_policy_epoch"] = json!(5);
    compat["aifina_policy_epoch"] = json!(8);
    let (st, body, _) = a
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign("rot-3", 11, &compat)?,
            &[],
        )
        .await?;
    assert_eq!(st, 200, "{body}");
    assert_eq!(jti_count(cp_a).await?, 4);

    // === C15C-B2: Cross-replica PITR policy generation bump (2, 1) and staff_epoch bump (1, 2) via PG19 CP ===
    let pitr_p = pg::cp_bump_auth_epoch(cp_a, "policy", ORG, true).await?;
    assert_eq!(pitr_p, pg::EpochPair::new(2, 1));
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "rot-3",
                11,
                &make_f1_claims("z259-pitr-gen2", NOW, 45, 5, 8, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (409, Some("axioma.auth.policy_epoch_stale"))
    );
    assert_eq!(jti_count(cp_a).await?, 4);

    let bumped_staff = pg::cp_bump_auth_epoch(cp_a, "staff", USER, false).await?;
    assert_eq!(bumped_staff, pg::EpochPair::new(1, 2));
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "rot-3",
                11,
                &make_f1_claims("z259-staff-revoked-cp", NOW, 45, 5, 8, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (403, Some("axioma.auth.permission_denied"))
    );
    assert_eq!(jti_count(cp_a).await?, 4);

    // === Replay journal outage on Replica B: closing CP pool fails closed with 503 ===
    stop_b.cancel();
    b.state
        .placement_router
        .as_deref()
        .and_then(|r| r.cp_pool())
        .ok_or("cp_b")?
        .close()
        .await;
    let (st, body, _) = b
        .send_raw(
            "GET",
            DEAL_PATH,
            None,
            &launch::sign(
                "rot-3",
                11,
                &make_f1_claims("z259-cp-down", NOW, 45, 5, 8, DEAL_PATH),
            )?,
            &[],
        )
        .await?;
    assert_eq!(
        (st, body["code"].as_str()),
        (503, Some("axioma.infra.upstream_unavailable"))
    );
    assert_eq!(write_effect_counts(&a).await?, (0, 0, 0));

    // Cleanup pools cleanly.
    stop_a.cancel();
    for r in [a, b] {
        let router = r.state.placement_router.as_ref().ok_or("router")?;
        router.cp_pool().ok_or("cp")?.close().await;
        router.rw_pool_for_pod("sibling").ok_or("dp")?.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn pg19_multi_replica_delegated_read_z258_z259() -> Result {
    if std::env::var_os("C15C_PG_CHILD").is_some() {
        return run_multi_replica_scenario().await;
    }
    let (db, admin) = TestDatabase::create("c15c_sibling", true).await?;
    sqlx::raw_sql(AssertSqlSafe(seed_sql()?))
        .execute(&admin)
        .await?;
    sqlx::query("ALTER ROLE cp_entitlement_applier PASSWORD 'sibling_test_applier'")
        .execute(&admin)
        .await?;
    pg::apply_data_plane_p23_migrations(&admin).await?;
    for org in [ORG, OTHER] {
        pg::metadata_database::seed_pg_org_and_accounts(&admin, TEN, org, 1, "ACTIVE", false)
            .await?;
    }
    sqlx::raw_sql(AssertSqlSafe(format!(
        "INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan) \
         VALUES('{TEN}','{USER}','Sibling','START'); \
         INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,odyssey_rw_endpoint,odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status) \
         VALUES('sibling','SHARED_POD','local','local','fixture',10,'ONLINE_ACCEPTING'); \
         INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name,affinity_bucket,quota_rank,placement_epoch,freeze_state) \
         SELECT id,tenant_account_id,'sibling','c15c_sibling',1,100,1,'ACTIVE' FROM core_organization;"
    )))
    .execute(&admin)
    .await?;

    let dir = tempfile::tempdir()?;
    let p = dir.path();
    let key = |seed| {
        STANDARD.encode(
            SigningKey::from_bytes(&[seed; 32])
                .verifying_key()
                .to_bytes(),
        )
    };
    let places: Value = serde_json::from_str(PLACES)?;
    std::fs::write(
        p.join("config"),
        canonicalize_jcs_bytes(&json!({"keys":{"old":key(7),"new":key(8)},"placements":places}))?,
    )?;
    std::fs::write(p.join("authority"), "01".repeat(32))?;
    std::fs::write(p.join("partner"), "02".repeat(32))?;

    #[cfg(target_os = "linux")]
    let executable = "/proc/self/exe";
    #[cfg(not(target_os = "linux"))]
    let executable = std::env::current_exe()?;

    let child = Command::new(executable)
        .args(["--exact", "pg19_multi_replica_delegated_read_z258_z259", "--nocapture"])
        .env("C15C_PG_CHILD", "1")
        .env("AIFINA_SIBLING_CONFIG", p.join("config"))
        .env("AIFINA_CP_PG_DSN", db.dsn("aifina_cp_runtime", "aifina_cp_pw"))
        .env(
            "AIFINA_CP_ENTITLEMENT_APPLIER_DSN",
            db.dsn("cp_entitlement_applier", "sibling_test_applier"),
        )
        .env("AIFINA_DP_RW_DSN", db.dsn("aifina_runtime", "aifina_rt_pw"))
        .env("AIFINA_DP_POD_ID", "sibling")
        .env("AIFINA_PII_RETENTION_KEYRING_PATH", p.join("retention.jcs"))
        .env("AIFINA_CP_AUTHORITY_SIGNING_KEY_PATH", p.join("authority"))
        .env(
            "AIFINA_PARTNER_ASSERTION_SIGNING_KEY_PATH",
            p.join("partner"),
        )
        .env(
            "AIFINA_AXLIC_VERIFYING_KEYS_JSON",
            json!({"keys":{"axioma-lic-ed25519-2026-q4":STANDARD.encode(aifina_testkit::license::test_signing_key().verifying_key().to_bytes())}})
                .to_string(),
        )
        .status()?;
    assert!(child.success(), "{child}");
    Ok(())
}
