//! Built-in Enterprise package and its hot lifecycle on both data planes.
#![forbid(unsafe_code)]
use seated_bus::seat;
#[path = "enterprise_vertical_dual_db/artifacts.rs"]
mod artifacts;
#[path = "support/journal_command.rs"]
mod journal_host;
#[path = "support/seat_client.rs"]
mod seat_client;
use seat_client::license as licensed_bus;
#[path = "enterprise_vertical_dual_db/legacy_host.rs"]
mod legacy_host;
#[path = "support/seated_bus.rs"]
mod seated_bus;
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_testkit::human_ctx;
use aifina_wasm_host::{DeploymentProfile, WasmHostRuntime};
use legacy_host::{LocalEnterprise, Package};
use serde_json::{Value, json};
use std::sync::Arc;
use zeroize::Zeroizing;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PROJECT: &str = "prj_01J00000000000000000000001";
const CONTRACT: &str = "ctr_01J00000000000000000000002";
const STAGE: &str = "csg_01J00000000000000000000003";
const ITEM: &str = "sku_01J00000000000000000000004";
const DOC: &str = "doc_01J00000000000000000000005";
const SAVE: &str = "ent.order.save";
const AT: i64 = 1_800_000_000_000;

fn package() -> Test<Package> {
    let host = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    Ok(Package::compile(
        &host,
        &artifacts::release_component()?,
        "2026-12-01T00:00:00Z",
    )?)
}

async fn write(
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    k: &str,
    v: Value,
) -> Result<(), ProblemDetails> {
    let env = CommandEnvelope {
        command_key: k.into(),
        payload: v,
        idempotency_key: CommandReceiptId::generate().to_string(),
    };
    bus.dispatch(ctx, env).await.map(|_| ())
}
async fn read(
    q: &dyn SemanticQuery,
    ctx: &TenantCtx,
    k: &str,
    v: Value,
) -> Result<Value, ProblemDetails> {
    q.execute(
        ctx,
        QueryRequest {
            view_key: k.into(),
            filters: v,
            limit: 1,
            cursor: None,
        },
    )
    .await
    .map(|r| r.data)
}
fn order(n: u8, month: u8, qty: &str, release: bool, rev: i64) -> Value {
    json!({"id":format!("ord_01J0000000000000000000000{n}"),"stageId":STAGE,"economicDate":format!("2026-{month:02}-07"),
        "expectedRevision":rev,"release":release,"lines":[{"itemId":ITEM,"quantity":qty}]})
}
fn operation(enabled: bool) -> Value {
    json!({"slot":"conf:enterprise","enabled":enabled})
}
fn error(e: ProblemDetails, status: u16, code: &str) {
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
}
fn reference() -> Value {
    json!({"id":PROJECT})
}

async fn scenario(bus: &dyn CommandBus, q: &dyn SemanticQuery, ctx: &TenantCtx) -> Test {
    let mut admin = ctx.clone();
    admin.active_role_id = "org_admin".into();
    let status = async || read(q, ctx, "ent.status", json!({})).await;
    assert_eq!(
        status().await?,
        json!({"status":"READ_ONLY","capabilities":[]})
    );
    error(
        write(bus, ctx, "ent.configure", operation(true))
            .await
            .err()
            .ok_or("command unexpectedly accepted")?,
        403,
        "aifina.authz.access_denied",
    );
    write(bus, &admin, "ent.configure", operation(true)).await?;
    assert_eq!(
        status().await?,
        json!({"status":"ACTIVE","capabilities":["ent:project@1.0","ent:contract@1.0","ent:reserve@1.0","ent:price@1.0"]})
    );
    for (key, v) in [
        ("ent.project.create", json!({"id":PROJECT,"name":"Harbor"})),
        (
            "ent.contract.create",
            json!({"id":CONTRACT,"projectId":PROJECT}),
        ),
        (
            "ent.stage.create",
            json!({"id":STAGE,"contractId":CONTRACT}),
        ),
        ("ent.invoice.link", json!({"docId":DOC,"projectId":PROJECT})),
        (SAVE, order(1, 1, "800000000000", false, 0)),
        (SAVE, order(2, 2, "600000000000", true, 0)),
        (SAVE, order(3, 3, "500000000000", false, 0)),
    ] {
        write(bus, ctx, key, v)
            .await
            .map_err(|e| format!("{key}: {e:?}"))?;
    }
    let report = async || read(q, ctx, "ent_stock_reserve", json!({"itemId":ITEM})).await;
    assert_eq!(
        report().await?["buckets"],
        json!([
        {"month":"2026-01-01","qtyMicro":"8000000"},{"month":"2026-02-01","qtyMicro":"2000000"},
        {"month":"2026-03-01","qtyMicro":"7000000"},{"month":"9999-12-01","qtyMicro":"7000000"}])
    );
    for qty in ["0", "-100000", "1", "922337203685477580800000"] {
        error(
            write(bus, ctx, SAVE, order(1, 1, qty, false, 1))
                .await
                .err()
                .ok_or("command unexpectedly accepted")?,
            422,
            "aifina.enterprise.invalid",
        );
    }
    error(
        write(bus, ctx, SAVE, order(4, 4, "100000", false, 0))
            .await
            .err()
            .ok_or("command unexpectedly accepted")?,
        409,
        "aifina.enterprise.period_locked",
    );
    // March would be positive, but February would go negative.
    error(
        write(bus, ctx, SAVE, order(1, 1, "500000000000", false, 1))
            .await
            .err()
            .ok_or("command unexpectedly accepted")?,
        409,
        "aifina.enterprise.block_strict_pit",
    );
    write(bus, ctx, SAVE, order(1, 1, "600000000000", false, 1)).await?;
    error(
        write(bus, ctx, SAVE, order(1, 1, "700000000000", false, 1))
            .await
            .err()
            .ok_or("command unexpectedly accepted")?,
        409,
        "aifina.enterprise.revision",
    );
    assert_eq!(
        report().await?["buckets"],
        json!([
        {"month":"2026-01-01","qtyMicro":"6000000"},{"month":"2026-02-01","qtyMicro":"0"},
        {"month":"2026-03-01","qtyMicro":"5000000"},{"month":"9999-12-01","qtyMicro":"5000000"}])
    );
    write(bus, &admin, "ent.configure", operation(false)).await?;
    error(
        write(bus, ctx, SAVE, json!({}))
            .await
            .err()
            .ok_or("command unexpectedly accepted")?,
        409,
        "aifina.enterprise.read_only",
    );
    assert_eq!(
        read(q, ctx, "ent.reference", reference()).await?,
        json!({"archived":true,"id":PROJECT,"name":"Harbor"})
    );
    write(bus, &admin, "ent.configure", operation(true)).await?;
    assert_eq!(
        read(q, ctx, "ent.reference", reference()).await?,
        json!({"archived":false,"id":PROJECT,"name":"Harbor"})
    );
    write(bus, &admin, "ent.configure", operation(false)).await?;
    Ok(())
}

fn base_commands() -> [(&'static str, Value); 4] {
    [
        ("register.period.open", json!({"date":"2026-01-01"})),
        ("register.period.open", json!({"date":"2026-02-01"})),
        ("register.period.open", json!({"date":"2026-03-01"})),
        (
            "doc.draft.create",
            json!({"docId":DOC,"docType":"SALES_INVOICE","directionId":"dir_01J00000000000000000000011","economicDate":"2026-01-07","currency":"USD"}),
        ),
    ]
}

#[tokio::test]
async fn encrypted_orders_and_tombstones() -> Test {
    use aifina_store_sqlite::adapters::metadata::{apply_metadata_migration, dispatch};
    let mut ctx = human_ctx("chief_accountant");
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("orders.aifina");
    let dek = Zeroizing::new([47; 32]);
    let open = || {
        SqliteLifecycleHost::open(
            path.clone(),
            &dek,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            1,
        )
    };
    let host = Arc::new(open()?);
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    apply_metadata_migration(conn)?;
    conn.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,'NODE_A');")?;
    conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,1,'Co','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
    for (key, payload) in base_commands() {
        ctx.correlation_id = CommandReceiptId::generate();
        dispatch(
            conn,
            &ctx,
            key,
            &payload,
            ctx.correlation_id.as_str(),
            AT,
            false,
        )?;
    }
    conn.execute_batch(&package()?.installation_sql(false, AT)?)?;
    tx.commit()?;
    let engine = LocalEnterprise(host, || AT);
    scenario(&engine, &engine, &ctx).await?;
    let mut check = engine.0.begin_immediate_write().await?;
    aifina_ports::DualDbSqlTx::verify_org(&mut check, &ctx).await?;
    verify_movements(&mut check, &ctx).await?;
    let failure = check
        .conn()?
        .execute(
            "UPDATE ent_project SET name='forbidden' WHERE id=?1",
            [PROJECT],
        )
        .unwrap_err();
    assert_eq!(
        failure.sqlite_error().map(|e| e.extended_code),
        Some(rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER)
    );
    check.commit()?;
    drop(engine);
    let restored = LocalEnterprise(Arc::new(open()?), || AT);
    assert_eq!(
        read(&restored, &ctx, "ent.reference", reference()).await?["name"],
        "Harbor"
    );
    Ok(())
}

use aifina_store_pg::{
    PgPool, PgSemanticQuery, PlacementRouter, TenantPrologueCtx, begin_write_tx, metadata_database,
};
use aifina_testkit::TestPg19;
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use std::sync::OnceLock;
use tower::ServiceExt;

#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "support/placement.rs"]
mod placement;
const DB: &str = "enterprise";
fn placement(pool: &PgPool, contexts: &[&TenantCtx]) -> Arc<PlacementRouter> {
    placement::placement_in(pool, contexts, DB)
}
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();

#[tokio::test]
async fn tenant_orders_and_archived_invoice_http() -> Test {
    let pg = PG
        .get_or_init(|| TestPg19::start("enterprise", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin")).await?;
    sqlx::raw_sql(include_str!(
        "../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await?;
    sqlx::raw_sql("ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime'")
        .execute(&admin)
        .await?;
    metadata_database::apply_dp_ddl(&admin).await?;
    aifina_store_pg::adapters::metadata::apply_metadata_migration(&admin).await?;
    let ctx = human_ctx("chief_accountant");
    let other = human_ctx("chief_accountant");
    for c in [&ctx, &other] {
        metadata_database::seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let pool = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime")).await?;
    let router = placement(&pool, &[&ctx, &other]);
    let bus = seated_bus::SeatedBus::open(router.clone(), &ctx, true).await?;
    let q = PgSemanticQuery::new(router);
    for (key, v) in base_commands() {
        write(&bus, &ctx, key, v).await?;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(package()?.installation_sql(true, AT)?))
        .execute(&admin)
        .await?;
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM pg_class WHERE relname LIKE 'ent\\_%' AND relkind='r' AND relrowsecurity AND relforcerowsecurity").fetch_one(&admin).await?;
    assert_eq!(count, 8);
    scenario(&bus, &q, &ctx).await?;
    assert_eq!(
        read(&q, &ctx, "ent.reference", reference()).await?,
        json!({"id":PROJECT,"name":"Harbor","archived":true})
    );
    error(
        read(&q, &other, "ent.reference", reference())
            .await
            .unwrap_err(),
        404,
        "aifina.enterprise.not_found",
    );
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)?;
    let mut tx = begin_write_tx(&pool, &prologue).await?;
    verify_movements(&mut tx, &ctx).await?;
    let failure = sqlx::query("UPDATE ent_project SET name='forbidden' WHERE id=$1")
        .bind(PROJECT)
        .execute(tx.conn())
        .await
        .unwrap_err();
    assert_eq!(
        failure
            .as_database_error()
            .and_then(|e| e.code())
            .as_deref(),
        Some("42501")
    );
    tx.rollback().await?;
    pool.close().await;
    let (_pool, app) = http_host::host(pg, &ctx).await?;
    let path =
        format!("/api/v1/metadata/views/ent.reference?filters=%7B%22id%22%3A%22{PROJECT}%22%7D");
    let request = Request::get(path)
        .header("Authorization", "Bearer metadata-session")
        .body(Body::empty())?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["data"],
        json!({"id":PROJECT,"name":"Harbor","archived":true})
    );
    let header =
        axum::http::HeaderValue::from_str(&aifina_core::canonicalize_jcs_string(&bus.grant)?)?;
    let app = app.layer(axum::middleware::map_request(
        move |mut req: Request<Body>| {
            req.headers_mut().insert("x-seat-grant", header.clone());
            async move { req }
        },
    ));
    let (status, _, bytes) = http_host::post(
        &app,
        "/api/v1/metadata/commands/ent.order.save",
        "disabled-enterprise-order",
        &order(1, 1, "700000000000", false, 2),
    )
    .await?;
    let problem: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, 409, "{problem}");
    assert_eq!(problem["code"], "aifina.enterprise.read_only");
    assert_eq!(problem["status"], 409);
    Ok(())
}

async fn verify_movements(db: &mut impl aifina_ports::DualDbSqlTx, c: &TenantCtx) -> Test {
    let args = || vec![c.tenant_id.as_str().into(), c.org_id.as_str().into()];
    let rows=db.query_rows("SELECT economic_date,qty_micro,active,row_version,substr(id,1,4) AS prefix FROM ent_acc_stock_reserve_mov
        WHERE tenant_id=$1 AND org_id=$2 ORDER BY economic_date,active",args()).await?;
    let expect = [
        ("2026-01-07", 8000000, false, 2),
        ("2026-01-07", 6000000, true, 1),
        ("2026-02-07", -6000000, true, 1),
        ("2026-03-07", 5000000, true, 1),
    ];
    assert_eq!(rows.len(), 4);
    for (row, want) in rows.iter().zip(expect) {
        assert_eq!(row.text("prefix")?, "arm_");
        assert_eq!(
            (
                row.text("economic_date")?,
                row.i("qty_micro")?,
                row.b("active")?,
                row.i("row_version")?
            ),
            want
        );
    }
    let orders = db.query_rows("SELECT lines,row_version FROM ent_sales_order WHERE tenant_id=$1 AND org_id=$2 ORDER BY economic_date",args()).await?;
    assert_eq!(orders.len(), 3);
    assert_eq!(orders[0].i("row_version")?, 2);
    assert_eq!(
        orders[0].text("lines")?,
        r#"[{"itemId":"sku_01J00000000000000000000004","quantity":"600000000000"}]"#
    );
    assert_eq!(orders[1].i("row_version")?, 1);
    assert_eq!(orders[2].i("row_version")?, 1);
    let links=db.query_rows("SELECT target_id FROM cst_module_link WHERE org_id=$1 AND source_id=$2 AND source_entity='doc.sales_invoice' AND link_name='ent_project'",
        vec![c.org_id.as_str().into(),DOC.into()]).await?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].text("target_id")?, PROJECT);
    Ok(())
}
