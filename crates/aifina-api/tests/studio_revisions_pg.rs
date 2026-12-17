//! Runtime-role Studio admission, durable upgrades and generation competition on PG19.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{ProblemDetails, SessionId, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PgPool, PgSemanticQuery, PgStoreError, TenantPrologueCtx, metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    with_pg_sandbox_mode, with_pg_tx_hook,
};
use aifina_testkit::{TestPg19, document_scenario::Call, studio_revisions_scenario::*};
use journal_host::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

const DB: &str = "studio_prior";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
fn pg() -> Res<&'static TestPg19> {
    Ok(PG
        .get_or_init(|| TestPg19::start("studio", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}
fn scope(ctx: &TenantCtx, sb: bool) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, sb)?)
}

struct Runtime {
    ctx: TenantCtx,
    pool: PgPool,
    bus: crate::pg_session::SessionBus,
    reads: PgSemanticQuery,
}
impl Runtime {
    async fn start(ctx: TenantCtx) -> Res<Self> {
        let (pool, bus, reads) = open(pg()?, &[&ctx]).await?;
        let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &[&ctx]))?;
        bus.grant(&ctx).await?;
        Ok(Self {
            ctx,
            pool,
            bus,
            reads,
        })
    }
    async fn fixture(&self, sql: &'static str) -> Res {
        let mut tx = begin_write_tx(&self.pool, &scope(&self.ctx, false)?).await?;
        assert_eq!(
            sqlx::query(sql)
                .bind(self.ctx.org_id.as_str())
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        tx.commit().await?;
        Ok(())
    }
}
impl Host for Runtime {
    async fn send(&self, sb: bool, c: Call) -> Reply {
        let cmd = CommandEnvelope {
            command_key: c.key.into(),
            idempotency_key: c.idempotency,
            payload: c.body,
        };
        with_pg_sandbox_mode(sb, self.bus.dispatch(&self.ctx, cmd))
            .await
            .map(|r| (r.cmd_receipt_id.to_string(), r.idempotency_replayed))
            .map_err(|e| (e.status, e.code, e.detail))
    }
    async fn query(&self, sb: bool, key: &str, v: Value) -> Res<Value> {
        Ok(with_pg_sandbox_mode(sb, query(&self.reads, &self.ctx, key, v)).await?)
    }
    async fn rows(&self, sb: bool, sql: &str) -> Res<Vec<String>> {
        let mut tx = begin_read_tx(&self.pool, &scope(&self.ctx, sb)?).await?;
        let rows = sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
            .bind(self.ctx.org_id.as_str())
            .bind(sb)
            .fetch_all(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(rows)
    }
    async fn race(&self, sb: bool, a: Call, b: Call) -> Res<(Reply, Reply)> {
        let mut ctx = self.ctx.clone();
        ctx.session_id = SessionId::generate();
        let other = Runtime::start(ctx).await?;
        let ready = tokio::sync::Barrier::new(2);
        let run = async |h: &Runtime, c| {
            ready.wait().await;
            h.send(sb, c).await
        };
        let pair = tokio::join!(run(self, a), run(&other, b));
        other.pool.close().await;
        Ok(pair)
    }
    async fn interrupt(&self, sb: bool, c: Call) -> Res {
        let org = self.ctx.org_id.to_string();
        let hook: aifina_store_pg::PgTx2Hook = Arc::new(move |tx| {
            let org = org.clone();
            Box::pin(async move {
                let staged: i64 = sqlx::query_scalar("SELECT generation FROM studio_schema_head WHERE org_id=$1 AND is_sandbox=$2 AND module_key='acme.fleet'")
                    .bind(org).bind(sb).fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
                assert_eq!(staged, 2);
                Err(PgStoreError::Metadata(
                    ProblemDetails::from_code("aifina.runtime.shutting_down", "before_commit")
                        .with_status(503),
                ))
            })
        });
        assert_eq!(
            denied(
                with_pg_tx_hook(hook, self.send(sb, c)).await,
                503,
                "aifina.runtime.shutting_down"
            )?,
            "before_commit"
        );
        Ok(())
    }
    async fn reopen(&mut self) -> Res {
        self.pool.close().await;
        *self = Runtime::start(self.ctx.clone()).await?;
        Ok(())
    }
}
async fn catalog(pool: &PgPool) -> Res<Vec<String>> {
    let runtime: bool = sqlx::query_scalar("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER') AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user").fetch_one(pool).await?;
    assert!(runtime);
    let paired: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM pg_class c WHERE relname IN {TABLES}
        AND relnamespace='public'::regnamespace AND relrowsecurity AND relforcerowsecurity AND
        (SELECT count(*) FROM pg_policy WHERE polrelid=c.oid AND polroles=ARRAY['axioma_app'::regrole::oid]
        AND ((polname='axg_tenant' AND NOT polpermissive) OR
        (polname IN ('axg_scope_select','axg_scope_insert','axg_scope_update') AND polpermissive)))=4"))).fetch_one(pool).await?;
    assert_eq!(paired, 7);
    let branches: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_policy WHERE polname='studio_branch' AND NOT polpermissive
        AND polroles=ARRAY['axioma_app'::regrole::oid] AND polqual IS NOT NULL AND polwithcheck IS NOT NULL
        AND polrelid::regclass::text IN ('studio_schema_head','studio_schema_revision','studio_index_job','cst_record','cst_module_link')").fetch_one(pool).await?;
    assert_eq!(branches, 5);
    let keys: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!("SELECT conrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
        ||'>'||confrelid::regclass::text||':'||
        (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
        FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text IN {TABLES} ORDER BY 1"))).fetch_all(pool).await?;
    assert_eq!(keys, PARENTS);
    Ok(sqlx::query_scalar(AssertSqlSafe(format!("WITH graph AS (SELECT oid,relname FROM pg_class WHERE relnamespace='public'::regnamespace AND relname IN {TABLES})
     SELECT concat_ws('|',relname,attname,format_type(atttypid,atttypmod),attnotnull) FROM graph g JOIN pg_attribute ON attrelid=g.oid AND attnum>0 AND NOT attisdropped
     UNION ALL SELECT relname||'|'||pg_get_constraintdef(c.oid) FROM graph g JOIN pg_constraint c ON conrelid=g.oid
     UNION ALL SELECT pg_get_indexdef(indexrelid) FROM graph g JOIN pg_index ON indrelid=g.oid ORDER BY 1"))).fetch_all(pool).await?)
}

fn sqlstate(e: sqlx::Error, code: &str) {
    assert_eq!(
        e.as_database_error().and_then(|d| d.code()).as_deref(),
        Some(code),
        "{e}"
    );
}
async fn guards(h: &Runtime) -> Res {
    for sb in [false, true] {
        let probes = [
            ("UPDATE studio_schema_revision SET bundle_jcs='{}' WHERE org_id=$1 AND is_sandbox=$2","42501"),
            ("DELETE FROM studio_schema_revision WHERE org_id=$1 AND is_sandbox=$2","42501"),
            ("UPDATE studio_schema_head SET revision_id='cst_00000000000000000000000099' WHERE org_id=$1 AND is_sandbox=$2","23503"),
            ("INSERT INTO studio_schema_revision(org_id,is_sandbox,module_key,revision_id,parent_revision_id,bundle_ast_sha256,bundle_jcs)
               SELECT org_id,is_sandbox,'wrong.module','cst_00000000000000000000000089',revision_id,bundle_ast_sha256,bundle_jcs FROM studio_schema_revision WHERE org_id=$1 AND is_sandbox=$2","23503"),
        ];
        for (sql, code) in probes {
            let mut tx = begin_write_tx(&h.pool, &scope(&h.ctx, sb)?).await?;
            let org = h.ctx.org_id.as_str();
            let control = sqlx::query("UPDATE studio_schema_head SET generation=generation WHERE org_id=$1 AND is_sandbox=$2").bind(org).bind(sb).execute(tx.conn()).await?;
            assert_eq!(control.rows_affected(), 1);
            let e = sqlx::query(sql)
                .bind(org)
                .bind(sb)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("revision protection failed")?;
            sqlstate(e, code);
            tx.rollback().await?;
        }
    }
    Ok(())
}

async fn isolation(h: &Runtime, peer: &TenantCtx) -> Res {
    let other = Runtime::start(peer.clone()).await?;
    for sb in [false, true] {
        let view = async |host: &Runtime| {
            host.query(sb, "studio.schema.active", json!({"moduleKey":MODULE}))
                .await
        };
        assert_eq!(view(h).await?["generation"], 5);
        assert_eq!(view(&other).await?, Value::Null);
        let mut tx = begin_read_tx(&other.pool, &scope(peer, sb)?).await?;
        let hidden: i64 =
            sqlx::query_scalar("SELECT count(*) FROM studio_schema_revision WHERE org_id=$1")
                .bind(h.ctx.org_id.as_str())
                .fetch_one(tx.conn())
                .await?;
        assert_eq!(hidden, 0);
        tx.commit().await?;
        let sql = "INSERT INTO studio_index_job(org_id,is_sandbox,entity_key,field_key,build_state) VALUES($1,$2,'test.vehicle','probe','QUEUED_CONCURRENTLY')";
        for (org, branch) in [(h.ctx.org_id.as_str(), sb), (peer.org_id.as_str(), !sb)] {
            let mut tx = begin_write_tx(&other.pool, &scope(peer, sb)?).await?;
            let control = sqlx::query(sql)
                .bind(peer.org_id.as_str())
                .bind(sb)
                .execute(tx.conn())
                .await?;
            assert_eq!(control.rows_affected(), 1);
            let e = sqlx::query(sql)
                .bind(org)
                .bind(branch)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("scope violation accepted")?;
            sqlstate(e, "42501");
            tx.rollback().await?;
            assert!(
                other
                    .rows(
                        sb,
                        "SELECT field_key FROM studio_index_job WHERE org_id=$1 AND is_sandbox=$2"
                    )
                    .await?
                    .is_empty()
            );
        }
        let (_, replayed) = with_pg_sandbox_mode(sb, command(&h.bus, &h.ctx, first(sb)?)).await?;
        assert!(replayed);
        let receipt = other
            .send(sb, first(sb)?)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!receipt.1);
        assert_eq!(view(&other).await?["generation"], 1);
        assert_eq!(view(h).await?["generation"], 5);
    }
    other.pool.close().await;
    Ok(())
}

async fn branch_receipts(h: &Runtime) -> Res {
    for sb in [false, true] {
        let mut tx = begin_read_tx(&h.pool, &scope(&h.ctx, sb)?).await?;
        let org = h.ctx.org_id.as_str();
        let scoped: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT
            count(*), count(*) FILTER(WHERE command_type LIKE 'studio.overlay.%'),
            (SELECT count(*) FROM sys_outbox WHERE org_id=$1),
            (SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic LIKE 'studio.overlay.%')
            FROM cmd_receipt WHERE org_id=$1 AND status='COMPLETED'",
        )
        .bind(org)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(scoped, if sb { (7, 7, 7, 7) } else { (7, 0, 7, 0) });
        let deltas: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_entity_changelog WHERE org_id=$1 AND entity_table='cmd_receipt'")
            .bind(org)
            .fetch_one(tx.conn())
            .await?;
        assert_eq!(deltas, 7);
        let hidden: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM studio_schema_revision WHERE org_id=$1 AND is_sandbox<>$2",
        )
        .bind(org)
        .bind(sb)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(hidden, 0);
        tx.commit().await?;
    }
    for sql in [
        "UPDATE sys_tenant_sync_seq SET last_commit_seq=0 WHERE org_id=$1",
        "INSERT INTO sys_outbox(org_id,event_id,topic,payload_jcs,occurred_at_ms,created_at_ms) VALUES($1,'cmd_00000000000000000000000001','studio.schema.publish','{}',1,1)",
        "UPDATE cmd_receipt SET command_type='studio.schema.publish' WHERE org_id=$1",
    ] {
        let mut tx = begin_write_tx(&h.pool, &scope(&h.ctx, true)?).await?;
        let org = h.ctx.org_id.as_str();
        let control = sqlx::query("UPDATE cmd_receipt SET updated_at=updated_at WHERE org_id=$1")
            .bind(org)
            .execute(tx.conn())
            .await?;
        assert_eq!(control.rows_affected(), 7);
        sqlstate(
            sqlx::query(sql)
                .bind(org)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("production effect accepted")?,
            "42501",
        );
        tx.rollback().await?;
    }
    Ok(())
}

fn proof(state: &aifina_api::ApiState, c: &TenantCtx) {
    state.register_human_actor_proof(aifina_ports::HumanActorProof {
        actor_user_id: c.actor_id.clone(),
        session_id: c.session_id.clone(),
        proof_token: "publisher-mfa".into(),
        issued_at_epoch_seconds: jiff::Timestamp::now().as_second() - 1,
        max_age_seconds: 300,
    });
}

fn authenticated(app: axum::Router) -> axum::Router {
    app.layer(axum::middleware::map_request(
        async |mut req: axum::extract::Request| {
            if req.headers()["authorization"] != "Bearer reader" {
                req.headers_mut().insert(
                    "X-Human-Actor-Proof",
                    axum::http::HeaderValue::from_static("publisher-mfa"),
                );
            }
            req
        },
    ))
}

async fn http_branch(c: &TenantCtx, sb: bool) -> Res {
    let (pool, app) = http::open_http_host(
        pg()?,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("publisher", "org_admin"), ("reader", "external_auditor")],
        |state| {
            proof(state, c);
            state.set_session_sandbox(&c.session_id, sb);
        },
    )
    .await?;
    let path = "/api/v1/metadata/commands/studio.schema.publish";
    let app = authenticated(app);
    let mut invalid = first(sb)?.body;
    invalid["expectedGeneration"] = 5.into();
    invalid["bundle"]["title"] = "unsigned".into();
    // A verified production publisher still requires a second approver.
    let cases = if sb {
        [
            (
                "publisher",
                "studio-wrong-parent",
                first(true)?.body,
                409,
                "aifina.studio.head_conflict",
            ),
            (
                "publisher",
                "studio-digest-mismatch",
                invalid,
                422,
                "IR_BUNDLE_DIGEST_MISMATCH",
            ),
        ]
    } else {
        [
            (
                "reader",
                "studio-read-only",
                invalid,
                403,
                "aifina.auth.permission_denied",
            ),
            (
                "publisher",
                "studio-require-approval",
                first(false)?.body,
                428,
                "aifina.auth.dual_control_required",
            ),
        ]
    };
    let other = (
        "publisher",
        "studio-other-branch",
        first(!sb)?.body,
        403,
        "axioma.studio.scope_denied",
    );
    for (token, key, body, status, code) in cases.into_iter().chain([other]) {
        let (actual, replayed, raw) = http::http_post_as(&app, token, path, key, &body).await?;
        let p: Value = serde_json::from_slice(&raw)?;
        assert_eq!(actual.as_u16(), status, "{p}");
        assert_eq!(p["status"], status);
        assert_eq!(p["code"], code);
        assert!(!replayed);
    }
    if sb {
        let call = additive(true)?;
        for expected in [false, true] {
            let (actual, replayed, raw) =
                http::http_post_as(&app, "publisher", path, &call.idempotency, &call.body).await?;
            assert_eq!(actual.as_u16(), 201, "{}", String::from_utf8_lossy(&raw));
            assert_eq!(replayed, expected);
        }
    }
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn studio_history_under_force_rls() -> Res {
    pg_session::CLIENTS
        .scope(Default::default(), studio_history())
        .await
}

async fn studio_history() -> Res {
    if !publisher("studio_history_under_force_rls")? {
        return Ok(());
    }
    let mut owner = ctx();
    owner.active_role_id = "org_admin".into();
    let mut adjacent = ctx();
    adjacent.active_role_id = "org_admin".into();
    adjacent.tenant_id = owner.tenant_id.clone();
    let mut stranger = ctx();
    stranger.active_role_id = "org_admin".into();
    let admin = initialize(pg()?, &[&owner, &adjacent, &stranger]).await?;
    sqlx::raw_sql("CREATE DATABASE studio_clean")
        .execute(&admin)
        .await?;
    let clean = initialize_in(pg()?, &[], "studio_clean").await?;
    clean.close().await;
    let (fresh, _, _) = open_in(pg()?, &[], "studio_clean").await?;
    let expected = catalog(&fresh).await?;
    fresh.close().await;
    sqlx::raw_sql("DROP TABLE studio_promote_run, ext_physical_name_map")
        .execute(&admin)
        .await?;
    let mut h = Runtime::start(owner).await?;
    populate(&h).await?;
    h.pool.close().await;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
    }
    admin.close().await;
    h.reopen().await?;
    assert_eq!(catalog(&h.pool).await?, expected);
    guards(&h).await?;
    h.fixture(EDGE).await?;
    h.interrupt(false, rename_target()?).await?;
    h.reopen().await?;
    h.fixture(POSTED).await?;
    exercise(&mut h).await?;
    branch_receipts(&h).await?;
    http_branch(&h.ctx, false).await?;
    http_branch(&h.ctx, true).await?;
    let read = async |sb| {
        h.query(
            sb,
            "studio.schema.active",
            json!({"moduleKey":"acme.dispatch"}),
        )
        .await
    };
    assert_eq!(read(true).await?["generation"], 1);
    assert_eq!(read(false).await?, Value::Null);
    for peer in [&adjacent, &stranger] {
        isolation(&h, peer).await?;
    }
    h.pool.close().await;
    Ok(())
}
