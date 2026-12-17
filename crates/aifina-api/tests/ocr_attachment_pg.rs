//! Runtime-role PostgreSQL upgrade, attachment recovery and authenticated HTTP checks.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{
    PerOrgTokenBucket, PgFileCustody, PgPool, PgTx2Hook, TenantPrologueCtx, adapters::tax::migrate,
    begin_write_tx, metadata_database as database, with_pg_custody_context, with_pg_tx_hook,
};
use aifina_store_sqlite::engines::ocr;
use aifina_testkit::{
    TestPg19, document_scenario::Call, edo_delivery_scenario::Res, ocr_attachment_scenario::*,
};
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use tower::ServiceExt;

#[path = "support/authenticated_http.rs"]
mod authenticated_http;

#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

const DB: &str = "ocr";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();

async fn request(
    app: &Router,
    call: Option<&Call>,
    id: &str,
    status: u16,
    code: &str,
) -> Res<Value> {
    let req = if let Some(c) = call {
        Request::post("/api/v1/docs/ocr/intake")
            .header("Idempotency-Key", &c.idempotency)
            .header("Content-Type", "application/json")
            .header("Authorization", "Bearer operator")
            .body(Body::from(canonicalize_jcs_bytes(&c.body)?))?
    } else {
        Request::get(format!("/api/v1/docs/ocr/drafts/{id}"))
            .header("Authorization", "Bearer operator")
            .body(Body::empty())?
    };
    let reply = app.clone().oneshot(req).await?;
    let actual = reply.status().as_u16();
    let media = reply.headers()["content-type"].to_str()?.to_owned();
    let raw = reply.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(actual, status, "{body}");
    if !code.is_empty() {
        assert!(media.starts_with("application/problem+json"));
        assert_eq!(body["code"], code);
        assert_eq!(body["status"], status);
    }
    Ok(body)
}

async fn authenticated_intake(
    pg: &TestPg19,
    ctx: &TenantCtx,
    original: &Call,
    expected: &str,
) -> Res {
    let (pool, app) = authenticated_http::open_http_host(
        pg,
        DB,
        ctx,
        placement,
        |bus, _| Ok(bus),
        &[("operator", "chief_accountant")],
        |_| {},
    )
    .await?;
    let mut first = original.clone();
    first.idempotency.push_str("-http");
    let ok = request(&app, Some(&first), "", 201, "").await?;
    let id = ok["data"]["aggregateId"]
        .as_str()
        .ok_or("missing receipt")?;
    assert_eq!(id, expected);
    let (status, replayed, raw) = authenticated_http::http_post_as(
        &app,
        "operator",
        "/api/v1/docs/ocr/intake",
        &first.idempotency,
        &first.body,
    )
    .await?;
    assert_eq!((status.as_u16(), replayed), (201, true));
    assert_eq!(serde_json::from_slice::<Value>(&raw)?, ok);
    check(
        &request(&app, None, id, 200, "").await?["data"],
        PAID,
        false,
    )?;
    request(&app, None, &doc(99), 404, "aifina.resource.not_found").await?;
    let other = confirm(intake(&pool, ctx, "two").await?, 1);
    let conflict = request(&app, Some(&other), "", 409, DUP).await?;
    assert_eq!(conflict["detail"], "POSSIBLE_DUPLICATE_HARD_BLOCK");
    let mut wrong = first;
    wrong.body["supplierPartyId"] = json!(OTHER);
    wrong.idempotency.push_str("-other");
    request(&app, Some(&wrong), "", 422, INVALID).await?;
    let mut forged = intake(&pool, ctx, "forged").await?;
    forged.body["evidence"] = json!({"qr":"unsafe"});
    request(&app, Some(&forged), "", 422, INVALID).await?;
    assert_eq!(&counts(&pool, ctx).await?[..8], [1, 1, 2, 1, 1, 1, 1, 0]);
    pool.close().await;
    Ok(())
}

fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}

async fn catalog(pool: &PgPool) -> Res<Vec<String>> {
    let tables = [
        "doc_primary_header",
        "doc_primary_line",
        "doc_supplier_item_map",
        "doc_primary_dedup_idx",
    ];
    let role: bool = sqlx::query_scalar(
        "SELECT current_setting('server_version_num')::int/10000=19
        AND current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','USAGE')
        AND count(*)=2 AND bool_and(NOT rolbypassrls AND NOT rolsuper)
        FROM pg_roles WHERE rolname IN ('aifina_runtime','axioma_app')",
    )
    .fetch_one(pool)
    .await?;
    assert!(role);
    let protected: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class t
        WHERE relnamespace='public'::regnamespace AND relname::text=ANY($1)
        AND relrowsecurity AND relforcerowsecurity AND row_security_active(t.oid)
        AND 5=(SELECT count(*) FROM pg_policies WHERE schemaname='public' AND tablename=t.relname
          AND roles=ARRAY['axioma_app']::name[] AND (
          (permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%org_id%current_org_id%'
            AND with_check LIKE '%org_id%current_org_id%') OR
          (permissive='PERMISSIVE' AND policyname::text=('axg_scope_'||lower(cmd))
            AND cmd IN ('SELECT','INSERT','UPDATE','DELETE'))))",
    )
    .bind(&tables[..])
    .fetch_one(pool)
    .await?;
    assert_eq!(protected, 4);
    let ddl: Vec<String> = sqlx::query_scalar(
        "WITH target AS (
        SELECT oid,relname FROM pg_class WHERE relnamespace='public'::regnamespace AND relname::text=ANY($1))
        SELECT concat_ws('|',t.relname,a.attname,format_type(a.atttypid,a.atttypmod),a.attnotnull)
          FROM target t JOIN pg_attribute a ON attrelid=t.oid WHERE attnum>0 AND NOT attisdropped
        UNION ALL SELECT pg_get_indexdef(indexrelid) FROM pg_index JOIN target t ON indrelid=t.oid WHERE indisvalid
        UNION ALL SELECT t.relname||':'||pg_get_constraintdef(c.oid)
          FROM pg_constraint c JOIN target t ON conrelid=t.oid WHERE convalidated ORDER BY 1",
    )
        .bind(&tables[..]).fetch_all(pool).await?;
    for (table, field, parent) in [
        ("doc_primary_header", "id", "doc_header"),
        ("doc_primary_line", "document_id", "doc_primary_header"),
        ("doc_supplier_item_map", "supplier_party_id", "party_party"),
        ("doc_primary_dedup_idx", "supplier_party_id", "party_party"),
        ("doc_primary_dedup_idx", "id", "doc_primary_header"),
    ] {
        assert!(ddl.contains(&format!(
            "{table}:FOREIGN KEY (org_id) REFERENCES core_organization(id)"
        )));
        assert!(ddl.contains(&format!(
            "{table}:FOREIGN KEY (org_id, {field}) REFERENCES {parent}(org_id, id)"
        )));
    }
    for table in ["doc_primary_header", "doc_primary_dedup_idx"] {
        assert!(ddl.contains(&format!(
            "{table}:FOREIGN KEY (currency_code) REFERENCES ref_currency(code)"
        )));
    }
    assert!(ddl.iter().any(
        |d| d.starts_with("CREATE UNIQUE INDEX doc_supplier_item_map_alias_uq ")
            && d.ends_with("(org_id, supplier_party_id, raw_name_blake3_hex, okei_group_code)")
    ));
    assert!(ddl.iter().any(
        |d| d.starts_with("CREATE INDEX doc_primary_fingerprint_idx ")
            && d.ends_with("(org_id, deal_fingerprint_sha256)")
    ));
    Ok(ddl)
}

async fn intake(pool: &PgPool, c: &TenantCtx, tag: &str) -> Res<Call> {
    let cas = PgFileCustody::new(placement(pool, &[c]), Arc::new(PerOrgTokenBucket::new()));
    with_pg_custody_context(
        c.clone(),
        false,
        scan(&cas, &ocr::receipt_root()?, c, tag, PAID, 24400000),
    )
    .await
}

async fn populate(pool: &PgPool, c: &TenantCtx, n: usize) -> Res {
    // Bootstrap owns the organization and global currencies. Tenant data uses the runtime role.
    let fixture = seed(c);
    let org = c.org_id.as_str();
    let parties = fixture.find("INSERT INTO party_party").ok_or("parties")?;
    let request = fixture
        .find("INSERT INTO trs_payment_request")
        .ok_or("request")?;
    let graph = primary(n, 775, 16, 24400000, 1, "RUB", PAID)?.replace(ORG, org);
    // PG treasury_scope requires the immutable budget dimensions before the paid request.
    let rows = format!("{}
        INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
          VALUES('{org}','dir_01J00000000000000000000001',1,'Main','main',TRUE,'/');
        INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
          VALUES('{org}','art_01J00000000000000000000001',1,'Rent','rent',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100');
        INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
          VALUES('{org}','lim_01J00000000000000000000001','dir_01J00000000000000000000001','art_01J00000000000000000000001','2026-04');
        {}{graph}", &fixture[parties..request], &fixture[request..]);
    let mut tx = begin_write_tx(pool, &scope(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(rows))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(())
}

const STAGED: [i64; 10] = [1, 1, 2, 1, 0, 0, 0, 0, 1, 1];

async fn counts(pool: &PgPool, c: &TenantCtx) -> Res<Vec<i64>> {
    let mut tx = begin_write_tx(pool, &scope(c)?).await?;
    let counts = sqlx::query_scalar(
        "SELECT ARRAY[
        (SELECT count(*) FROM doc_primary_header WHERE org_id=$1),
        (SELECT count(*) FROM doc_primary_line WHERE org_id=$1),
        (SELECT count(*) FROM doc_supplier_item_map WHERE org_id=$1),
        (SELECT count(*) FROM doc_draft_entry WHERE org_id=$1 AND source='OCR'),
        (SELECT count(*) FROM doc_primary_dedup_idx WHERE org_id=$1),
        (SELECT count(*) FROM doc_attachment WHERE org_id=$1),
        (SELECT count(*) FROM sys_audit_record WHERE org_id=$1 AND action='OCR_ORIGINAL_ATTACHED'),
        (SELECT count(*) FROM fin_journal_entry WHERE org_id=$1),
        (SELECT count(*) FROM cmd_receipt WHERE org_id=$1),
        (SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic='docs.ocr_intake')]",
    )
    .bind(ORG)
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(counts)
}

async fn isolation(pg: &TestPg19, contexts: &[&TenantCtx], id: &str) -> Res {
    let (pool, bus, reads) = open(pg, contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, contexts))?;
    let forged = TenantCtx {
        tenant_id: contexts[2].tenant_id.clone(),
        ..contexts[0].clone()
    };
    let denial = draft(&reads, &forged, id)
        .await
        .err()
        .ok_or("forged tenant")?;
    assert_eq!(denial.status, 403, "{denial}");
    let insert = "INSERT INTO doc_primary_dedup_idx(org_id,id,supplier_party_id,document_number,
        document_date,currency_code,gross_minor,line_count,original_source,deal_fingerprint_sha256)
        VALUES($1,$2,$3,'775','2026-04-16','RUB',24400000,1,'SCAN',$4)";
    for &other in &contexts[1..] {
        populate(&pool, other, 2).await?;
        let scan = intake(&pool, other, "one").await?;
        let err = send(&bus, other, &confirm(scan.clone(), 1))
            .await
            .err()
            .ok_or("foreign attach")?;
        assert_eq!(err.status, 404, "{err}");
        let (own, replay) = command(&bus, other, confirm(scan, 2)).await?;
        assert!(!replay);
        assert_eq!(
            query(&reads, other, ocr::GET, json!({"id":own})).await?["orgId"],
            json!(other.org_id)
        );
        let read = draft(&reads, other, id).await.err().ok_or("foreign read")?;
        assert_eq!(read.status, 404, "{read}");
        assert_eq!(counts(&pool, other).await?, [0; 10]);
        let mut tx = begin_write_tx(&pool, &scope(other)?).await?;
        let hidden =
            sqlx::query("UPDATE doc_primary_dedup_idx SET original_source='EDO' WHERE org_id=$1")
                .bind(ORG)
                .execute(tx.conn())
                .await?;
        assert_eq!(hidden.rows_affected(), 0);
        let duplicate = sqlx::query(
            "UPDATE doc_supplier_item_map SET supplier_party_id=$1
            WHERE org_id=$2 AND supplier_party_id=$3",
        )
        .bind(PAID)
        .bind(other.org_id.as_str())
        .bind(OTHER)
        .execute(tx.conn())
        .await
        .err()
        .ok_or("duplicate alias")?;
        let detail = duplicate
            .as_database_error()
            .ok_or("missing alias violation")?;
        assert_eq!(detail.code().as_deref(), Some("23505"));
        assert_eq!(detail.constraint(), Some("doc_supplier_item_map_alias_uq"));
        tx.rollback().await?;
        for (org, n, state) in [
            (ORG, 1, "42501"),
            (other.org_id.as_str(), 1, "23503"),
            (other.org_id.as_str(), 2, "23505"),
        ] {
            let mut tx = begin_write_tx(&pool, &scope(other)?).await?;
            let e = sqlx::query(insert)
                .bind(org)
                .bind(doc(n))
                .bind(PAID)
                .bind(HASH)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("invalid insert")?;
            assert_eq!(
                e.as_database_error().and_then(|d| d.code()).as_deref(),
                Some(state),
                "{e}"
            );
            tx.rollback().await?;
        }
    }
    pool.close().await;
    Ok(())
}

async fn interrupt(
    admin: &PgPool,
    bus: &crate::pg_session::SessionBus,
    c: &TenantCtx,
    call: &Call,
) -> Res {
    // Terminate only this command's backend, after observing both uncommitted writes.
    let killer = admin.clone();
    let killed = Arc::new(AtomicBool::new(false));
    let observed = killed.clone();
    let cut: PgTx2Hook = Arc::new(move |tx| {
        let observed = observed.clone();
        let killer = killer.clone();
        Box::pin(async move {
            let backend = |e: sqlx::Error| aifina_store_pg::PgStoreError::Backend(e.to_string());
            let pid: i32 = sqlx::query_scalar(
                "SELECT pg_backend_pid() FROM doc_attachment a
                JOIN doc_primary_dedup_idx i ON i.org_id=a.org_id AND i.id=a.document_id
                WHERE a.org_id=$1 AND i.deal_fingerprint_sha256=$2",
            )
            .bind(ORG)
            .bind(HASH)
            .fetch_one(tx.conn())
            .await
            .map_err(backend)?;
            let stopped: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1,5000)")
                .bind(pid)
                .fetch_one(&killer)
                .await
                .map_err(backend)?;
            observed.store(stopped, Ordering::SeqCst);
            Ok(())
        })
    });
    let failure = with_pg_tx_hook(cut, send(bus, c, call))
        .await
        .err()
        .ok_or("commit after disconnect")?;
    assert!(killed.load(Ordering::SeqCst), "{failure}");
    Ok(())
}

#[tokio::test]
async fn pg_attachment_recovery() -> Res {
    // Bind the receipt mount in a child before Tokio starts any threads.
    if std::env::var_os("OCR_PG_CHILD").is_none() {
        let root = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .env("AIFINA_OCR_SCAN_RECEIPTS", root.path())
            .env("OCR_PG_CHILD", "1")
            .args(["--exact", "pg_attachment_recovery", "--nocapture"])
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("ocr", DB, "metadata_admin"))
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
    let (pool, bus, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let clean = catalog(&pool).await?;
    sqlx::raw_sql("DROP TABLE doc_primary_dedup_idx;
        INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;")
        .execute(&admin).await?;
    populate(&pool, &c, 1).await?;
    let scan = intake(&pool, &c, "one").await?;
    let staged = send(&bus, &c, &scan).await?;
    let id = staged.data["aggregateId"].as_str().ok_or("draft")?;
    pool.close().await;
    for _ in 0..2 {
        migrate(&admin).await?;
        let (pool, _, reads) = open(pg, &contexts).await?;
        assert_eq!(catalog(&pool).await?, clean);
        let mut tx = begin_write_tx(&pool, &scope(&c)?).await?;
        let prior: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM doc_primary_line l
            JOIN doc_supplier_item_map m USING(org_id) JOIN doc_draft_entry d USING(org_id)
            WHERE l.org_id=$1 AND l.document_id=$2 AND l.id='lin_00000000000000000000000101'
              AND l.gross_minor=24400000 AND m.supplier_party_id=$3 AND m.item_id='sku_01J00000000000000000000001'
              AND d.id=$4 AND d.journal_entry_id IS NULL AND d.status='DRAFT')")
            .bind(ORG).bind(doc(1)).bind(PAID).bind(id).fetch_one(tx.conn()).await?;
        assert!(prior);
        tx.commit().await?;
        let saved = draft(&reads, &c, id).await?;
        check(&saved, PAID, false)?;
        assert_eq!(saved["factsHash"], staged.data["factsHash"]);
        assert_eq!(counts(&pool, &c).await?, STAGED);
        pool.close().await;
    }
    let call = confirm(scan, 1);
    let (pool, bus, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    interrupt(&admin, &bus, &c, &call).await?;
    pool.close().await;
    let (pool, bus, _) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    assert_eq!(counts(&pool, &c).await?, STAGED);
    let mut parallel = call.clone();
    parallel.idempotency.push_str("-parallel");
    let (first, second) = tokio::join!(send(&bus, &c, &call), send(&bus, &c, &parallel));
    let (first, second) = (first?, second?);
    assert!(!first.idempotency_replayed && !second.idempotency_replayed);
    assert_ne!(first.cmd_receipt_id, second.cmd_receipt_id);
    for receipt in [&first, &second] {
        assert_eq!(receipt.data["aggregateId"], id);
        assert_eq!(receipt.data["factsHash"], staged.data["factsHash"]);
    }
    pool.close().await;
    isolation(pg, &contexts, id).await?;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    let replay = send(&bus, &c, &call).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, first.cmd_receipt_id);
    assert_eq!(replay.data["aggregateId"], id);
    assert_eq!(replay.data["factsHash"], staged.data["factsHash"]);
    check(&draft(&reads, &c, id).await?, PAID, false)?;
    assert_eq!(counts(&pool, &c).await?, [1, 1, 2, 1, 1, 1, 1, 0, 3, 3]);
    let mut tx = begin_write_tx(&pool, &scope(&c)?).await?;
    let row: (String, String, String) = sqlx::query_as(
        "SELECT i.deal_fingerprint_sha256,a.ocr_result::jsonb->>'itemId',i.original_source
        FROM doc_primary_dedup_idx i JOIN doc_attachment a ON a.org_id=i.org_id AND a.document_id=i.id
        WHERE i.org_id=$1 AND i.id=$2 AND a.draft_id=$3 AND i.line_count=1",
    )
    .bind(ORG)
    .bind(doc(1))
    .bind(id)
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(row.0, HASH);
    assert_eq!(row.1, "sku_01J00000000000000000000001");
    assert_eq!(row.2, "SCAN");
    tx.commit().await?;
    pool.close().await;
    authenticated_intake(pg, &c, &call, id).await?;
    admin.close().await;
    Ok(())
}
