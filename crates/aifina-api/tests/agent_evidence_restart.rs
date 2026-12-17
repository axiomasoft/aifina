//! Durable MCP reports through authenticated HTTP, a routed PG19 bus and immutable custody.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_api::authz_runtime::AuthzRuntime;
use aifina_core::{TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_store_pg::{PgPool, metadata_database as database, with_pg_custody_context};
use aifina_testkit::TestPg19;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;
#[path = "support/agent_evidence.rs"]
mod evidence;
#[path = "support/authenticated_http.rs"]
mod http;
#[expect(
    dead_code,
    reason = "Use the named upgraded database for runtime access"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "agent_evidence_restart/storage.rs"]
mod storage;
use evidence::*;
use storage::observe;

const DB: &str = "agent_evidence";
const UPGRADED: &str = "evidence_history";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const KEY: &str = "assistant-export-2026-03";

async fn host(
    pg: &TestPg19,
    c: &TenantCtx,
    root: &std::path::Path,
) -> Check<(PgPool, Router, AuthzRuntime)> {
    let mut authz = None;
    let (pool, app) = http::open_http_host(
        pg,
        UPGRADED,
        c,
        |pool, cs| journal_host::placement_in(pool, cs, UPGRADED),
        |bus, _| Ok(bus),
        &[("session", "chief_accountant")],
        |state| {
            authz = Some(state.authz.clone());
            assert!(
                state
                    .pii_vault
                    .configure_persistent_keyring(root.join("keys.json"), &root.join("data"))
                    .is_ok()
            );
        },
    )
    .await?;
    Ok((pool, app, authz.ok_or("no PDP")?))
}

async fn rpc(app: &Router, req: Value, status: u16) -> Check<String> {
    let params = &req["params"];
    let key = if req["id"] == 12 {
        KEY.to_owned()
    } else {
        format!("assistant-request-{}", req["id"])
    };
    let request = Request::post("/mcp/v1")
        .header("Authorization", "Bearer session")
        .header("Content-Type", "application/json")
        .header("Mcp-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", req["method"].as_str().ok_or("method")?)
        .header(
            "Mcp-Name",
            params["name"]
                .as_str()
                .or(params["uri"].as_str())
                .ok_or("MCP target")?,
        )
        .header("Idempotency-Key", key)
        .body(Body::from(canonicalize_jcs_bytes(&req)?))?;
    let (parts, body) = app.clone().oneshot(request).await?.into_parts();
    let raw = String::from_utf8(body.collect().await?.to_bytes().to_vec())?;
    assert_eq!(parts.status.as_u16(), status, "{raw}");
    let mime = if status >= 400 {
        "application/problem+json; charset=utf-8"
    } else {
        "application/json; charset=utf-8"
    };
    assert_eq!(parts.headers["content-type"], mime);
    Ok(raw)
}

async fn exercise(
    pg: &TestPg19,
    admin: &PgPool,
    contexts: &[&TenantCtx],
    root: &std::path::Path,
) -> Check {
    let c = contexts[0];
    let org = c.org_id.as_str();
    let (pool, app, _) = host(pg, c, root).await?;
    let bus = pg_session::SessionBus::new(
        aifina_store_pg::PgCommandBus::new(
            journal_host::placement_in(&pool, contexts, UPGRADED),
            Arc::new(aifina_store_pg::PerOrgTokenBucket::new()),
        ),
        journal_host::placement_in(&pool, contexts, UPGRADED),
    )?;
    for (size, status, code) in ARGUMENT_LIMITS {
        error(&rpc(&app, malformed(size)?, status).await?, status, code)?;
    }
    let prologue = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    let mut tx = aifina_store_pg::begin_write_tx(&pool, &prologue).await?;
    for sql in ACCOUNTS {
        assert_eq!(
            sqlx::query(sql)
                .bind(org)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1600
        );
    }
    tx.commit().await?;
    post(&bus, c, "before").await?;
    assert_eq!(rpc(&app, preview(11), 200).await?, REPLY);
    let before = observe(admin, org, 1).await?;
    let mut tx = aifina_store_pg::begin_write_tx(&pool, &prologue).await?;
    assert_eq!(
        sqlx::query(CLOSE)
            .bind(org)
            .execute(tx.conn())
            .await?
            .rows_affected(),
        1
    );
    tx.commit().await?;
    sqlx::raw_sql("CREATE FUNCTION stop_append() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'stop evidence append'; END $$;
        CREATE TRIGGER stop_append BEFORE INSERT ON agt_events FOR EACH ROW EXECUTE FUNCTION stop_append()").execute(admin).await?;
    let failure = rpc(&app, export("2026-03"), 503).await?;
    error(&failure, 503, "axioma.infra.upstream_unavailable")?;
    assert_eq!(observe(admin, org, 1).await?, before);
    let pending: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM cllm_metering_records WHERE org_id=$1 AND state='intent'),
        (SELECT count(*) FROM custody_blob WHERE org_id=$1)",
    )
    .bind(org)
    .fetch_one(admin)
    .await?;
    assert_eq!(pending, (1, 1));
    // Also fail the terminal receipt update, after the event and outbox have been staged.
    sqlx::raw_sql(
        "DROP TRIGGER stop_append ON agt_events;
        CREATE TRIGGER stop_completion BEFORE UPDATE ON cmd_receipt FOR EACH ROW
        WHEN (NEW.command_type='agent.record_tool_result' AND NEW.status='COMPLETED')
        EXECUTE FUNCTION stop_append()",
    )
    .execute(admin)
    .await?;
    let late = rpc(&app, export("2026-03"), 503).await?;
    error(&late, 503, "axioma.infra.upstream_unavailable")?;
    assert_eq!(observe(admin, org, 1).await?, before);
    sqlx::raw_sql("DROP TRIGGER stop_completion ON cmd_receipt; DROP FUNCTION stop_append()")
        .execute(admin)
        .await?;
    // Two independent pools, session dictionaries and routers compete for the same receipt.
    let (second, peer, _) = host(pg, c, root).await?;
    let winner = duplicate(async |replica| {
        let router = if replica { &peer } else { &app };
        rpc(router, export("2026-03"), 200).await
    })
    .await?;
    let uri = link(&winner)?;
    let raw = rpc(&app, resource(&uri), 200).await?;
    let claim_before = claim(&raw, &uri)?;
    let committed = observe(admin, org, 2).await?;
    assert_ne!(before, committed);
    storage::isolation(&pool, contexts).await?;
    post(&bus, c, "after").await?;
    drop((app, peer, bus));
    pool.close().await;
    second.close().await;

    let (pool, app, authz) = host(pg, c, root).await?;
    let report_reads = async || {
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM authz_read_audit WHERE org_id=$1 AND resource_type='analytics' AND channel='semantic_query'").bind(org).fetch_one(admin).await
    };
    let reads_before = report_reads().await?;
    assert!(reads_before >= 4);
    assert_eq!(rpc(&app, preview(11), 200).await?, REPLY);
    error(
        &rpc(&app, preview(15), 422).await?,
        422,
        "aifina.analytics.invalid_report",
    )?;
    assert_eq!(rpc(&app, export("2026-03"), 200).await?, winner);
    assert_eq!(rpc(&app, resource(&uri), 200).await?, raw);
    let (status, _, response) = http::http_post_as(
        &app,
        "session",
        "/api/v1/assistant/report",
        KEY,
        &export("2026-04")["params"],
    )
    .await?;
    assert_eq!(status, 409, "{response:?}");
    error(
        std::str::from_utf8(&response)?,
        409,
        "aifina.idempotency.payload_mismatch",
    )?;

    assert_eq!(report_reads().await?, reads_before);
    let router = journal_host::placement_in(&pool, contexts, UPGRADED);
    let q = aifina_store_pg::PgSemanticQuery::new(router.clone());
    projection(&q, c, &uri, &claim_before, "aifina.auth.permission_denied").await?;
    let custody = aifina_store_pg::PgFileCustody::new(
        router,
        Arc::new(aifina_store_pg::PerOrgTokenBucket::new()),
    );
    let blob = CustodyBlobRef(claim_before["uri"].as_str().ok_or("vault URI")?.into());
    let bytes = with_pg_custody_context(
        c.clone(),
        false,
        custody.get_blob_stream(&c.org_id, &blob, None, None),
    )
    .await?;
    workbook(&claim_before, &bytes)?;
    for &other in &contexts[1..] {
        let (p, foreign_app, _) = host(pg, other, root).await?;
        for req in [resource(&uri), foreign(&blob.0)] {
            let problem = error(
                &rpc(&foreign_app, req, 403).await?,
                403,
                "aifina.auth.permission_denied",
            )?;
            assert_eq!(problem["detail"], "ERR_VAULT_CROSS_TENANT_FORBIDDEN");
        }
        p.close().await;
    }
    authz.with_lock(|s| {
        Ok(s.registry
            .revoke_user_role(&c.org_id, c.actor_id.as_str(), "builtin.chief_accountant"))
    })?;
    for req in [export("2026-03"), export("invalid"), resource(&uri)] {
        error(
            &rpc(&app, req, 403).await?,
            403,
            "aifina.auth.permission_denied",
        )?;
    }
    assert_eq!(observe(admin, org, 2).await?, committed);
    pool.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_reports_survive_upgrade_abort_and_reopen() -> Check {
    let pg = PG
        .get_or_init(|| TestPg19::start("evidence", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = journal_host::ctx();
    let sibling = TenantCtx {
        org_id: aifina_core::OrgId::generate(),
        ..c.clone()
    };
    let other = TenantCtx {
        tenant_id: aifina_core::TenantId::generate(),
        org_id: aifina_core::OrgId::generate(),
        ..c.clone()
    };
    let contexts = [&c, &sibling, &other];
    let admin = storage::upgrade(pg, &contexts).await?;
    let root = tempfile::tempdir()?;
    exercise(pg, &admin, &contexts, root.path()).await?;
    admin.close().await;
    Ok(())
}

#[test]
fn escaped_jcs_limits_include_utf8_and_string_delimiters() -> Check {
    use aifina_api::mcp::pagination::{JcsBudget, PageError};
    for (budget, limit) in [
        (JcsBudget::Arguments, 262_144),
        (JcsBudget::Result, 1_048_576),
        (JcsBudget::Event, 2_097_152),
    ] {
        for size in [limit - 1, limit, limit + 1] {
            let input = format!("é\"\\\n{}", "x".repeat(size - 10));
            let result = budget.encode(&input);
            if size > limit {
                assert!(matches!(result, Err(PageError::TooLarge(n)) if n==limit));
            } else {
                let wire = result?;
                assert_eq!(wire.len(), size);
                assert!(wire.starts_with("\"é\\\"\\\\\\n".as_bytes()));
                assert_eq!(wire.last(), Some(&b'"'));
            }
        }
    }
    Ok(())
}

#[test]
fn listing_resumes_at_every_authorized_descriptor_once() -> Check {
    use aifina_api::mcp::pagination::SafePageBuilder;
    let builder = SafePageBuilder::new(&[8; 32], b"session:reports")?;
    let description = "é\"\n".repeat(55);
    let descriptors: Vec<_> = (0..10000)
        .rev()
        .map(|n| (format!("report_{n:04}"), &description))
        .collect();
    let mut cursor = None;
    let mut next = 0;
    let mut pages = 0;
    loop {
        let page = builder.build(&descriptors, |t| &t.0, cursor.as_deref())?;
        assert!(canonicalize_jcs_bytes(&page)?.len() <= 786_432);
        assert!(!page.tools.is_empty());
        for (name, _) in page.tools {
            assert_eq!(name, &format!("report_{next:04}"));
            next += 1;
        }
        pages += 1;
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(next, 10000);
    assert_eq!(pages, 5);
    Ok(())
}
