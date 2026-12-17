//! Verified finance sessions and leased approval responses through Axum.
use super::*;
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ports::HumanActorProof;
use authenticated_http::{http_post_as, open_http_host};
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

tokio::task_local! {
    pub(super) static APPROVAL_FAULT: PgPreCommitGuard;
}

// AuthzCommandBus scopes its own guard over TX2, shadowing the HTTP caller's guard.
// Run the real authorization check first, then inject the same fault inside that scope.
struct ApprovalBus(aifina_store_pg::PgCommandBus);

impl CommandBus for ApprovalBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let dispatch = self.0.dispatch(ctx, cmd);
        let Ok(fault) = APPROVAL_FAULT.try_with(Arc::clone) else {
            return dispatch;
        };
        let Some(authorize) = aifina_store_pg::current_pg_pre_commit_guard() else {
            return dispatch;
        };
        let guard: PgPreCommitGuard = Arc::new(move || {
            let check = authorize();
            let fault = Arc::clone(&fault);
            Box::pin(async move {
                let mut locks = check.await?;
                locks.extend(fault().await?);
                Ok(locks)
            })
        });
        Box::pin(with_pg_pre_commit_guard(guard, dispatch))
    }
}

type Grants = std::collections::HashMap<String, axum::http::HeaderValue>;

pub(super) async fn seats(pool: &PgPool, c: &TenantCtx) -> Check<Grants> {
    let mut headers = Grants::new();
    for n in 1..=HELD {
        if n == AUDIT {
            continue;
        }
        let actor = TenantCtx {
            actor_id: auth(n).principal,
            session_id: aifina_core::SessionId::from_parts(9, 0, n),
            ..c.clone()
        };
        let grant = seat_client::connect(placement(pool, &[c]), &actor).await?;
        headers.insert(
            format!("Bearer user-{n}"),
            aifina_core::canonicalize_jcs_string(&grant)?.parse()?,
        );
    }
    Ok(headers)
}

pub(super) async fn host(pg: &TestPg19, c: &TenantCtx, grants: &Grants) -> Check<(PgPool, Router)> {
    let mut configured = Err("no session".to_owned());
    let host = open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, router| licensed_bus(bus, router).map(ApprovalBus),
        &[("finance", "cfo")],
        |state| {
            let setup = || -> Check {
                let session =
                    authenticated_http::jwt_harness::lookup(state, "finance").ok_or("finance")?;
                let grant = |n: u64, role: aifina_authz::PersonaId| -> Check<_> {
                    let mut s = session.clone();
                    s.actor_id = auth(n).principal;
                    s.session_id = aifina_core::SessionId::from_parts(9, 0, n);
                    s.active_role_id = role.as_str().into();
                    state.authz.grant_role(
                        UserRoleAssignment {
                            id: format!("finance-{n}"),
                            org_id: c.org_id.to_owned(),
                            user_id: s.actor_id.to_string(),
                            role_id: role.builtin_role_key().into(),
                            valid_from_secs: 0,
                            valid_to_secs: None,
                            granted_by: "owner".into(),
                            grant_reason: "treasury commitments".into(),
                        },
                        SodGovernanceMode::SoloFasttrack,
                    )?;
                    Ok(s)
                };
                // The authentication barrier derives sensitivity from live persona grants.
                let limited = grant(90, aifina_authz::PersonaId::BankTreasuryOperator)?;
                for (name, dir, sensitive, _) in READERS {
                    let mut s = if sensitive {
                        session.clone()
                    } else {
                        limited.clone()
                    };
                    s.visible_direction_ids = dir.into();
                    authenticated_http::jwt_harness::on(state).reg(name, s);
                }
                for n in 1..=HELD {
                    let s = if n == AUDIT {
                        session.clone()
                    } else {
                        grant(n, aifina_authz::PersonaId::Cfo)?
                    };
                    state.register_human_actor_proof(HumanActorProof {
                        actor_user_id: s.actor_id.to_owned(),
                        session_id: s.session_id.to_owned(),
                        proof_token: format!("proof-{n}"),
                        issued_at_epoch_seconds: jiff::Timestamp::now().as_second(),
                        max_age_seconds: 300,
                    });
                    authenticated_http::jwt_harness::on(state).reg(format!("user-{n}"), s);
                }
                state
                    .authz
                    .set_governance_mode(&c.org_id, SodGovernanceMode::SoloFasttrack);
                Ok(())
            };
            configured = setup().map_err(|e| e.to_string());
        },
    )
    .await?;
    configured?;
    let grants = Arc::new(grants.clone());
    let app = host.1.layer(axum::middleware::map_request(
        move |mut req: Request<Body>| {
            if let Some(seat) = req
                .headers()
                .get("authorization")
                .and_then(|h| h.to_str().ok())
                .and_then(|k| grants.get(k))
            {
                req.headers_mut().insert("x-seat-grant", seat.clone());
            }
            async move { req }
        },
    ));
    Ok((host.0, app))
}
pub(super) async fn submit(
    app: &Router,
    n: u64,
) -> Result<(axum::http::StatusCode, bool, axum::body::Bytes), String> {
    let mut body = json!({"humanProofToken":format!("proof-{n}")});
    if n == AUDIT {
        body["form"] = approve(n).body["form"].take();
    }
    let path = format!("/api/v1/treasury/requests/{}/approve", pay(n));
    http_post_as(
        app,
        &format!("user-{n}"),
        &path,
        &approve(n).idempotency,
        &body,
    )
    .await
}

pub(super) async fn post(
    app: &Router,
    n: u64,
    expected: u16,
    code: &str,
    replay: bool,
) -> Check<Value> {
    let (status, replayed, raw) = submit(app, n).await?;
    let result: Value = serde_json::from_slice(&raw)?;
    assert_eq!(status.as_u16(), expected, "{n}: {result}");
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&result)?);
    assert_eq!(replayed, replay, "{result}");
    if expected != 200 {
        assert_eq!(result["status"], expected);
        assert_eq!(result["code"], code, "{result}");
        assert_eq!(
            result["type"],
            match code {
                BEC => "urn:aifina:problem:bank:bec-account-quarantined",
                "axioma.infra.upstream_unavailable" =>
                    "urn:axioma:problem:infra:upstream-unavailable",
                "aifina.tax.storage_error" => "urn:axioma:problem:unknown:aifina:tax:storage_error",
                _ => return Err("unexpected failure".into()),
            },
            "{result}"
        );
    } else {
        assert_eq!(result["data"]["aggregateId"], pay(n));
    }
    Ok(result)
}
async fn get(app: &Router, who: &str, view: &str) -> Check<Value> {
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/treasury/{view}"))
                .header("Authorization", format!("Bearer {who}"))
                .body(Body::empty())?,
        )
        .await?;
    let status = response.status();
    let raw = response.into_body().collect().await?.to_bytes();
    let mut result: Value = serde_json::from_slice(&raw)?;
    assert_eq!(status, 200, "{result}");
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&result)?);
    Ok(result["data"].take())
}
pub(super) async fn binding(
    q: &PgSemanticQuery,
    c: &TenantCtx,
    n: u64,
) -> Result<Value, ProblemDetails> {
    q.execute(
        c,
        QueryRequest {
            view_key: BINDING.into(),
            filters: json!({"id":pay(n)}),
            limit: 1,
            cursor: None,
        },
    )
    .await
    .map(|p| p.data)
}
pub(super) async fn readers(
    pool: &PgPool,
    c: &TenantCtx,
    q: &PgSemanticQuery,
    app: &Router,
) -> Check {
    for (name, dir, sensitive, total) in READERS {
        let scoped = TenantCtx {
            visible_direction_ids: dir.into(),
            read_sensitive: sensitive,
            ..c.to_owned()
        };
        installation::visible(pool, &scoped, total).await?;
        views(
            &query(q, &scoped, LIMITS, json!({})).await?,
            &query(q, &scoped, CALENDAR, json!({})).await?,
            total,
        )?;
        views(
            &get(app, name, "bdds-limits").await?,
            &get(app, name, "calendar").await?,
            total,
        )?;
        for (n, visible) in [
            (1, dir != OTHER),
            (21, sensitive && dir != OTHER),
            (AUDIT, dir != MAIN),
        ] {
            let result = binding(q, &scoped, n).await;
            if visible {
                assert_eq!(result?["amount"], money(100));
            } else {
                denied(result, 403, DENIED)?;
            }
        }
    }
    Ok(())
}
