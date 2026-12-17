//! Prospective year close, sensitive analytics and signed rollover on PG19.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[expect(
    dead_code,
    reason = "This contract only uses authenticated GET requests"
)]
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/close/mod.rs"]
mod close;
#[path = "support/copilot_preview.rs"]
mod copilot_preview;
#[expect(
    dead_code,
    reason = "Use just the org and period initializer from the restart fixture"
)]
#[path = "month_close_pg_restart/guards_and_upgrade.rs"]
mod guards_and_upgrade;
#[expect(
    dead_code,
    reason = "This test needs receipt IDs even when command data includes an aggregate ID"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "month_close_pg_restart/licensed_host.rs"]
mod licensed_host;
#[path = "support/pg_session.rs"]
mod pg_session;

use aifina_core::{TenantCtx, jcs_sha256_hex};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgPool, PgSemanticQuery, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    metadata_database as database,
};
use aifina_testkit::{TestPg19, document_scenario::Call};
use axum::{Router, body::Body, http::Request};
use close::{
    FINDINGS, Host, INVALID_INPUTS, Res, period,
    releases::{self, bundle, inputs},
};
use http_body_util::BodyExt;
use journal_host::*;
use licensed_bus::licensed_bus;
use licensed_host::{ensure_schema_and_orgs, open_with_payroll};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;

const DB: &str = "close_projection";
fn shared_pg() -> Res<&'static TestPg19> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    Ok(INSTANCE
        .get_or_init(|| TestPg19::start("close-projection", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?)
}
fn payroll_handler(
    eg: Arc<aifina_testkit::payroll_egress::ReceiptJournal>,
) -> Arc<dyn aifina_ports::ports::payroll::PayrollCommandHandler> {
    use aifina_config_payroll::{adapters::PayrollHandler, application::hr::HrVaultKeys};
    Arc::new(PayrollHandler::new(HrVaultKeys::derive_from_host_secret(&[0x6B; 32])).with_egress(eg))
}

struct Pg<'a> {
    admin: &'a PgPool,
    bus: &'a crate::pg_session::SessionBus,
    reads: &'a PgSemanticQuery,
    c: &'a TenantCtx,
    app: Router,
    pool: PgPool,
}
impl<'a> Pg<'a> {
    async fn new(
        admin: &'a PgPool,
        bus: &'a crate::pg_session::SessionBus,
        reads: &'a PgSemanticQuery,
        c: &'a TenantCtx,
    ) -> Res<Self> {
        let (pool, app) = authenticated_http::open_http_host(
            shared_pg()?,
            DB,
            c,
            placement,
            licensed_bus,
            &[("chief", "chief_accountant")],
            |_| {},
        )
        .await?;
        Ok(Self {
            admin,
            bus,
            reads,
            c,
            app,
            pool,
        })
    }
    async fn observer(&self) -> Res<TenantTx<'_>> {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(self.c, 1, false)?;
        Ok(TenantTx::begin(self.admin, TenantTxPrologue::read(prologue)).await?)
    }
    async fn close(self) {
        drop(self.app);
        self.pool.close().await;
    }
    async fn http(&self, key: &str, v: Value) -> Res<(u16, Value)> {
        let mut uri =
            reqwest::Url::parse(&format!("http://localhost/api/v1/metadata/views/{key}"))?;
        uri.query_pairs_mut()
            .append_pair("filters", &aifina_core::canonicalize_jcs_string(&v)?);
        let req = Request::get(
            uri.as_str()
                .strip_prefix("http://localhost")
                .ok_or("test URI")?,
        )
        .header("Authorization", "Bearer chief")
        .body(Body::empty())?;
        let response = self.app.clone().oneshot(req).await?;
        let status = response.status().as_u16();
        let body = response.into_body().collect().await?.to_bytes();
        let mut v: Value = serde_json::from_slice(&body)?;
        Ok((status, if status == 200 { v["data"].take() } else { v }))
    }
}

impl Host for Pg<'_> {
    async fn write(&self, call: Call) -> Res<(String, bool)> {
        let mut actor = self.c.clone();
        if call.key == "tax.install_pack" {
            actor.active_role_id = "org_admin".into();
        }
        let result = self
            .bus
            .dispatch(
                &actor,
                CommandEnvelope {
                    command_key: call.key.into(),
                    idempotency_key: call.idempotency,
                    payload: call.body,
                },
            )
            .await
            .map_err(|e| format!("{} {e}", call.key))?;
        Ok((
            result.cmd_receipt_id.to_string(),
            result.idempotency_replayed,
        ))
    }
    async fn read(&self, key: &str, mut v: Value) -> Res<(u16, Value)> {
        if matches!(key, "analytics.month_close_osv" | FINDINGS) {
            return self.http(key, v).await;
        }
        let limit = v
            .as_object_mut()
            .and_then(|o| o.remove("limit"))
            .and_then(|l| l.as_u64())
            .unwrap_or(5000);
        let req = QueryRequest {
            view_key: key.into(),
            filters: v,
            limit: limit.try_into()?,
            cursor: None,
        };
        match self.reads.execute(self.c, req).await {
            Ok(page) => Ok((200, page.data)),
            Err(e) => Ok((e.status, serde_json::to_value(e)?)),
        }
    }
    async fn rows(&self, sql: &'static str) -> Res<Vec<String>> {
        let sql = sql.replace("hex(pack_bytes)", "encode(pack_bytes,'hex')");
        let mut tx = self.observer().await?;
        let rows = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.c.org_id.as_str())
            .fetch_all(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(rows)
    }
    async fn hash(&self) -> Res<String> {
        let mut tx = self.observer().await?;
        let mut data = Vec::new();
        for (table, order) in close::TABLES {
            let sql = sqlx::AssertSqlSafe(format!(
                "SELECT encode(sha256(convert_to(row_to_json(t)::text,'UTF8')),'hex') FROM {table} t WHERE org_id=$1 ORDER BY {order}"
            ));
            let rows: Vec<String> = sqlx::query_scalar(sql)
                .bind(self.c.org_id.as_str())
                .fetch_all(tx.conn())
                .await?;
            data.push((table, rows));
        }
        tx.commit().await?;
        Ok(jcs_sha256_hex(&data)?)
    }
}

fn expect_sqlstate(result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>, code: &str) -> Res {
    let err = result.err().ok_or("forbidden SQL statement succeeded")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(code),
        "{err}"
    );
    Ok(())
}

async fn isolation(pool: &PgPool, a: &TenantCtx, b: &TenantCtx, sibling: &TenantCtx) -> Res {
    for (actor, visible) in [(a, 2_i64), (b, 0), (sibling, 0)] {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(actor, 1, false)?;
        let mut tx = TenantTx::begin(pool, TenantTxPrologue::write(prologue)).await?;
        tx.assert_write_admission().await?;
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM tax_pack_install WHERE org_id=$1")
                .bind(a.org_id.as_str())
                .fetch_one(tx.conn())
                .await?;
        assert_eq!(count, visible);
        let protected:bool=sqlx::query_scalar("SELECT relrowsecurity AND relforcerowsecurity AND
            has_table_privilege(current_user,oid,'SELECT') AND has_table_privilege(current_user,oid,'UPDATE') AND has_table_privilege(current_user,oid,'INSERT') AND pg_has_role(current_user,'axioma_app','MEMBER')
            FROM pg_class WHERE oid='tax_pack_install'::regclass").fetch_one(tx.conn()).await?;
        assert!(protected);
        let guards:i64=sqlx::query_scalar("SELECT count(*) FROM pg_policies
            WHERE tablename='tax_pack_install' AND 'axioma_app'=ANY(roles) AND
             ((permissive='RESTRICTIVE' AND qual LIKE '%current_org_id%' AND with_check LIKE '%current_org_id%')
              OR (permissive='PERMISSIVE' AND cmd IN ('SELECT','INSERT','UPDATE')))")
            .fetch_one(tx.conn()).await?;
        assert!(guards >= 4);
        if visible == 0 {
            let update =
                sqlx::query("UPDATE tax_pack_install SET status='ROLLED_BACK' WHERE org_id=$1")
                    .bind(a.org_id.as_str())
                    .execute(tx.conn())
                    .await?;
            assert_eq!(update.rows_affected(), 0);
            let denied = sqlx::query(
                "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
                 VALUES ('set_01J00000000000000000000999',$1,1,'test','{}','json',1,1)",
            )
            .bind(a.org_id.as_str())
            .execute(tx.conn())
            .await;
            expect_sqlstate(denied, "42501")?;
        } else {
            let immutable =
                sqlx::query("UPDATE tax_pack_install SET pack_bytes=pack_bytes WHERE org_id=$1")
                    .bind(a.org_id.as_str())
                    .execute(tx.conn())
                    .await;
            expect_sqlstate(immutable, "55000")?;
        }
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test]
async fn sealed_close_and_release_rollover_survive_pg_restart() -> Res {
    let pg = shared_pg()?;
    let (a, b) = (ctx(), ctx());
    let contexts = [&a, &b];
    let at = jiff::Timestamp::now().as_second();
    let packs = [bundle(at, 1)?, bundle(at, 2)?];
    let admin = ensure_schema_and_orgs(pg, &contexts, 42, 7).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(close::seed(&a.org_id, true, &packs)?))
        .execute(&admin)
        .await?;
    let (pool, bus, reads) = open_with_payroll(pg, &contexts, Arc::default()).await?;
    let oracle = Pg::new(&admin, &bus, &reads, &a).await?;
    let twin = Pg::new(&admin, &bus, &reads, &b).await?;
    oracle.invalid(FINDINGS, period(), INVALID_INPUTS).await?;
    let receipts = Box::pin(close::exercise(&oracle, &twin, &packs[0])).await?;
    let mut snapshot = oracle.observer().await?;
    for pass in 0..2 {
        let row: String = sqlx::query_scalar(releases::ACTIVE_PAIR)
            .bind(a.org_id.as_str())
            .fetch_one(snapshot.conn())
            .await?;
        releases::assert_pinned(&row, &packs[0])?;
        if pass == 0 {
            releases::rollover(&oracle, &packs[0], &packs[1]).await?;
        }
    }
    snapshot.commit().await?;
    copilot_preview::copilot_preview(&oracle.app, "chief", close::filters("RSBU")).await?;
    twin.write(inputs("foreign", &packs[1].digest, true, true)?)
        .await?;
    twin.invalid(FINDINGS, period(), INVALID_INPUTS).await?;
    let mut sibling = ctx();
    sibling.tenant_id = a.tenant_id.clone();
    database::seed_pg_org_and_accounts(
        &admin,
        sibling.tenant_id.as_str(),
        sibling.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    isolation(&pool, &a, &b, &sibling).await?;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&b, 1, false)?;
    let mut tx = TenantTx::begin(&admin, TenantTxPrologue::write(prologue)).await?;
    let bad_fk =
        close::releases::CORRUPT.replace(",1,p.id,", ",1,'pkg_01J00000000000000000000222',");
    let err = sqlx::query(sqlx::AssertSqlSafe(bad_fk))
        .bind(b.org_id.as_str())
        .bind(&packs[1].digest)
        .execute(tx.conn())
        .await;
    expect_sqlstate(err, "23503")?;
    tx.rollback().await?;
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&b, 1, false)?;
    let mut tx = TenantTx::begin(&admin, TenantTxPrologue::write(prologue)).await?;
    let added = sqlx::query(close::releases::CORRUPT)
        .bind(b.org_id.as_str())
        .bind(&packs[1].digest)
        .execute(tx.conn())
        .await?;
    assert_eq!(added.rows_affected(), 1);
    tx.commit().await?;
    close::releases::damaged(&twin).await?;
    oracle.close().await;
    twin.close().await;
    drop((bus, reads));
    pool.close().await;
    admin.close().await;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    let (pool, bus, reads) = open_with_payroll(pg, &[&a], Arc::default()).await?;
    let opened = Pg::new(&admin, &bus, &reads, &a).await?;
    close::restart(&opened, &packs, receipts).await?;
    opened.close().await;
    pool.close().await;
    admin.close().await;
    Ok(())
}
