//! Asset supersession and crash recovery on the runtime role.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/asset_archive.rs"]
mod archive;
#[expect(dead_code, reason = "Only the month-close policy setup is required")]
#[path = "month_close_pg_restart/guards_and_upgrade.rs"]
mod guards_and_upgrade;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "month_close_pg_restart/licensed_host.rs"]
mod licensed_host;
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
    asset_history_scenario::{self as scenario, Host, Reply, Res, register::*},
    document_scenario::Call,
    vat_scenario::fixtures,
};
use journal_host::*;
use licensed_bus::licensed_bus;
use licensed_host::{ensure_schema_and_orgs, open_with_payroll};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

const DB: &str = "asset_history";
fn shared_pg() -> Res<&'static TestPg19> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("asset-history", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}
fn payroll_handler(
    eg: Arc<aifina_testkit::payroll_egress::ReceiptJournal>,
) -> Arc<dyn aifina_ports::ports::payroll::PayrollCommandHandler> {
    use aifina_config_payroll::{adapters::PayrollHandler, application::hr::HrVaultKeys};
    Arc::new(PayrollHandler::new(HrVaultKeys::derive_from_host_secret(&[0x6B; 32])).with_egress(eg))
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
 ('fa_asset','fa_asset_revision','fa_depreciation_entry','fa_nu_nonlinear_pool','cip_cost_item_08')").fetch_all(pool).await?;
    keys.sort();
    assert_eq!(keys, PARENTS);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class c WHERE relname IN
 ('fa_asset','fa_asset_revision','fa_depreciation_entry','fa_nu_nonlinear_pool','cip_cost_item_08')
 AND relrowsecurity AND relforcerowsecurity
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid
            AND polname='axg_tenant' AND NOT polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid
            AND polname='axg_scope_select' AND polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])").fetch_one(pool).await?;
    assert_eq!(count, 5);
    Ok(())
}
async fn isolation(pool: &PgPool, owner: &TenantCtx, others: &[&TenantCtx]) -> Res {
    let runtime: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime'
        AND pg_has_role(current_user,'axioma_app','MEMBER')
        AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(pool)
    .await?;
    assert!(runtime);
    for (sql, case) in intervals(&owner.org_id) {
        let mut tx = begin_write_tx(pool, &scope(owner)?).await?;
        let attempt = sqlx::query(AssertSqlSafe(sql)).execute(tx.conn()).await;
        match case {
            "adjacent" => assert_eq!(attempt?.rows_affected(), 1),
            _ => {
                let err = attempt.err().ok_or("bad interval")?;
                let db = err.as_database_error().ok_or("no SQLSTATE")?;
                assert_eq!(
                    db.code().as_deref(),
                    Some(if case == "invalid" { "23514" } else { "23P01" }),
                    "{err}"
                );
                if case == "overlap" {
                    assert_eq!(db.constraint(), Some("excl_fa_asset_revision_active_slice"));
                }
            }
        }
        tx.rollback().await?;
    }
    for c in others {
        let mut tx = begin_write_tx(pool, &scope(c)?).await?;
        let insert =
            "INSERT INTO fa_asset(org_id,id,asset_class,currency_code) VALUES($1,$2,'FIXED','RUB')";
        let control = "ast_01J00000000000000000000189";
        assert_eq!(
            sqlx::query(insert)
                .bind(c.org_id.as_str())
                .bind(control)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT id FROM fa_asset WHERE id=$1")
                .bind(control)
                .fetch_one(tx.conn())
                .await?,
            control
        );
        assert!(
            sqlx::query_scalar::<_, String>("SELECT id FROM fa_asset_revision WHERE org_id=$1")
                .bind(owner.org_id.as_str())
                .fetch_all(tx.conn())
                .await?
                .is_empty()
        );
        assert_eq!(
            sqlx::query(
                "UPDATE fa_asset_revision SET superseded_at=2000 WHERE org_id=$1 AND id=$2"
            )
            .bind(owner.org_id.as_str())
            .bind(FIRST)
            .execute(tx.conn())
            .await?
            .rows_affected(),
            0
        );
        let err = sqlx::query(insert)
            .bind(owner.org_id.as_str())
            .bind(control)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign write")?;
        assert_eq!(
            err.as_database_error().and_then(|d| d.code()).as_deref(),
            Some("42501")
        );
        tx.rollback().await?;
    }
    Ok(())
}

struct Pg<'a> {
    actor: &'a TenantCtx,
    pool: PgPool,
    bus: crate::pg_session::SessionBus,
    reads: PgSemanticQuery,
}
impl<'a> Pg<'a> {
    async fn start(actor: &'a TenantCtx) -> Res<Self> {
        let (pool, bus, reads) = open_with_payroll(shared_pg()?, &[actor], Arc::default()).await?;
        Ok(Self {
            actor,
            pool,
            bus,
            reads,
        })
    }
    fn vault(&self) -> aifina_store_pg::PgPiiVaultStore {
        aifina_store_pg::PgPiiVaultStore::new(
            self.pool.clone(),
            self.actor.tenant_id.as_str(),
            self.actor.actor_id.as_str(),
            "chief_accountant",
            1,
        )
    }
    async fn http_contract(&self) -> Res {
        let (pool, app) = http::open_http_host(
            shared_pg()?,
            DB,
            self.actor,
            placement,
            licensed_bus,
            &[("accountant", "chief_accountant")],
            |_| {},
        )
        .await?;
        let path = format!("/api/v1/assets/{ASSET}/revise");
        let (before, mut keys) = checkpoint(self).await?;
        for (day, expected, code) in [
            ("2026-02-20", 409, "aifina.ledger.period_closed"),
            ("2027-01-01", 409, "aifina.assets.overlap_violation"),
            ("2027-01-02", 422, "aifina.validation.invalid_payload"),
        ] {
            let mut c = scenario::revise(&format!("http-{day}"), day);
            if expected == 422 {
                c.body["assetId"] = json!("ast_01J00000000000000000000189");
            }
            let (status, _, raw) =
                http::http_post_as(&app, "accountant", &path, &c.idempotency, &c.body).await?;
            let error: Value = serde_json::from_slice(&raw)?;
            assert_eq!(status.as_u16(), expected, "{error}");
            assert_eq!(error["status"], expected);
            assert_eq!(error["code"], code);
            assert_eq!(raw, canonicalize_jcs_bytes(&error)?);
        }
        // The two domain rejections release the middleware's TX1 leases.
        // The conflicting path is rejected before claim acquisition.
        let claims = self
            .rows(
                "SELECT idempotency_key||'|'||status||'|'||lease_until_epoch_secs
            FROM cmd_receipt WHERE org_id=$1 AND idempotency_key LIKE 'metadata-contract-http-%'
            ORDER BY idempotency_key",
            )
            .await?;
        assert_eq!(
            claims,
            [
                "metadata-contract-http-2026-02-20|IN_PROGRESS|0",
                "metadata-contract-http-2027-01-01|IN_PROGRESS|0",
            ]
        );
        keys.extend([
            "metadata-contract-http-2026-02-20".to_owned(),
            "metadata-contract-http-2027-01-01".to_owned(),
        ]);
        keys.sort();
        assert_eq!(checkpoint(self).await?, (before, keys));
        drop(app);
        pool.close().await;
        Ok(())
    }
}
impl Host for Pg<'_> {
    async fn send(&self, c: Call) -> Reply {
        let mut actor = self.actor.clone();
        if c.key == "tax.install_pack" {
            actor.active_role_id = "org_admin".into();
        }
        let result = self
            .bus
            .dispatch(
                &actor,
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
        peer.pool.close().await;
        Ok(pair)
    }
    async fn reopen(&mut self, inject: bool) -> Res {
        self.pool.close().await;
        let admin = PgPool::connect(&shared_pg()?.dsn(DB, "postgres", "metadata_admin")).await?;
        sqlx::raw_sql("DROP TRIGGER IF EXISTS charge_cut ON fa_depreciation_entry; DROP TRIGGER IF EXISTS disposal_cut ON sys_outbox").execute(&admin).await?;
        if inject {
            sqlx::raw_sql("CREATE OR REPLACE FUNCTION axioma.asset_cut() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'asset_cut'; END $$;
 CREATE TRIGGER charge_cut AFTER INSERT ON fa_depreciation_entry FOR EACH ROW EXECUTE FUNCTION axioma.asset_cut();
 CREATE TRIGGER disposal_cut AFTER INSERT ON sys_outbox FOR EACH ROW WHEN(NEW.topic='AssetDisposedEvent') EXECUTE FUNCTION axioma.asset_cut()").execute(&admin).await?;
        }
        admin.close().await;
        *self = Pg::start(self.actor).await?;
        Ok(())
    }
}

#[tokio::test]
async fn supersession_close_and_archive_on_runtime_role() -> Res {
    let pg = shared_pg()?;
    let (owner, mut sibling, foreign) = (ctx(), ctx(), ctx());
    sibling.tenant_id = owner.tenant_id.clone();
    let admin = ensure_schema_and_orgs(pg, &[&owner, &sibling, &foreign], 42, 7).await?;
    schema(&admin).await?;
    sqlx::raw_sql(AssertSqlSafe(predecessor(true)?))
        .execute(&admin)
        .await?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    sqlx::raw_sql(AssertSqlSafe(
        aifina_testkit::month_close_fixtures::seed_weekday_production_calendar_sql("RU", 2026)?,
    ))
    .execute(&admin)
    .await?;
    for who in [&owner, &foreign] {
        let mut tx = begin_write_tx(&admin, &scope(who)?).await?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "{}{}",
            vat_seed(&who.org_id, &release, true)?,
            history(&who.org_id)
        )))
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    let h = Pg::start(&owner).await?;
    let prior = h.rows(PRIOR).await?;
    h.pool.close().await;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        schema(&admin).await?;
    }
    admin.close().await;
    let mut outcomes = Vec::new();
    for (actor, interrupted) in [(&owner, false), (&foreign, true)] {
        let mut h = Pg::start(actor).await?;
        if !interrupted {
            let before = checkpoint(&h).await?;
            isolation(&h.pool, actor, &[&sibling, &foreign]).await?;
            assert_eq!(checkpoint(&h).await?, before);
        }
        assert_eq!(h.rows(PRIOR).await?, prior);
        archive::protect(&h.vault(), &actor.org_id).await?;
        let (digest, payload) = Box::pin(scenario::exercise(
            &mut h,
            interrupted,
            release.request.clone(),
        ))
        .await?;
        h.http_contract().await?;
        archive::consume(&h.vault(), &actor.org_id, &payload).await?;
        assert_eq!(
            h.get("assets.list", json!({})).await?[0]["disposed_on"],
            "2026-04-01"
        );
        outcomes.push(digest);
        h.pool.close().await;
    }
    assert_eq!(outcomes[0], outcomes[1]);
    Ok(())
}
