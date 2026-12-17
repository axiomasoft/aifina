//! Production lease commands and scoped HTTP reads after a PG19 register upgrade.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[expect(dead_code, reason = "Only the month-close policy setup is required")]
#[path = "month_close_pg_restart/guards_and_upgrade.rs"]
mod guards_and_upgrade;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PgPool, PgSemanticQuery, TenantPrologueCtx, metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
};
use aifina_testkit::{
    TestPg19,
    asset_history_scenario::{Host, Reply, Res},
    document_scenario::Call,
    lease_history_scenario::{self as scenario, register::*, *},
};
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use journal_host::*;
use licensed_bus::licensed_bus;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::OnceLock;
use tower::ServiceExt;

const DB: &str = "lease_history";
fn shared_pg() -> Res<&'static TestPg19> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("lease-history", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}

async fn schema(pool: &PgPool) -> Res {
    let mut keys: Vec<String> = sqlx::query_scalar(
        "SELECT conrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
 ||'>'||confrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
 FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text IN
 ('fa_asset','fa_lease_contract','fa_lease_schedule','fa_lease_state')").fetch_all(pool).await?;
    keys.sort();
    assert_eq!(keys, PARENTS);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class c WHERE relname IN
 ('fa_asset','fa_lease_contract','fa_lease_schedule','fa_lease_state')
 AND relrowsecurity AND relforcerowsecurity
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid
            AND polname='axg_tenant' AND NOT polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid
            AND polname='axg_scope_select' AND polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])").fetch_one(pool).await?;
    assert_eq!(count, 4);
    Ok(())
}
async fn isolation(h: &Pg<'_>, others: &[&TenantCtx]) -> Res {
    let runtime: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime'
        AND pg_has_role(current_user,'axioma_app','MEMBER')
        AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(&h.pool)
    .await?;
    assert!(runtime);
    let before = checkpoint(h).await?;
    for &actor in others {
        let other = Pg::start(actor).await?;
        command(&other.bus, actor, recognize(CONTROL)).await?;
        assert_eq!(
            other
                .get("leases.list", json!({"contractId":CONTROL}))
                .await?["version"],
            1
        );
        other.http_read(LEASE, 404).await?;
        command(&other.bus, actor, accrue(CONTROL, "2026-01-31", 1)).await?;
        let problem = other
            .send(accrue(LEASE, "2026-01-31", 1))
            .await
            .err()
            .ok_or("unexpected success for foreign accrual")?;
        assert_eq!(
            (problem.0, problem.1.as_str()),
            (404, "aifina.resource.not_found")
        );
        assert_eq!(
            other
                .get("leases.list", json!({}))
                .await?
                .as_array()
                .ok_or("list")?
                .len(),
            1
        );
        let mut tx = begin_write_tx(&other.pool, &scope(actor)?).await?;
        for table in ["fa_lease_contract", "fa_lease_state", "fa_lease_schedule"] {
            let n = if table == "fa_lease_schedule" { 36 } else { 1 };
            for (who, expected) in [(actor, n), (h.actor, 0)] {
                let count = sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table} WHERE org_id=$1"
                )))
                .bind(who.org_id.as_str())
                .fetch_one(tx.conn())
                .await?;
                assert_eq!(count, expected);
            }
        }
        let write = "UPDATE fa_lease_state SET version=version+1 WHERE org_id=$1";
        for (org, n) in [(actor, 1), (h.actor, 0)] {
            assert_eq!(
                sqlx::query(write)
                    .bind(org.org_id.as_str())
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                n
            );
        }
        let e = sqlx::query(AssertSqlSafe(orphan(&h.actor.org_id)))
            .execute(tx.conn())
            .await
            .err()
            .ok_or("unexpected success for foreign insert")?;
        assert_eq!(
            e.as_database_error().and_then(|d| d.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
        other.close().await?;
    }
    assert_eq!(checkpoint(h).await?, before);
    Ok(())
}
struct Pg<'a> {
    actor: &'a TenantCtx,
    pool: PgPool,
    bus: crate::pg_session::SessionBus,
    reads: PgSemanticQuery,
    http_pool: PgPool,
    app: axum::Router,
}
impl<'a> Pg<'a> {
    async fn start(actor: &'a TenantCtx) -> Res<Self> {
        let (pool, bus, reads) = open(shared_pg()?, &[actor]).await?;
        let bus = pg_session::SessionBus::new(bus, placement(&pool, &[actor]))?;
        let (http_pool, app) = http::seat_http::SESSION
            .scope(
                bus.grant(actor).await?,
                http::open_http_host(
                    shared_pg()?,
                    DB,
                    actor,
                    placement,
                    licensed_bus,
                    &[("accountant", "chief_accountant")],
                    |_| {},
                ),
            )
            .await?;
        Ok(Self {
            actor,
            pool,
            bus,
            reads,
            http_pool,
            app,
        })
    }
    async fn close(&self) -> Res {
        let grant = self.bus.grant(self.actor).await?;
        let release = CommandEnvelope {
            command_key: "lic.seat.release".into(),
            idempotency_key: aifina_core::CommandReceiptId::generate().to_string(),
            payload: json!({}),
        };
        let reply = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
            Some(grant),
            self.bus.dispatch(self.actor, release),
        )
        .await?;
        assert_eq!(reply.data["released"], true);
        self.pool.close().await;
        self.http_pool.close().await;
        Ok(())
    }
    async fn http_read(&self, id: &str, status: u16) -> Res<Value> {
        let req = Request::get(format!("/api/v1/leases?contractId={id}"))
            .header("Authorization", "Bearer accountant")
            .body(Body::empty())?;
        let res = self.app.clone().oneshot(req).await?;
        let got = res.status().as_u16();
        let raw = res.into_body().collect().await?.to_bytes();
        let env: Value = serde_json::from_slice(&raw)?;
        assert_eq!(got, status, "{env}");
        assert_eq!(raw, canonicalize_jcs_bytes(&env)?);
        if status == 404 {
            assert_eq!(env["status"], 404);
            assert_eq!(env["code"], "aifina.resource.not_found");
        }
        Ok(env)
    }

    async fn problems(&self) -> Res {
        let path = format!("/api/v1/leases/{LEASE}/accrue");
        for (version, status, code) in [
            (13, 409, "aifina.assets.overlap_violation"),
            (27, 422, "aifina.validation.invalid_payload"),
        ] {
            let c = accrue(LEASE, "2028-01-31", version);
            let (actual, _, raw) = http::http_post_as(
                &self.app,
                "accountant",
                &path,
                &format!("lease-accrual-http-{version}"),
                &c.body,
            )
            .await?;
            let env: Value = serde_json::from_slice(&raw)?;
            assert_eq!(actual.as_u16(), status, "{env}");
            assert_eq!(env["code"], code);
            assert_eq!(env["status"], status);
            assert_eq!(raw, canonicalize_jcs_bytes(&env)?);
        }
        Ok(())
    }
}
impl Host for Pg<'_> {
    async fn send(&self, c: Call) -> Reply {
        let result = self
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
            result.cmd_receipt_id.to_string(),
            result.idempotency_replayed,
            result.data["aggregateId"]
                .as_str()
                .unwrap_or_default()
                .into(),
        ))
    }
    async fn get(&self, key: &str, v: Value) -> Res<Value> {
        if let Some(id) = v["contractId"].as_str() {
            let env = self.http_read(id, 200).await?;
            let mut card = query(&self.reads, self.actor, key, v).await?;
            let pair = card.as_object_mut().ok_or("card")?.remove("deferredTax");
            assert_eq!(env["data"], card);
            if let Some(pair) = pair {
                card["deferredTax"] = pair;
            }
            return Ok(card);
        }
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
        let peer = Pg::start(self.actor).await?;
        let barrier = tokio::sync::Barrier::new(2);
        let run = async |host: &Pg<'_>, c| {
            barrier.wait().await;
            host.send(c).await
        };
        let pair = tokio::join!(run(self, a), run(&peer, b));
        peer.close().await?;
        Ok(pair)
    }
    async fn reopen(&mut self, inject: bool) -> Res {
        self.close().await?;
        let admin = PgPool::connect(&shared_pg()?.dsn(DB, "postgres", "metadata_admin")).await?;
        sqlx::raw_sql(
            "DROP TRIGGER IF EXISTS schedule_cut ON fa_lease_schedule;
 DROP TRIGGER IF EXISTS state_cut ON fa_lease_state;
 DROP TRIGGER IF EXISTS posting_cut ON fin_journal_line",
        )
        .execute(&admin)
        .await?;
        if inject {
            sqlx::raw_sql("CREATE OR REPLACE FUNCTION axioma.lease_cut() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION '%',TG_NAME; END $$;
 CREATE TRIGGER schedule_cut AFTER INSERT ON fa_lease_schedule FOR EACH ROW WHEN(NEW.revision_seq=1) EXECUTE FUNCTION axioma.lease_cut();
 CREATE TRIGGER state_cut AFTER UPDATE ON fa_lease_state FOR EACH ROW WHEN(NEW.version=14) EXECUTE FUNCTION axioma.lease_cut();
 CREATE TRIGGER posting_cut AFTER INSERT ON fin_journal_line FOR EACH ROW EXECUTE FUNCTION axioma.lease_cut()").execute(&admin).await?;
        }
        admin.close().await;
        *self = Pg::start(self.actor).await?;
        Ok(())
    }
}

#[tokio::test]
async fn servicing_and_surrender_survive_pool_restart() -> Res {
    let pg = shared_pg()?;
    let (owner, mut sibling, foreign, concurrent) = (ctx(), ctx(), ctx(), ctx());
    sibling.tenant_id = owner.tenant_id.clone();
    let contexts = [&owner, &sibling, &foreign, &concurrent];
    let admin = initialize(pg, &contexts).await?;
    schema(&admin).await?;
    sqlx::raw_sql(AssertSqlSafe(predecessor(true)?))
        .execute(&admin)
        .await?;
    for c in contexts {
        guards_and_upgrade::configure_pg_org_and_period(&admin, c, 7).await?;
        let mut tx = begin_write_tx(&admin, &scope(c)?).await?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "{}{}",
            prior(&c.org_id),
            chart(&c.org_id)?
        )))
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    let h = Pg::start(&owner).await?;
    let original = h.rows(PRIOR).await?;
    assert_eq!(
        original,
        ["ast_01J00000000000000000000190|FIXED|RUB|rev_01J00000000000000000000190|120000|1000"]
    );
    h.close().await?;
    // The test bootstrap installs today's baseline (including the child FKs).
    // First exercise the production upgrade that widens their legacy parent.
    aifina_store_pg::apply_month_close_migration(&admin).await?;
    schema(&admin).await?;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        schema(&admin).await?;
        let h = Pg::start(&owner).await?;
        assert_eq!(h.rows(PRIOR).await?, original);
        h.close().await?;
    }
    admin.close().await;
    let (pool, bus, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &contexts))?;
    for c in contexts {
        licensed_bus::activate_license(&bus, c, 42).await?;
    }
    pool.close().await;
    let mut outcomes = Vec::new();
    for (actor, interrupted) in [(&owner, false), (&concurrent, true)] {
        let mut h = Pg::start(actor).await?;
        let digest = Box::pin(scenario::exercise(&mut h, interrupted)).await?;
        eprintln!("pg19 interrupted={interrupted} digest={digest}");
        outcomes.push(digest);
        h.problems().await?;
        if !interrupted {
            let mut tx = begin_write_tx(&h.pool, &scope(actor)?).await?;
            let err = sqlx::query(AssertSqlSafe(orphan(&actor.org_id)))
                .execute(tx.conn())
                .await
                .err()
                .ok_or("unexpected success for orphan")?;
            assert_eq!(
                err.as_database_error().and_then(|d| d.code()).as_deref(),
                Some("23503")
            );
            tx.rollback().await?;
            isolation(&h, &[&sibling, &foreign]).await?;
        }
        h.close().await?;
    }
    assert_eq!(outcomes[0], outcomes[1]);
    Ok(())
}
