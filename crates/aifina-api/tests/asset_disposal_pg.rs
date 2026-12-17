//! Runtime-role asset revisions on an upgraded PostgreSQL register.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/asset_archive.rs"]
mod archive;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "asset_disposal_pg/oci.rs"]
mod oci;
#[path = "support/pg_session.rs"]
mod pg_session;

use aifina_core::{TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgPiiVaultStore, PgPool, PgSemanticQuery, TenantPrologueCtx, metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
};
use aifina_testkit::{
    TestPg19,
    asset_disposal_scenario::*,
    asset_history_scenario::{Host, Reply, Res, register::*, revise},
    document_scenario::Call,
    lease_history_scenario::register as lease,
};
use journal_host::*;
use licensed_bus::licensed_bus;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;

const DB: &str = "asset_disposal";
fn instance() -> Res<&'static TestPg19> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("asset-disposal", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}

fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}

async fn catalog(pool: &PgPool) -> Res<Vec<String>> {
    let tables = &[
        "fa_asset",
        "fa_asset_revision",
        "fa_depreciation_entry",
        "cip_cost_item_08",
        "fa_nu_nonlinear_pool",
    ][..];
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname||':'||string_agg(a.attname,',' ORDER BY k.n)||'>'
        ||p.relname||':'||string_agg(b.attname,',' ORDER BY k.n)
 FROM pg_constraint f JOIN pg_class c ON c.oid=f.conrelid JOIN pg_class p ON p.oid=f.confrelid
 CROSS JOIN LATERAL unnest(f.conkey,f.confkey) WITH ORDINALITY AS k(child,parent,n)
 JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=k.child
 JOIN pg_attribute b ON b.attrelid=p.oid AND b.attnum=k.parent
 WHERE c.relname::text=ANY($1) AND f.contype='f' AND f.convalidated
 GROUP BY f.oid,c.relname,p.relname ORDER BY 1",
    )
    .bind(tables)
    .fetch_all(pool)
    .await?;
    assert_eq!(keys, PARENTS);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class c WHERE relname::text=ANY($1)
 AND relrowsecurity AND relforcerowsecurity AND 5=(SELECT count(*) FROM pg_policy
 WHERE polrelid=c.oid AND polroles=ARRAY['axioma_app'::regrole::oid]
 AND ((polname='axg_tenant' AND NOT polpermissive)
      OR (polname IN ('axg_scope_select','axg_scope_insert','axg_scope_update','axg_scope_delete') AND polpermissive)))")
        .bind(tables).fetch_one(pool).await?;
    assert_eq!(count, 5);
    Ok(sqlx::query_scalar(
        "SELECT table_name||'|'||column_name||'|'||data_type||'|'||is_nullable
        FROM information_schema.columns WHERE table_schema='public' AND table_name=ANY($1) ORDER BY 1")
      .bind(tables).fetch_all(pool).await?)
}

struct Runtime<'a> {
    actor: &'a TenantCtx,
    pool: PgPool,
    bus: crate::pg_session::SessionBus,
    reads: PgSemanticQuery,
}
impl<'a> Runtime<'a> {
    async fn start(actor: &'a TenantCtx) -> Res<Self> {
        let (pool, bus, reads) = open(instance()?, &[actor]).await?;
        let bus = pg_session::SessionBus::new(bus, placement(&pool, &[actor]))?;
        Ok(Self {
            actor,
            pool,
            bus,
            reads,
        })
    }
    fn vault(&self) -> PgPiiVaultStore {
        PgPiiVaultStore::new(
            self.pool.clone(),
            self.actor.tenant_id.as_str(),
            self.actor.actor_id.as_str(),
            "chief_accountant",
            1,
        )
    }
    async fn problems(&self) -> Res {
        let (pool, app) = http::open_http_host(
            instance()?,
            DB,
            self.actor,
            placement,
            licensed_bus,
            &[("writer", "chief_accountant")],
            |_| {},
        )
        .await?;
        let path = format!("/api/v1/assets/{ASSET}/dispose");
        let before = checkpoint(self).await?.0;
        for (day, status, code) in [
            ("2026-02-28", 409, "aifina.ledger.period_closed"),
            ("2026-04-02", 409, "aifina.assets.overlap_violation"),
            ("invalid", 422, "aifina.validation.invalid_payload"),
        ] {
            let body = json!({"expectedRevisionId":FIRST,"effectiveOn":day});
            let (http_status, _, bytes) =
                http::http_post_as(&app, "writer", &path, &format!("asset-reject-{day}"), &body)
                    .await?;
            let p: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(http_status.as_u16(), status, "{p}");
            assert_eq!(p["status"], status);
            assert_eq!(p["code"], code);
            assert_eq!(bytes, canonicalize_jcs_bytes(&p)?);
        }
        assert_eq!(checkpoint(self).await?.0, before);
        drop(app);
        pool.close().await;
        Ok(())
    }
}

impl Host for Runtime<'_> {
    async fn send(&self, c: Call) -> Reply {
        let r = self
            .bus
            .dispatch(
                self.actor,
                CommandEnvelope {
                    command_key: c.key.into(),
                    idempotency_key: c.idempotency,
                    payload: c.body,
                },
            )
            .await
            .map_err(|e| (e.status, e.code, e.detail))?;
        Ok((
            r.cmd_receipt_id.to_string(),
            r.idempotency_replayed,
            r.data["aggregateId"].as_str().unwrap_or_default().into(),
        ))
    }
    async fn get(&self, key: &str, v: Value) -> Res<Value> {
        Ok(query(&self.reads, self.actor, key, v).await?)
    }
    async fn rows(&self, sql: &str) -> Res<Vec<String>> {
        let mut tx = begin_read_tx(&self.pool, &scope(self.actor)?).await?;
        let rows = sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
            .bind(self.actor.org_id.as_str())
            .fetch_all(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(rows)
    }
    async fn race(&self, a: Call, b: Call) -> Res<(Reply, Reply)> {
        let peer = Runtime::start(self.actor).await?;
        let barrier = tokio::sync::Barrier::new(2);
        let write = async |h: &Runtime<'_>, c| {
            barrier.wait().await;
            h.send(c).await
        };
        let pair = tokio::join!(write(self, a), write(&peer, b));
        peer.pool.close().await;
        Ok(pair)
    }
    async fn reopen(&mut self, inject: bool) -> Res {
        self.pool.close().await;
        let admin = PgPool::connect(&instance()?.dsn(DB, "postgres", "metadata_admin")).await?;
        sqlx::raw_sql("DROP TRIGGER IF EXISTS disposal_cut ON sys_outbox")
            .execute(&admin)
            .await?;
        if inject {
            sqlx::raw_sql("CREATE FUNCTION axioma.asset_cut() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'asset_cut'; END $$;
 CREATE TRIGGER disposal_cut AFTER INSERT ON sys_outbox FOR EACH ROW WHEN(NEW.topic='AssetDisposedEvent') EXECUTE FUNCTION axioma.asset_cut()").execute(&admin).await?;
        }
        admin.close().await;
        *self = Runtime::start(self.actor).await?;
        Ok(())
    }
}

async fn isolation(owner: &Runtime<'_>, others: &[&TenantCtx]) -> Res {
    let identity: (String,bool,bool,bool) = sqlx::query_as(
        "SELECT current_user::text,pg_has_role(current_user,'axioma_app','member'),rolbypassrls,rolsuper
        FROM pg_roles WHERE rolname=current_user"
    ).fetch_one(&owner.pool).await?;
    assert_eq!(identity, ("aifina_runtime".into(), true, false, false));
    let protected: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class WHERE relname IN
        ('fa_asset','fa_asset_revision','fa_depreciation_entry','fa_nu_nonlinear_pool','cip_cost_item_08')
        AND row_security_active(oid) AND current_setting('server_version_num')::int/10000=19")
        .fetch_one(&owner.pool).await?;
    assert_eq!(protected, 5);
    let before = checkpoint(owner).await?;
    for (sql, case) in intervals(&owner.actor.org_id) {
        let mut tx = begin_write_tx(&owner.pool, &scope(owner.actor)?).await?;
        let r = sqlx::query(AssertSqlSafe(sql)).execute(tx.conn()).await;
        if case == "adjacent" {
            assert_eq!(r?.rows_affected(), 1);
        } else {
            let err = r.err().ok_or("invalid interval")?;
            let problem = err.as_database_error().ok_or("SQLSTATE")?;
            assert_eq!(
                problem.code().as_deref(),
                Some(if case == "invalid" { "23514" } else { "23P01" })
            );
            if case == "overlap" {
                assert_eq!(
                    problem.constraint(),
                    Some("excl_fa_asset_revision_active_slice")
                );
            }
        }
        tx.rollback().await?;
    }
    for &other in others {
        let h = Runtime::start(other).await?;
        assert_eq!(
            h.get("assets.card", json!({"assetId":CONTROL})).await?["revisionId"],
            CONTROL_REV
        );
        let denied = h
            .reads
            .execute(
                other,
                QueryRequest {
                    view_key: "assets.card".into(),
                    filters: json!({"assetId":ASSET}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await
            .err()
            .ok_or("foreign read")?;
        assert_eq!(
            (denied.status, denied.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        command(&h.bus, other, control()).await?;
        assert_eq!(
            h.get("assets.card", json!({"assetId":CONTROL})).await?["lifeMonths"],
            8
        );
        let own = checkpoint(&h).await?;
        // A reduced scope must also forbid reading a previously admitted receipt.
        let mut restricted = other.clone();
        restricted.visible_direction_ids = "dir_01J00000000000000000000190".into();
        let replay = control();
        let rejected = h
            .bus
            .dispatch(
                &restricted,
                CommandEnvelope {
                    command_key: replay.key.into(),
                    idempotency_key: replay.idempotency,
                    payload: replay.body,
                },
            )
            .await
            .err()
            .ok_or("restricted replay")?;
        assert_eq!(
            (rejected.status, rejected.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
        let err = h
            .send(revise("cross", "2026-03-01"))
            .await
            .err()
            .ok_or("foreign write")?;
        assert_eq!((err.0, err.1.as_str()), (404, "aifina.resource.not_found"));
        assert_eq!(checkpoint(&h).await?, own);
        let mut tx = begin_write_tx(&h.pool, &scope(other)?).await?;
        let target = owner.actor.org_id.as_str();
        let scoped =
            sqlx::query_scalar::<_, String>("SELECT DISTINCT asset_id FROM fa_asset_revision")
                .fetch_all(tx.conn())
                .await?;
        assert_eq!(scoped, [CONTROL]);
        assert_eq!(
            sqlx::query(
                "UPDATE fa_asset_revision SET superseded_at=2000 WHERE org_id=$1 AND id=$2"
            )
            .bind(target)
            .bind(FIRST)
            .execute(tx.conn())
            .await?
            .rows_affected(),
            0
        );
        let sql =
            "INSERT INTO fa_asset(org_id,id,asset_class,currency_code) VALUES($1,$2,'FIXED','RUB')";
        assert_eq!(
            sqlx::query(sql)
                .bind(other.org_id.as_str())
                .bind(ASSET)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        let err = sqlx::query(sql)
            .bind(target)
            .bind(CONTROL)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign insert")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
        h.pool.close().await;
    }
    assert_eq!(checkpoint(owner).await?, before);
    Ok(())
}

#[tokio::test]
async fn disposal_after_register_upgrade() -> Res {
    let pg = instance()?;
    let (a, b, mut sibling, other, annual) = (ctx(), ctx(), ctx(), ctx(), ctx());
    sibling.tenant_id = a.tenant_id.clone();
    let contexts = [&a, &b, &sibling, &other, &annual];
    let admin = initialize(pg, &contexts).await?;
    let clean = catalog(&admin).await?;
    sqlx::raw_sql(AssertSqlSafe(
        lease::predecessor(true)? + &predecessor(true)?,
    ))
    .execute(&admin)
    .await?;
    sqlx::query(CURRENCY).execute(&admin).await?;
    for c in [&a, &b, &sibling, &other] {
        let mut tx = begin_write_tx(&admin, &scope(c)?).await?;
        sqlx::query("UPDATE core_organization SET functional_currency='RUB' WHERE id=$1")
            .bind(c.org_id.as_str())
            .execute(tx.conn())
            .await?;
        let data = if c.org_id == a.org_id || c.org_id == b.org_id {
            seed(&c.org_id)?
        } else {
            lease::prior(&c.org_id)
        };
        sqlx::raw_sql(AssertSqlSafe(data))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    let h = Runtime::start(&a).await?;
    let prior = history_digest(&h).await?;
    h.pool.close().await;
    aifina_store_pg::apply_month_close_migration(&admin).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        assert_eq!(catalog(&admin).await?, clean);
        let h = Runtime::start(&a).await?;
        assert_eq!(history_digest(&h).await?, prior);
        h.pool.close().await;
    }
    let (pool, bus, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &contexts))?;
    for c in contexts {
        licensed_bus::activate_license(&bus, c, 42).await?;
    }
    pool.close().await;
    Box::pin(oci::verify(&admin, &annual)).await?;
    admin.close().await;
    let mut outcomes = Vec::new();
    for (c, interrupt) in [(&a, false), (&b, true)] {
        let mut h = Runtime::start(c).await?;
        if !interrupt {
            isolation(&h, &[&sibling, &other]).await?;
        }
        archive::protect(&h.vault(), &c.org_id).await?;
        let (digest, payload) = Box::pin(exercise(&mut h, interrupt)).await?;
        h.problems().await?;
        archive::consume(&h.vault(), &c.org_id, &payload).await?;
        outcomes.push(digest);
        h.pool.close().await;
    }
    assert_eq!(outcomes[0], outcomes[1]);
    Ok(())
}
