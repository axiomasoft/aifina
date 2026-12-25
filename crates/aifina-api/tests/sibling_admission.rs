//! Signed sibling requests through the configured standalone router.
#[path = "../../aifina-bridges/tests/support/launch.rs"]
mod launch;
#[path = "support/sibling_host.rs"]
mod sibling_host;

use aifina_api::{ApiState, DelegatedReadGrant, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::{
    DELEGATED_READ_PROFILE_V1, Placement, SiblingAdmission, body_sha256_hex,
    saga::{Plan, Step},
    verify,
};
use aifina_core::{CommandReceiptId, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use ed25519_dalek::SigningKey;
use launch::{claims, sign};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

type Error = Box<dyn std::error::Error>;
const NOW: i64 = 1_800_000_000;
const ORG: &str = "org_01J00000000000000000000001";
const USER: &str = "usr_01J00000000000000000000001";
const DIR: &str = "dir_00000000000000000000000006";
const DEAL: &str = "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices";
type Outcome = (u16, &'static str);
const OK: Outcome = (200, "");
const INVALID: Outcome = (401, "axioma.auth.unauthenticated");
const DENIED: Outcome = (403, "axioma.auth.permission_denied");
const REVOKED: Outcome = (403, "aifina.auth.permission_denied");
const STALE: Outcome = (409, "axioma.auth.policy_epoch_stale");
const REPLAY: Outcome = (401, "axioma.auth.sibling_token_replayed");

#[derive(Default)]
struct Observed(Mutex<Vec<String>>);
impl SemanticQuery for Observed {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(ctx.tenant_id.as_str(), "ten_01J00000000000000000000001");
            assert_eq!(ctx.org_id.as_str(), ORG);
            assert_eq!(ctx.actor_id.as_str(), USER);
            assert_eq!(ctx.active_role_id, "chief_accountant");
            assert_eq!((ctx.policy_epoch, ctx.staff_epoch), (42, 1));
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(ctx.visible_direction_ids.to_owned());
            Ok(QueryPage {
                data: Value::Null,
                next_cursor: None,
            })
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Route {
    Current,
    Invoices,
    Mcp,
    Write,
}
use Route::*;
const READS: [Route; 3] = [Current, Invoices, Mcp];

struct Fixture {
    state: Arc<ApiState>,
    app: Router,
    host: Arc<SqliteLifecycleHost>,
    queries: Arc<Observed>,
    _dir: tempfile::TempDir,
}
impl Fixture {
    async fn new(edit: impl FnOnce(&mut Vec<Placement>)) -> Result<Self, Error> {
        let mut state = ApiState::new(Default::default(), Default::default());
        let (dir, host) = sibling_host::configure(&mut state).await?;
        let mut placements =
            serde_json::from_str(include_str!("fixtures/sibling/placements.json"))?;
        edit(&mut placements);
        state
            .configure_sibling_sqlite(host.clone(), placements)
            .await?;
        state.set_clock_override_epoch_secs(Some(NOW));
        state.set_policy_epoch(&OrgId::parse(ORG)?, 42);
        for (kid, seed) in [("old", 7), ("new", 8)] {
            state.sibling_verifying_keys.insert(
                kid.into(),
                SigningKey::from_bytes(&[seed; 32]).verifying_key(),
            );
        }
        let queries = Arc::new(Observed::default());
        state.semantic_query = queries.clone();
        let state = Arc::new(state);
        Ok(Self {
            app: build_router(state.clone()),
            state,
            host,
            queries,
            _dir: dir,
        })
    }

    async fn check(&self, route: Route, token: &str, expect: Outcome) -> Result<(), Error> {
        let before = self.queries.0.lock().map_err(|_| "query lock")?.len();
        let (request, body) = match route {
            Current => (Request::get("/api/v1/org/current"), Body::empty()),
            Invoices => (Request::get(DEAL), Body::empty()),
            Write => (
                Request::post(DEAL).header("Idempotency-Key", "direction-check"),
                Body::from(canonicalize_jcs_bytes(&json!({"directionId":DIR}))?),
            ),
            Mcp => (
                Request::post("/mcp/v1")
                    .header("MCP-Protocol-Version", "2026-07-28")
                    .header("Mcp-Method", "tools/list")
                    .header("Mcp-Name", "-"),
                Body::from(canonicalize_jcs_bytes(
                    &json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}),
                )?),
            ),
        };
        let request = if token.is_empty() {
            request
        } else {
            request.header("X-Sibling-Token", token)
        };
        let response = self
            .app
            .clone()
            .oneshot(
                request
                    .header("Content-Type", "application/json")
                    .body(body)?,
            )
            .await?;
        let (parts, body) = response.into_parts();
        let value: Value = serde_json::from_slice(&to_bytes(body, 262144).await?)?;
        assert_eq!(parts.status.as_u16(), expect.0, "{route:?} {value}");
        if expect != OK {
            assert_eq!(value["code"], expect.1, "{route:?} {value}");
            if expect == STALE {
                assert_eq!(parts.headers["X-Axioma-Current-Policy-Epoch"], "42");
            }
        } else {
            match route {
                Invoices => assert_eq!(value["data"]["invoices"], json!([])),
                Mcp => {
                    assert_eq!(value["id"], 1);
                    let tools = value["result"]["tools"]
                        .as_array()
                        .ok_or("missing MCP result")?;
                    assert!(
                        tools.iter().any(
                            |t| t["name"] == "aifina_federation_list_counterparty_acts_and_upd"
                        )
                    );
                }
                Current => assert_eq!(value["data"], Value::Null),
                Write => unreachable!(),
            }
        }
        assert_eq!(
            self.queries.0.lock().map_err(|_| "query lock")?.len(),
            before + usize::from(matches!(route, Current) && expect == OK)
        );
        Ok(())
    }

    async fn counts(&self, claims: i64) -> Result<(), Error> {
        let tx = self.host.begin_immediate_write().await?;
        let rows: (i64, i64, i64, i64) = tx.conn()?.query_row(
            "SELECT (SELECT count(*) FROM auth_jti_seen),(SELECT count(*) FROM cmd_receipt),
             (SELECT count(*) FROM doc_primary_header),(SELECT count(*) FROM sync_outbox)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        assert_eq!(rows, (claims, 0, 0, 0));
        Ok(())
    }
}

#[tokio::test]
async fn each_transport_consumes_one_launch_and_checks_local_policy() -> Result<(), Error> {
    let f = Fixture::new(|_| {}).await?;
    let local =
        json!({"account_id":"ten_01J00000000000000000000001","company_id":ORG,"subject_id":USER});
    let expect = [
        (false, json!({}), OK),
        (false, json!({"aifina_policy_epoch":42}), OK),
        (false, json!({"target_policy_epoch":42}), OK),
        (false, json!({"aifina_epoch_min":42}), OK),
        (false, json!({"target_epoch_min":41}), OK),
        (true, json!({"aifina_policy_epoch":42}), OK),
        (true, json!({"target_policy_epoch":41}), STALE),
        (true, json!({"target_epoch_min":42}), INVALID),
        (true, json!({}), INVALID),
        (false, json!({"aifina_policy_epoch":43}), STALE),
        (false, json!({"target_epoch_min":43}), STALE),
        (
            false,
            json!({"aifina_policy_epoch":42,"target_epoch_min":41}),
            INVALID,
        ),
        (
            false,
            json!({"target_policy_epoch":42,"aifina_epoch_min":41}),
            INVALID,
        ),
        (
            false,
            json!({"target_policy_epoch":42,"aifina_policy_epoch":42}),
            INVALID,
        ),
        (
            false,
            json!({"aifina_epoch_min":41,"target_epoch_min":43}),
            INVALID,
        ),
        (false, json!({"target_policy_epoch":null}), INVALID),
        (false, json!({"aifina_epoch_min":"42"}), INVALID),
        (false, json!({"subject_id":USER}), INVALID),
        (false, json!({"iss":"urn:other"}), INVALID),
        (false, json!({"aud":"urn:other"}), INVALID),
        (
            false,
            json!({"company_id":"01963a80-7c10-7000-8000-000000000001"}),
            DENIED,
        ),
        (
            false,
            json!({"account_id":"01963a80-7c10-7000-8000-000000000007"}),
            DENIED,
        ),
        (false, json!({"actor_kind":"service"}), DENIED),
        (
            false,
            json!({"active_role_id":"unassigned","target_epoch_min":43}),
            DENIED,
        ),
    ];
    for route in READS {
        for (i, (legacy, fields, outcome)) in expect.iter().enumerate() {
            let mut c = claims(&format!("{route:?}-{i}"), NOW);
            let map = c.as_object_mut().unwrap();
            if *legacy {
                map.extend(local.as_object().unwrap().to_owned());
            }
            map.extend(fields.as_object().unwrap().to_owned());
            let token = sign("old", 7, &c)?;
            f.check(route, &token, *outcome).await?;
            if *outcome == OK {
                f.check(route, &token, REPLAY).await?;
            }
        }
    }
    f.counts(18).await
}

#[tokio::test]
async fn signature_and_clock_boundaries_precede_grants() -> Result<(), Error> {
    let f = Fixture::new(|_| {}).await?;
    const EXPECT: [(i64, i64, Outcome); 10] = [
        (1, -6, INVALID),
        (1, -5, OK),
        (1, 6, OK),
        (1, 7, INVALID),
        (45, -6, INVALID),
        (45, -5, OK),
        (45, 50, OK),
        (45, 51, INVALID),
        (0, 0, INVALID),
        (46, 0, INVALID),
    ];
    for route in READS {
        for (ttl, age, outcome) in EXPECT {
            let mut c = claims(&format!("{route:?}-{ttl}-{age}"), NOW - age);
            c["exp"] = json!(NOW - age + ttl);
            f.check(route, &sign("new", 8, &c)?, outcome).await?;
        }
        for (kid, seed) in [("unknown", 8), ("old", 8)] {
            let mut c = claims(&format!("{route:?}-{kid}"), NOW);
            c["target_epoch_min"] = json!(43);
            f.check(route, &sign(kid, seed, &c)?, INVALID).await?;
        }
    }
    f.counts(12).await
}

#[tokio::test]
async fn missing_duplicate_and_stale_principals_never_dispatch() -> Result<(), Error> {
    for case in ["missing", "duplicate", "staff"] {
        let f = Fixture::new(|placements| {
            let grants = &mut placements[0].principals;
            match case {
                "missing" => grants.clear(),
                "duplicate" => grants.extend_from_within(..),
                _ => {}
            }
        })
        .await?;
        if case == "staff" {
            assert_eq!(
                f.state
                    .bump_staff_epoch(&aifina_core::ActorId::parse(USER)?),
                2
            );
        }
        for route in [Current, Invoices, Mcp, Write] {
            let c = claims(&format!("{case}-{route:?}"), NOW);
            f.check(route, &sign("new", 8, &c)?, DENIED).await?;
        }
        f.counts(0).await?;
    }
    Ok(())
}

#[tokio::test]
async fn role_revocation_and_expiry_invalidate_cached_session_rights() -> Result<(), Error> {
    let f = Fixture::new(|_| {}).await?;
    let org = OrgId::parse(ORG)?;
    f.check(Current, &sign("old", 7, &claims("warm", NOW))?, OK)
        .await?;
    f.state.authz.with_lock(|s| {
        s.registry
            .revoke_user_role(&org, USER, "builtin.chief_accountant");
        Ok(())
    })?;
    for route in [Current, Invoices, Mcp, Write] {
        let c = claims(&format!("revoked-{route:?}"), NOW);
        f.check(route, &sign("new", 8, &c)?, REVOKED).await?;
    }
    f.counts(1).await?;
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: "limited".into(),
            org_id: org,
            user_id: USER.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: NOW,
            valid_to_secs: Some(NOW + 1),
            granted_by: "owner".into(),
            grant_reason: "temporary".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    f.check(Current, &sign("new", 8, &claims("limited", NOW))?, OK)
        .await?;
    f.state.set_clock_override_epoch_secs(Some(NOW + 1));
    for route in [Current, Invoices, Mcp, Write] {
        let c = claims(&format!("expired-{route:?}"), NOW);
        f.check(route, &sign("new", 8, &c)?, REVOKED).await?;
    }
    f.counts(2).await
}

#[tokio::test]
async fn signed_direction_cannot_expand_local_visibility() -> Result<(), Error> {
    let f = Fixture::new(|_| {}).await?;
    f.state.authz.with_lock(|s| {
        s.direction_scopes.insert(
            (ORG.into(), USER.into()),
            vec!["dir_00000000000000000000000007".into()],
        );
        Ok(())
    })?;
    f.check(Write, "", (401, "aifina.auth.unauthenticated"))
        .await?;
    for (route, outcome) in [(Current, OK), (Write, (404, "aifina.resource.not_found"))] {
        let mut c = claims(&format!("scope-{route:?}"), NOW);
        c["visible_direction_ids"] = json!("*");
        c["directionId"] = json!(DIR);
        f.check(route, &sign("old", 7, &c)?, outcome).await?;
    }
    assert_eq!(
        *f.queries.0.lock().unwrap(),
        ["dir_00000000000000000000000007"]
    );
    f.counts(2).await
}

#[tokio::test]
async fn ambiguous_external_system_pair_and_cross_account_or_role_selection_fail_closed()
-> Result<(), Error> {
    // 1. Same (account_id, company_id) registered under a different external_system is rejected at config time.
    let mut state = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut state).await?;
    let mut placements: Vec<Placement> =
        serde_json::from_str(include_str!("fixtures/sibling/placements.json"))?;
    let mut duplicate_source = placements[0].clone();
    duplicate_source.external_system = "EXT_OTHER".into();
    placements.push(duplicate_source);
    let err = state
        .configure_sibling_sqlite(host, placements)
        .await
        .expect_err("duplicate (account_id, company_id) across external systems must fail");
    assert_eq!(err.status, 503);

    // 2. Two distinct accounts (U vs V) with the same company_id: U matches only U's placement; V is denied.
    let f = Fixture::new(|_| {}).await?;
    let mut cross_account = claims("cross-account-v", NOW);
    cross_account["account_id"] = json!("01963a80-7c10-7000-8000-999999999999");
    f.check(Current, &sign("new", 8, &cross_account)?, DENIED)
        .await?;
    f.counts(0).await?;

    // 3. Same actor with two distinct roles: matching explicit role succeeds, unassigned role denied, no cross-contamination.
    let f_roles = Fixture::new(|placements| {
        let mut second_role = placements[0].principals[0].clone();
        second_role.role = "role_auditor".into();
        second_role.persona = "auditor".into();
        placements[0].principals.push(second_role);
    })
    .await?;
    let mut wrong_role = claims("role-missing", NOW);
    wrong_role["active_role_id"] = json!("role_unknown");
    f_roles
        .check(Current, &sign("new", 8, &wrong_role)?, DENIED)
        .await?;
    let explicit_ok = claims("role-explicit", NOW);
    f_roles
        .check(Current, &sign("new", 8, &explicit_ok)?, OK)
        .await?;
    f_roles.counts(1).await
}

#[tokio::test]
async fn aborted_admission_and_subsequent_org_b_stay_clean() -> Result<(), Error> {
    let f = Fixture::new(|_| {}).await?;
    let org_b = OrgId::parse("org_01J0000000000000000000000B")?;
    f.state.set_policy_epoch(&org_b, 42);
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: "sibling-org-b".into(),
            org_id: org_b,
            user_id: USER.into(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "sibling".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;

    // Stale policy epoch on A is rejected before JTI claim (0 effects).
    let mut stale_a = claims("stale-a", NOW);
    stale_a["aifina_policy_epoch"] = json!(41);
    f.check(Invoices, &sign("new", 8, &stale_a)?, STALE).await?;
    f.counts(0).await?;

    // Fresh request for A with valid epoch succeeds and consumes exactly 1 JTI.
    let ok_a = claims("fresh-a", NOW);
    f.check(Current, &sign("new", 8, &ok_a)?, OK).await?;
    f.counts(1).await?;

    // Replay of A's token after admission fails with 401 and leaves no extra side effects.
    f.check(Current, &sign("new", 8, &ok_a)?, REPLAY).await?;
    f.counts(1).await?;

    // Unlinked company B fails closed cleanly without leaking A's context.
    let mut unlinked_b = claims("unlinked-b", NOW);
    unlinked_b["company_id"] = json!("01963a80-7c10-7000-8000-000000000001");
    f.check(Current, &sign("new", 8, &unlinked_b)?, DENIED)
        .await?;
    f.counts(1).await
}

#[tokio::test]
async fn f1_delegated_read_verifies_binding_grant_both_policies_and_rollback() -> Result<(), Error>
{
    let f = Fixture::new(|_| {}).await?;
    let org = OrgId::parse(ORG)?;
    let actor = aifina_core::ActorId::parse(USER)?;
    f.state.set_policy_epoch(&org, 7);
    let account_id = "01963a80-7c10-7000-8000-112233445566";
    let company_id = "01963a80-7c10-7000-8000-aabbccddeeff";
    f.state.set_sibling_policy_epoch(account_id, company_id, 4);

    let grant = DelegatedReadGrant {
        account_id: account_id.into(),
        company_id: company_id.into(),
        actor_id: actor.clone(),
        active_role_id: "role_chief_accountant".into(),
        mapping_version: 3,
        assignment_epoch: 7,
        seat_allocation_id: "seat_s6".into(),
        seat_epoch: 6,
        sibling_policy_epoch: 4,
        expires_at_secs: NOW + 900,
        revoked: false,
    };
    f.state.upsert_delegated_read_grant(grant.clone());

    let make_f1 = |jti: &str, c_epoch: u64, p_epoch: u64, target: &str| {
        let mut c = claims(jti, NOW);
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
    };

    // 1. Default-disabled F1 profile fails closed with 503 (0 JTI, 0 writes).
    let tok_disabled = sign("old", 7, &make_f1("f1-disabled", 4, 7, DEAL))?;
    f.check(
        Invoices,
        &tok_disabled,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    f.counts(0).await?;

    // 2. Enable F1 profile: fresh bound GET succeeds once; replay is rejected with 401.
    f.state.set_f1_delegated_read_enabled(true);
    let tok_ok = sign("old", 7, &make_f1("f1-ok-1", 4, 7, DEAL))?;
    f.check(Invoices, &tok_ok, OK).await?;
    f.check(Invoices, &tok_ok, REPLAY).await?;
    f.counts(1).await?;

    // 3. F1 token cannot invoke accounting writes (POST create) or /mcp/v1 or /api/v1/org/current (0 JTI claimed).
    let mut write_c = make_f1("f1-write", 4, 7, DEAL);
    write_c["request_binding"]["method"] = json!("POST");
    write_c["request_binding"]["body_sha256"] = json!(body_sha256_hex(&canonicalize_jcs_bytes(
        &json!({"directionId":DIR})
    )?));
    f.check(Write, &sign("old", 7, &write_c)?, DENIED).await?;
    f.check(
        Mcp,
        &sign("old", 7, &make_f1("f1-mcp", 4, 7, "/mcp/v1"))?,
        DENIED,
    )
    .await?;
    f.check(
        Current,
        &sign(
            "old",
            7,
            &make_f1("f1-current", 4, 7, "/api/v1/org/current"),
        )?,
        DENIED,
    )
    .await?;
    f.counts(1).await?;

    // 4. Target mismatch fails closed before JTI claim.
    let bad_target = make_f1(
        "f1-bad-target",
        4,
        7,
        "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000db/invoices",
    );
    f.check(Invoices, &sign("old", 7, &bad_target)?, DENIED)
        .await?;
    f.counts(1).await?;

    // 5. Z259 dual-policy: p7 -> p8 only (409), then c4 -> c5 only (409), then resolver outage (503).
    f.state.set_policy_epoch(&org, 8);
    let stale_p = sign("old", 7, &make_f1("f1-stale-p7", 4, 7, DEAL))?;
    let resp = f
        .app
        .clone()
        .oneshot(
            Request::get(DEAL)
                .header("X-Axioma-Sibling-Token", stale_p)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), 409);
    assert_eq!(resp.headers()["X-Axioma-Current-Policy-Epoch"], "8");
    f.counts(1).await?;

    f.state.set_policy_epoch(&org, 7);
    f.state.set_sibling_policy_epoch(account_id, company_id, 5);
    let mut g_c5 = grant.clone();
    g_c5.sibling_policy_epoch = 5;
    f.state.upsert_delegated_read_grant(g_c5);
    let stale_c = sign("old", 7, &make_f1("f1-stale-c4", 4, 7, DEAL))?;
    let resp = f
        .app
        .clone()
        .oneshot(
            Request::get(DEAL)
                .header("X-Axioma-Sibling-Token", stale_c)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), 409);
    f.counts(1).await?;

    // Resolver outage -> 503.
    f.state.set_sibling_resolver_available(false);
    f.check(
        Invoices,
        &sign("old", 7, &make_f1("f1-resolver-down", 5, 7, DEAL))?,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    f.state.set_sibling_resolver_available(true);
    f.counts(1).await?;

    // 6. C14 grant revocation + key rotation/revocation -> old key rejected (401), new key with restored grant succeeds (200).
    f.state
        .revoke_delegated_read_grant(account_id, company_id, &actor, "role_chief_accountant");
    f.check(
        Invoices,
        &sign("old", 7, &make_f1("f1-revoked-grant", 5, 7, DEAL))?,
        DENIED,
    )
    .await?;
    f.counts(1).await?;

    f.state.set_policy_epoch(&org, 8);
    let mut g_restored = grant.clone();
    g_restored.sibling_policy_epoch = 5;
    f.state.upsert_delegated_read_grant(g_restored);
    f.state
        .rotate_sibling_verifying_key("rot-2", SigningKey::from_bytes(&[9; 32]).verifying_key());
    f.state.revoke_sibling_verifying_key("old");
    f.check(
        Invoices,
        &sign("old", 7, &make_f1("f1-old-key", 5, 8, DEAL))?,
        INVALID,
    )
    .await?;
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-new-key", 5, 8, DEAL))?,
        OK,
    )
    .await?;
    f.counts(2).await?;

    // 7. C15C-B1 unknown policy versions fail closed with 503/401 (0 JTI claimed).
    f.state.clear_sibling_policy_epoch(account_id, company_id);
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-unknown-c-cleared", 5, 8, DEAL))?,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    f.state.set_sibling_policy_epoch(account_id, company_id, 0);
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-unknown-c-zero", 5, 8, DEAL))?,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    f.state.set_sibling_policy_epoch(account_id, company_id, 5);
    let mut g_zero_c = grant.clone();
    g_zero_c.sibling_policy_epoch = 0;
    f.state.upsert_delegated_read_grant(g_zero_c);
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-grant-zero-c", 5, 8, DEAL))?,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    let mut g_c5_live = grant.clone();
    g_c5_live.sibling_policy_epoch = 5;
    f.state.upsert_delegated_read_grant(g_c5_live.clone());

    f.state.clear_policy_epoch(&org);
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-unknown-p-cleared", 5, 1, DEAL))?,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    f.state.set_policy_epoch(&org, 0);
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-unknown-p-zero", 5, 8, DEAL))?,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    f.state.set_policy_epoch(&org, 8);
    f.counts(2).await?;

    // 8. C15C-B3 C14 grant boundaries (T-1 allowed vs T/T+1 denied, mapping/assignment/seat mismatch, missing grant, invalid binding).
    let mut g_exp = g_c5_live.clone();
    g_exp.expires_at_secs = NOW + 1; // now == T - 1 -> allowed
    f.state.upsert_delegated_read_grant(g_exp.clone());
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-exp-t-minus-1", 5, 8, DEAL))?,
        OK,
    )
    .await?;
    f.counts(3).await?;

    g_exp.expires_at_secs = NOW; // now == T -> denied
    f.state.upsert_delegated_read_grant(g_exp.clone());
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-exp-at-t", 5, 8, DEAL))?,
        DENIED,
    )
    .await?;
    g_exp.expires_at_secs = NOW - 1; // now > T -> denied
    f.state.upsert_delegated_read_grant(g_exp);
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-exp-past-t", 5, 8, DEAL))?,
        DENIED,
    )
    .await?;
    f.state.upsert_delegated_read_grant(g_c5_live.clone());

    let mut bad_mapping = make_f1("f1-bad-mapping", 5, 8, DEAL);
    bad_mapping["request_binding"]["mapping_version"] = json!(4);
    let mut bad_assignment = make_f1("f1-bad-assignment", 5, 8, DEAL);
    bad_assignment["request_binding"]["assignment_epoch"] = json!(8);
    let mut bad_seat_id = make_f1("f1-bad-seat-id", 5, 8, DEAL);
    bad_seat_id["request_binding"]["seat_allocation_id"] = json!("seat_s9");
    let mut bad_seat_epoch = make_f1("f1-bad-seat-epoch", 5, 8, DEAL);
    bad_seat_epoch["request_binding"]["seat_epoch"] = json!(7);
    for case in [bad_mapping, bad_assignment, bad_seat_id, bad_seat_epoch] {
        f.check(Invoices, &sign("rot-2", 9, &case)?, DENIED).await?;
    }

    // Missing grant for an otherwise valid actor/role fails closed with 403 (0 JTI).
    let mut missing_grant = make_f1("f1-missing-grant", 5, 8, DEAL);
    missing_grant["active_role_id"] = json!("role_org_admin");
    f.check(Invoices, &sign("rot-2", 9, &missing_grant)?, DENIED)
        .await?;

    // Invalid request_binding fails closed at router boundary with 401 (0 JTI).
    let mut bad_profile = make_f1("f1-bad-profile", 5, 8, DEAL);
    bad_profile["request_binding"]["profile"] = json!("wrong_profile");
    let mut null_binding = make_f1("f1-null-binding", 5, 8, DEAL);
    null_binding["request_binding"] = json!(null);
    for case in [bad_profile, null_binding] {
        f.check(Invoices, &sign("rot-2", 9, &case)?, INVALID)
            .await?;
    }
    f.counts(3).await?;

    // 9. Strict F1 mode rejects legacy tokens without request_binding; rollback disables F1 while preserving legacy path.
    f.state.set_f1_require_request_binding(true);
    let mut legacy_c = claims("legacy-blocked-in-strict", NOW);
    legacy_c["sibling_policy_epoch"] = json!(5);
    legacy_c["aifina_policy_epoch"] = json!(8);
    f.check(Invoices, &sign("rot-2", 9, &legacy_c)?, DENIED)
        .await?;
    f.state.set_f1_require_request_binding(false);
    f.state.set_f1_delegated_read_enabled(false);
    f.check(
        Invoices,
        &sign("rot-2", 9, &make_f1("f1-after-rollback", 5, 8, DEAL))?,
        (503, "axioma.infra.upstream_unavailable"),
    )
    .await?;
    f.check(Invoices, &sign("rot-2", 9, &legacy_c)?, OK).await?;
    f.counts(4).await
}

#[path = "sibling_admission/history.rs"]
mod history;
