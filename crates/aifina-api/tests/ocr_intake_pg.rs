//! Authenticated OCR intake on PostgreSQL 19, with runtime-role recovery and EDO contention.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{
    PerOrgTokenBucket, PgFileCustody, PgPool, PgStoreError, PgTx2Hook, TenantPrologueCtx,
    edo_repo::PgEdoStore,
    metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    with_pg_custody_context, with_pg_tx_hook,
};
use aifina_store_sqlite::engines::ocr;
use aifina_testkit::{
    TestPg19, document_scenario::Call, edo_delivery_scenario::Res, ocr_attachment_scenario::*,
    ocr_intake_scenario::*,
};
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "../../aifina-testkit/tests/support/ocr_intake.rs"]
mod intake;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
const DB: &str = "intake";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
fn custody(pool: &PgPool, c: &TenantCtx) -> PgFileCustody {
    PgFileCustody::new(placement(pool, &[c]), Arc::new(PerOrgTokenBucket::new()))
}

async fn schema(pool: &PgPool) -> Res<Vec<String>> {
    let ok:bool=sqlx::query_scalar("SELECT current_user='aifina_runtime' AND current_setting('server_version_num')::int/10000=19
      AND pg_has_role(current_user,'axioma_app','USAGE') AND count(*)=2 AND bool_and(NOT rolbypassrls AND NOT rolsuper)
      FROM pg_roles WHERE rolname IN ('axioma_app','aifina_runtime')").fetch_one(pool).await?;
    assert!(ok);
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class t WHERE relnamespace='public'::regnamespace
      AND relname IN ('doc_supplier_item_map','doc_primary_dedup_idx') AND relrowsecurity AND relforcerowsecurity AND row_security_active(t.oid)
      AND 5=(SELECT count(*) FROM pg_policies p WHERE p.schemaname='public' AND p.tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
       AND ((permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%org_id%current_org_id%' AND with_check LIKE '%org_id%current_org_id%')
        OR (permissive='PERMISSIVE' AND cmd IN ('SELECT','INSERT','UPDATE','DELETE') AND policyname::text='axg_scope_'||lower(cmd))))").fetch_one(pool).await?;
    assert_eq!(count, 2);
    let rows:Vec<String>=sqlx::query_scalar("WITH targets AS (SELECT oid,relname FROM pg_class WHERE relnamespace='public'::regnamespace AND relname IN ('doc_supplier_item_map','doc_primary_dedup_idx'))
     SELECT relname||':'||pg_get_constraintdef(c.oid) FROM pg_constraint c JOIN targets t ON c.conrelid=t.oid WHERE convalidated
     UNION ALL SELECT pg_get_indexdef(indexrelid) FROM pg_index i JOIN targets t ON i.indrelid=t.oid WHERE indisvalid
     UNION ALL SELECT concat_ws('|',t.relname,a.attname,format_type(a.atttypid,a.atttypmod),a.attnotnull)
       FROM targets t JOIN pg_attribute a ON attrelid=t.oid WHERE attnum>0 AND NOT attisdropped ORDER BY 1").fetch_all(pool).await?;
    let keys = rows
        .iter()
        .filter(|s| s.contains(":FOREIGN KEY"))
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        [
            "doc_primary_dedup_idx:FOREIGN KEY (currency_code) REFERENCES ref_currency(code)",
            "doc_primary_dedup_idx:FOREIGN KEY (org_id) REFERENCES core_organization(id)",
            "doc_primary_dedup_idx:FOREIGN KEY (org_id, id) REFERENCES doc_primary_header(org_id, id)",
            "doc_primary_dedup_idx:FOREIGN KEY (org_id, supplier_party_id) REFERENCES party_party(org_id, id)",
            "doc_supplier_item_map:FOREIGN KEY (org_id) REFERENCES core_organization(id)",
            "doc_supplier_item_map:FOREIGN KEY (org_id, supplier_party_id) REFERENCES party_party(org_id, id)"
        ]
    );
    Ok(rows)
}

async fn effects(pool: &PgPool, c: &TenantCtx, org: &str) -> Res<[i64; 8]> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let row: (i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(EFFECTS)
        .bind(org)
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok([row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7])
}

async fn isolation(pg: &TestPg19, contexts: &[&TenantCtx], id: &str) -> Res {
    let (pool, bus, reads) = open(pg, contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, contexts))?;
    for &other in &contexts[1..] {
        let cas = custody(&pool, other);
        let case = Case {
            ctx: other,
            cas: &cas,
            bus: &bus,
            reads: &reads,
            root: &ocr::receipt_root()?,
        };
        with_pg_custody_context(other.clone(), false, case.isolation(id)).await?;
        assert_eq!(
            effects(&pool, other, other.org_id.as_str()).await?,
            [0, 0, 0, 1, 1, 0, 0, 0]
        );
        assert_eq!(effects(&pool, other, ORG).await?, [0; 8]);
        let mut tx = begin_write_tx(&pool, &scope(other)?).await?;
        let visible: i64 =
            sqlx::query_scalar("SELECT count(*) FROM doc_supplier_item_map WHERE org_id=$1")
                .bind(ORG)
                .fetch_one(tx.conn())
                .await?;
        assert_eq!(visible, 0);
        let changed =
            sqlx::query("UPDATE doc_supplier_item_map SET supplier_sku='Y' WHERE org_id=$1")
                .bind(ORG)
                .execute(tx.conn())
                .await?;
        assert_eq!(changed.rows_affected(), 0);
        tx.commit().await?;
        for (org, code) in [(ORG, "42501"), (other.org_id.as_str(), "23503")] {
            let mut tx = begin_write_tx(&pool, &scope(other)?).await?;
            let result=sqlx::query("INSERT INTO doc_primary_dedup_idx(org_id,id,supplier_party_id,document_number,document_date,currency_code,gross_minor,line_count,original_source,deal_fingerprint_sha256)
              VALUES($1,$2,$3,'775','2026-04-16','RUB',24400000,1,'SCAN',$4)").bind(org).bind(doc(1)).bind(PAID).bind(HASH).execute(tx.conn()).await.err().ok_or("foreign write succeeded")?;
            assert_eq!(
                result.as_database_error().and_then(|e| e.code()).as_deref(),
                Some(code)
            );
            tx.rollback().await?;
        }
    }
    pool.close().await;
    Ok(())
}

fn interrupt() -> PgTx2Hook {
    Arc::new(|tx| {
        Box::pin(async move {
            let stored:String=sqlx::query_scalar("SELECT a.ocr_result::jsonb->>'itemId' FROM doc_attachment a JOIN doc_primary_dedup_idx i ON a.org_id=i.org_id AND a.document_id=i.id
          WHERE a.org_id=$1 AND a.sha256=$2 AND i.deal_fingerprint_sha256=$3 AND i.original_source='SCAN'")
            .bind(ORG).bind(DIGEST).bind(HASH).fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
            assert_eq!(stored, "sku_01J00000000000000000000001");
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code("aifina.runtime.shutting_down", "before_commit")
                    .with_status(503),
            ))
        })
    })
}

async fn http(pg: &TestPg19, c: &TenantCtx, call: &Call, id: &str) -> Res {
    let (pool, app) = authenticated_http::open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("operator", "chief_accountant")],
        |_| {},
    )
    .await?;
    let path = "/api/v1/docs/ocr/intake";
    for expected in [false, true] {
        let (status, replay, body) = authenticated_http::http_post_as(
            &app,
            "operator",
            path,
            "http-scanner-confirmation",
            &call.body,
        )
        .await?;
        assert_eq!((status.as_u16(), replay), (201, expected));
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?["data"]["aggregateId"],
            id
        );
    }
    let cas = custody(&pool, c);
    let broken = with_pg_custody_context(
        c.clone(),
        false,
        upload(
            &cas,
            &ocr::receipt_root()?,
            c,
            b"%PDF-truncated",
            "application/pdf",
        ),
    )
    .await?;
    let mut different = call.body.clone();
    different["confirmation"]["documentId"] = json!(doc(2));
    for (key, value, status, code) in [
        (
            "foreign-scan-receipt",
            json!({"blobRef":format!("vault://sha256/{}","0".repeat(64))}),
            422,
            INVALID,
        ),
        ("conflicting-confirmation", different, 409, DUP),
        ("unavailable-decoder", broken.body, 503, UNAVAILABLE),
    ] {
        let req = Request::post(path)
            .header("Authorization", "Bearer operator")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", key)
            .body(Body::from(canonicalize_jcs_bytes(&value)?))?;
        let response = app.clone().oneshot(req).await?;
        assert_eq!(response.status().as_u16(), status);
        assert!(
            response.headers()["content-type"]
                .to_str()?
                .starts_with("application/problem+json")
        );
        let problem: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(problem["code"], code);
        assert_eq!(problem["status"], status);
        if status != 409 {
            assert_eq!(problem["detail"], "OCR intake rejected");
        }
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn hosted_scanner_recovery() -> Res {
    if intake::parent("hosted_scanner_recovery")? {
        return Ok(());
    }
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("intake", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let c = TenantCtx {
        org_id: OrgId::parse(ORG)?,
        ..ctx()
    };
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..ctx()
    };
    let foreign = ctx();
    let contexts = [&c, &sibling, &foreign];
    let admin = initialize(pg, &contexts).await?;
    let root = &ocr::receipt_root()?;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let clean = schema(&pool).await?;
    sqlx::raw_sql("DROP TABLE doc_primary_dedup_idx;
        INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;").execute(&admin).await?;
    for actor in contexts {
        let mut tx = begin_write_tx(&pool, &scope(actor)?).await?;
        sqlx::raw_sql(AssertSqlSafe(catalog(actor)?))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    let cas = custody(&pool, &c);
    let case = Case {
        ctx: &c,
        cas: &cas,
        bus: &bus,
        reads: &reads,
        root,
    };
    let (scan, mut failures) = with_pg_custody_context(c.clone(), false, case.receipts()).await?;
    with_pg_custody_context(c.clone(), false, intake::staging(&case)).await?;
    let staged = send(&bus, &c, &scan).await?;
    let id = aggregate(&staged)?;
    case.projection(&staged, true).await?;
    pool.close().await;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        let (pool, bus, reads) = open(pg, &contexts).await?;
        let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
        assert_eq!(schema(&pool).await?, clean);
        let (saved, replayed) = command(&bus, &c, scan.clone()).await?;
        assert!(replayed);
        assert_eq!(saved, id);
        assert_eq!(
            query(&reads, &c, ocr::GET, json!({"id":id})).await?["factsHash"],
            staged.data["factsHash"]
        );
        pool.close().await;
    }
    admin.close().await;
    isolation(pg, &contexts, id).await?;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let cas = custody(&pool, &c);
    let case = Case {
        ctx: &c,
        cas: &cas,
        bus: &bus,
        reads: &reads,
        root,
    };
    let call = with_pg_custody_context(c.clone(), false, case.aliases(&scan)).await?;
    assert_eq!(effects(&pool, &c, ORG).await?, [0, 0, 0, 1, 1, 0, 0, 0]);
    let failure = with_pg_tx_hook(interrupt(), send(&bus, &c, &call)).await;
    denied(failure, 503, "aifina.runtime.shutting_down")?;
    pool.close().await;
    let (pool, bus, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    assert_eq!(effects(&pool, &c, ORG).await?, [0, 0, 0, 1, 1, 0, 0, 0]);
    let lost = send(&bus, &c, &call).await?;
    assert!(!lost.idempotency_replayed);
    assert_eq!(aggregate(&lost)?, id);
    pool.close().await;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let cas = custody(&pool, &c);
    let store = PgEdoStore(
        placement(&pool, &contexts),
        Arc::new(PerOrgTokenBucket::new()),
    );
    let case = Case {
        ctx: &c,
        cas: &cas,
        bus: &bus,
        reads: &reads,
        root,
    };
    case.replay(&call, &lost).await?;
    with_pg_custody_context(c.clone(), false, case.documents(&mut failures)).await?;
    let attached =
        with_pg_custody_context(c.clone(), false, intake::compete(&case, &store, &call)).await?;
    pool.close().await;
    http(pg, &c, &call, id).await?;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let cas = custody(&pool, &c);
    with_pg_custody_context(c.clone(), false, failures.verify(&cas, &c)).await?;
    Case {
        ctx: &c,
        cas: &cas,
        bus: &bus,
        reads: &reads,
        root,
    }
    .replay(&call, &lost)
    .await?;
    let mut tx = begin_read_tx(&pool, &scope(&c)?).await?;
    let rows = sqlx::query_as(ORIGINALS)
        .bind(ORG)
        .fetch_all(tx.conn())
        .await?;
    intake::outcomes(rows, attached);
    let item:String=sqlx::query_scalar("SELECT ocr_result::jsonb->>'itemId' FROM doc_attachment WHERE org_id=$1 AND draft_id=$2 AND sha256=$3").bind(ORG).bind(id).bind(DIGEST).fetch_one(tx.conn()).await?;
    assert_eq!(item, "sku_01J00000000000000000000001");
    tx.commit().await?;
    let count = 1 + i64::from(attached);
    let drafts = count + i64::from(pdf_runtime());
    assert_eq!(
        effects(&pool, &c, ORG).await?,
        [3, count, count, drafts, drafts, 0, 0, 0]
    );
    pool.close().await;
    Ok(())
}
