//! Runtime role, HTTP preflight rejection and primary posting recovery.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[expect(
    dead_code,
    reason = "Use only incoming signature validation from the shared driver"
)]
#[path = "../../aifina-testkit/tests/support/signature_claims.rs"]
mod driver;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{OrgId, ProblemDetails, TenantCtx};
use aifina_store_pg::{
    PerOrgTokenBucket, PgFileCustody, PgPool, PgStoreError, TenantPrologueCtx, begin_write_tx,
    edo_repo::PgEdoStore, metadata_database as database, tenant_tx::begin_read_tx,
    with_pg_custody_context, with_pg_tx_hook,
};
use aifina_store_sqlite::engines::{
    edo_commands::{Change, EdoWorkStore},
    ocr,
};

use aifina_testkit::{
    TestPg19, edo_delivery_scenario::Res, ocr_attachment_scenario::*, ocr_evidence_scenario::*,
    primary_posting_scenario::stock,
};
use journal_host::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};
const DB: &str = "ocr_evidence";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
async fn protected(pool: &PgPool) -> Res {
    let role:bool=sqlx::query_scalar("SELECT current_setting('server_version_num')::int/10000=19 AND current_user='aifina_runtime'
      AND pg_has_role(current_user,'axioma_app','USAGE') AND count(*)=2 AND bool_and(NOT rolbypassrls AND NOT rolsuper)
      FROM pg_roles WHERE rolname IN ('axioma_app','aifina_runtime')").fetch_one(pool).await?;
    assert!(role);
    let tables:Vec<String>=sqlx::query_scalar("SELECT relname::text FROM pg_class t WHERE relnamespace='public'::regnamespace
      AND relname IN ('doc_draft_entry','doc_attachment','sys_audit_record') AND relrowsecurity AND relforcerowsecurity AND row_security_active(t.oid)
      AND EXISTS(SELECT FROM pg_policies WHERE schemaname='public' AND tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
       AND permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%org_id%current_org_id%' AND with_check LIKE '%org_id%current_org_id%')
      AND EXISTS(SELECT FROM pg_policies WHERE schemaname='public' AND tablename=t.relname AND roles=ARRAY['axioma_app']::name[]
       AND permissive='PERMISSIVE' AND cmd='INSERT') ORDER BY 1").fetch_all(pool).await?;
    assert_eq!(
        tables,
        ["doc_attachment", "doc_draft_entry", "sys_audit_record"]
    );
    let fk:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_constraint WHERE conrelid='doc_primary_line'::regclass
      AND convalidated AND pg_get_constraintdef(oid)='FOREIGN KEY (org_id, document_id) REFERENCES doc_primary_header(org_id, id)')").fetch_one(pool).await?;
    assert!(fk);
    Ok(())
}
async fn isolation(pool: &PgPool, c: &TenantCtx) -> Res {
    let mut tx = begin_write_tx(pool, &scope(c)?).await?;
    let records: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sys_audit_record WHERE org_id=$1 AND action='OCR_PREFLIGHT_REJECTED'",
    )
    .bind(ORG)
    .fetch_one(tx.conn())
    .await?;
    assert_eq!(records, 0);
    let err=sqlx::query("INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id)
       VALUES($1,'aud_00000000000000000000000775',1,'HUMAN',$2,'OCR_PREFLIGHT_REJECTED','ocr_preflight',$3,'test',$3)")
       .bind(ORG).bind(c.actor_id.as_str()).bind(c.correlation_id.as_str()).execute(tx.conn()).await.err().ok_or("foreign audit allowed")?;
    assert_eq!(
        err.as_database_error().and_then(|d| d.code()).as_deref(),
        Some("42501"),
        "{err}"
    );
    tx.rollback().await?;
    Ok(())
}
#[tokio::test]
async fn hosted_evidence() -> Res {
    if std::env::var_os("OCR_EVIDENCE_CHILD").is_none() {
        let tmp = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .env("OCR_EVIDENCE_CHILD", "1")
            .env("AIFINA_OCR_SCAN_RECEIPTS", tmp.path())
            .args(["--exact", "hosted_evidence", "--nocapture"])
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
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
    let rel = primary_release(jiff::Timestamp::now().as_second())?;
    let admin = initialize(pg, &contexts).await?;
    for actor in contexts {
        let mut tx = begin_write_tx(&admin, &scope(actor)?).await?;
        sqlx::raw_sql(AssertSqlSafe(setup(actor, true, &rel)?))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }

    let (pool, bus, q) = open(pg, &contexts).await?;
    protected(&pool).await?;
    let catalog = async || -> Res<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT attname||':'||format_type(atttypid,atttypmod)||':'||attnotnull
           FROM pg_attribute WHERE attrelid='doc_primary_dedup_idx'::regclass
           AND attnum>0 AND NOT attisdropped ORDER BY attnum",
        )
        .fetch_all(&pool)
        .await?)
    };
    let clean = catalog().await?;
    sqlx::query("DROP TABLE doc_primary_dedup_idx")
        .execute(&admin)
        .await?;
    let router = placement(&pool, &contexts);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let cas = PgFileCustody::new(router.clone(), admission.clone());
    let store = PgEdoStore(router, admission);
    let root = ocr::receipt_root()?;
    let calls = with_pg_custody_context(c.clone(), false, workbooks(&cas, &root, &c)).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &contexts))?;
    accepted(&bus, &q, &c, &calls).await?;
    let original = send(&bus, &c, &calls[0]).await?;
    let draft_id = original.data["aggregateId"].as_str().ok_or("draft")?;
    for _ in 0..2 {
        aifina_store_pg::adapters::tax::migrate(&admin).await?;
        assert_eq!(catalog().await?, clean);
        protected(&pool).await?;
        let prior = draft(&q, &c, draft_id).await?;
        assert_eq!(prior["factsHash"], original.data["factsHash"]);
    }
    admin.close().await;
    let (http, app) = authenticated_http::open_http_host(
        pg,
        DB,
        &c,
        placement,
        |bus, _| Ok(bus),
        &[("operator", "chief_accountant")],
        |_| {},
    )
    .await?;
    for bad in [&calls[4], &calls[6]] {
        let (status, replay, body) = authenticated_http::http_post_as(
            &app,
            "operator",
            "/api/v1/docs/ocr/intake",
            &bad.idempotency,
            &bad.body,
        )
        .await?;
        let error: Value = serde_json::from_slice(&body)?;
        assert_eq!((status.as_u16(), replay), (422, false), "{error}");
        assert_eq!(error["code"], BOMB);
        assert_eq!(error["status"], 422);
    }
    let pdf = &calls[5];
    let (status, replay, body) = authenticated_http::http_post_as(
        &app,
        "operator",
        "/api/v1/docs/ocr/intake",
        &pdf.idempotency,
        &pdf.body,
    )
    .await?;
    let result: Value = serde_json::from_slice(&body)?;
    assert!(!replay);
    if models() {
        assert_eq!(status.as_u16(), 201);
        check_pdf(&q, &c, result["data"]["aggregateId"].as_str().ok_or("pdf")?).await?;
    } else {
        assert_eq!(status.as_u16(), 503, "{result}");
        assert_eq!(result["code"], "aifina.infra.upstream_unavailable");
        assert_eq!(result["status"], 503);
    }
    http.close().await;
    for actor in [&c, &sibling] {
        licensed_bus::activate_license(&bus, actor, 1).await?;
    }
    let mut saved = Vec::new();
    for (actor, first) in [(&c, true), (&sibling, false)] {
        send(&bus, actor, &invoice()?).await?;
        if first {
            let attach = with_pg_custody_context(
                actor.clone(),
                false,
                stage_invoice(&bus, &cas, &root, actor, first),
            )
            .await?;
            let failed = with_pg_tx_hook(
                Arc::new(|tx| {
                    Box::pin(async move {
                        let n: i64 = sqlx::query_scalar(
                            "SELECT count(*) FROM doc_attachment WHERE org_id=$1",
                        )
                        .bind(ORG)
                        .fetch_one(tx.conn())
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                        assert_eq!(n, 1);
                        Err(PgStoreError::Metadata(
                            ProblemDetails::from_code("aifina.runtime.shutting_down", "cut")
                                .with_status(503),
                        ))
                    })
                }),
                send(&bus, actor, &attach),
            )
            .await;
            denied(failed, 503, "aifina.runtime.shutting_down")?;
            let receipt = send(&bus, actor, &attach).await?;
            saved.push((attach, receipt));
        }
        let receive = async || -> Res {
            let (key, event) =
                with_pg_custody_context(actor.clone(), false, deliver(&bus, &cas, actor, &root))
                    .await?;
            store
                .apply(
                    actor,
                    &key,
                    Change::Finish {
                        expected: None,
                        next: None,
                        events: vec![serde_json::from_value(event)?],
                        more: false,
                    },
                )
                .await?;
            Ok(())
        };
        if !first {
            receive().await?;
            let scan = with_pg_custody_context(
                actor.clone(),
                false,
                scan(&cas, &root, actor, "late", SUPPLIER, 24400000),
            )
            .await?;
            denied(send(&bus, actor, &confirm(scan, 1)).await, 409, DUP)?;
        }
        let p = stock()?;
        if first {
            let mut other = p.clone();
            other.idempotency.push_str("-race");
            let gate = tokio::sync::Barrier::new(2);
            let run = async |call| {
                gate.wait().await;
                send(&bus, actor, &call).await
            };
            let (a, b) = tokio::join!(run(p), run(other));
            let (ok, bad) = if a.is_ok() { (a?, b) } else { (b?, a) };
            assert_eq!(ok.data["aggregateId"], doc(1));
            denied(bad, 409, "aifina.ledger.draft_revision_conflict")?;
        } else {
            assert_eq!(command(&bus, actor, p).await?, (doc(1), false));
        }
        let installer = TenantCtx {
            active_role_id: "org_admin".into(),
            ..actor.clone()
        };
        let claim = accounting(
            async |call: aifina_testkit::document_scenario::Call| {
                let role = if call.key == "tax.install_pack" {
                    &installer
                } else {
                    actor
                };
                let key = call.key;
                command(&bus, role, call)
                    .await
                    .map_err(|e| format!("{key}: {e}"))
            },
            async |k: &str, v| query(&q, actor, k, v).await,
            &rel,
        )
        .await?;
        denied(
            send(&bus, actor, &claim).await,
            409,
            "aifina.ocr.original_required",
        )?;
        if first {
            receive().await?;
            denied(
                send(&bus, actor, &claim).await,
                409,
                "aifina.ocr.original_required",
            )?;
        }
        let mut tx = begin_read_tx(&pool, &scope(actor)?).await?;
        let id: String = sqlx::query_scalar(ENVELOPE)
            .bind(actor.org_id.as_str())
            .fetch_one(tx.conn())
            .await?;
        let before: Vec<String> = sqlx::query_scalar(PAIRS)
            .bind(actor.org_id.as_str())
            .fetch_all(tx.conn())
            .await?;
        assert_eq!(before, POSTED[..2]);
        tx.commit().await?;
        let h = driver::Host {
            ctx: actor.clone(),
            bus: &bus,
            query: &q,
            cas: &cas,
            root: &root,
            services: Default::default(),
        };
        let result = with_pg_custody_context(
            actor.clone(),
            false,
            h.dispatch(verification(&root, actor, &id)?),
        )
        .await?;
        assert_eq!(result.data["status"], "MCHD_VERIFIED");
        send(&bus, actor, &claim).await?;
        assert!(send(&bus, actor, &claim).await?.idempotency_replayed);
    }
    pool.close().await;
    let (pool, bus, q) = open(pg, &contexts).await?;
    protected(&pool).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &contexts))?;
    let (call, original) = saved.pop().ok_or("receipt")?;
    let replay = send(&bus, &c, &call).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(original.cmd_receipt_id, replay.cmd_receipt_id);
    let id = replay.data["aggregateId"].as_str().ok_or("id")?;
    held(&q, &c, id).await?;
    payment_blocked(&bus, &c).await?;
    for actor in [&sibling, &foreign] {
        let own = with_pg_custody_context(
            actor.clone(),
            false,
            scan(
                &PgFileCustody::new(
                    placement(&pool, &contexts),
                    Arc::new(PerOrgTokenBucket::new()),
                ),
                &root,
                actor,
                "control",
                SUPPLIER,
                24400000,
            ),
        )
        .await?;
        let (control, _) = command(&bus, actor, own).await?;
        assert_eq!(
            query(&q, actor, ocr::GET, json!({"id":control})).await?["orgId"],
            json!(actor.org_id)
        );
        denied(draft(&q, actor, id).await, 404, "aifina.resource.not_found")?;
        isolation(&pool, actor).await?;
    }
    for actor in [&c, &sibling] {
        let mut tx = begin_read_tx(&pool, &scope(actor)?).await?;
        let rows: Vec<String> = sqlx::query_scalar(STOCK)
            .bind(actor.org_id.as_str())
            .fetch_all(tx.conn())
            .await?;
        assert_eq!(rows, [MOVEMENT]);
        let pairs: Vec<String> = sqlx::query_scalar(PAIRS)
            .bind(actor.org_id.as_str())
            .fetch_all(tx.conn())
            .await?;
        assert_eq!(pairs, POSTED);
        if actor.org_id == c.org_id {
            let reviews:Vec<String>=sqlx::query_scalar("SELECT reason FROM sys_audit_record WHERE org_id=$1 AND action='OCR_ROUNDING_REVIEWED' AND object_id=$2").bind(ORG).bind(id).fetch_all(tx.conn()).await?;
            assert_eq!(reviews.len(), 1);
            let review: Value = serde_json::from_str(&reviews[0])?;
            assert_eq!(review["adjustment"], json!({"currency":"RUB","minor":"1"}));
            assert_eq!(review["factsHash"], original.data["factsHash"]);
            let counts: Counts = sqlx::query_as(COUNTS)
                .bind(ORG)
                .fetch_one(tx.conn())
                .await?;
            assert_eq!(counts, (1, 0, 5 + i64::from(models()), 2));
            check_pdf_audit(
                sqlx::query_scalar(PROMPT)
                    .bind(ORG)
                    .fetch_all(tx.conn())
                    .await?,
            )?;
        }
        tx.commit().await?;
    }
    pool.close().await;
    Ok(())
}
