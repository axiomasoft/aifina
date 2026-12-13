//! Encrypted custody and rejection journal across writer shutdown.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::engines::edo_commands::{Change, EdoWorkStore};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::primary_posting_scenario::stock;
use aifina_testkit::{
    edo_delivery_scenario::Res, ocr_attachment_scenario::*, ocr_evidence_scenario::*,
};
use tokio::sync::Barrier;
#[expect(dead_code, reason = "Use the fixed organization constructor")]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[expect(
    dead_code,
    reason = "Use only incoming signature validation from the shared driver"
)]
#[path = "../../aifina-testkit/tests/support/signature_claims.rs"]
mod driver;

use journal_host::*;
#[tokio::test]
async fn encrypted_evidence() -> Res {
    if std::env::var_os("OCR_EVIDENCE_CHILD").is_none() {
        let tmp = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .env("OCR_EVIDENCE_CHILD", "1")
            .env("AIFINA_OCR_SCAN_RECEIPTS", tmp.path())
            .args(["--exact", "encrypted_evidence", "--nocapture"])
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    exercise(false).await?;
    exercise(true).await
}

async fn exercise(scan_first: bool) -> Res {
    let mount = aifina_store_sqlite::engines::ocr::receipt_root()?;
    let (_tmp, dir, seal, _, init) = initialize_for(OrgId::parse(ORG)?).await?;
    let core = init.core;
    let ctx = core.settlement_ports().3?;
    let rel = primary_release(jiff::Timestamp::now().as_second())?;
    let (call, receipt) = {
        let (host, bus, q, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&setup(&ctx, false, &rel)?)?;
        tx.commit()?;
        if scan_first {
            let tx = host.begin_immediate_write().await?;
            let clean = schema(tx.conn()?)?;
            tx.conn()?
                .execute_batch("DROP TABLE doc_primary_dedup_idx")?;
            tx.commit()?;
            let calls = workbooks(core.statement_custody(), &mount, &ctx).await?;
            accepted(bus, &q, &ctx, &calls).await?;
            let original = send(bus, &ctx, &calls[0]).await?;
            let draft_id = original.data["aggregateId"].as_str().ok_or("draft")?;
            for _ in 0..2 {
                let tx = host.begin_immediate_write().await?;
                aifina_store_sqlite::adapters::apply_data_plane_migrations(tx.conn()?)?;
                assert_eq!(schema(tx.conn()?)?, clean);
                tx.commit()?;
                assert_eq!(
                    draft(&q, &ctx, draft_id).await?["factsHash"],
                    original.data["factsHash"]
                );
            }
            denied(send(bus, &ctx, &calls[4]).await, 422, BOMB)?;
            denied(send(bus, &ctx, &calls[6]).await, 422, BOMB)?;
            let pdf = send(bus, &ctx, &calls[5]).await;
            if models() {
                check_pdf(&q, &ctx, pdf?.data["aggregateId"].as_str().ok_or("pdf")?).await?;
            } else {
                denied(pdf, 503, "aifina.infra.upstream_unavailable")?;
            }
        }
        send(bus, &ctx, &invoice()?).await?;
        let receive = async || -> Res {
            let (key, event) = deliver(bus, core.statement_custody(), &ctx, &mount).await?;
            core.edo_store()
                .apply(
                    &ctx,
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
        let (c, r) = if scan_first {
            let c = stage_invoice(bus, core.statement_custody(), &mount, &ctx, false).await?;
            let tx = host.begin_immediate_write().await?;
            tx.conn()?.execute_batch("CREATE TEMP TRIGGER cut AFTER INSERT ON doc_attachment BEGIN SELECT RAISE(ABORT,'cut'); END;")?;
            tx.commit()?;
            denied(send(bus, &ctx, &c).await, 500, "aifina.tax.storage_error")?;
            let tx = host.begin_immediate_write().await?;
            tx.conn()?.execute_batch("DROP TRIGGER cut")?;
            tx.commit()?;
            let r = send(bus, &ctx, &c).await?;
            let post = stock()?;
            let gate = Barrier::new(2);
            let run = async |tag: &str| {
                let mut p = post.clone();
                p.idempotency.push_str(tag);
                gate.wait().await;
                send(bus, &ctx, &p).await
            };
            let (a, b) = tokio::join!(run("a"), run("b"));
            let (ok, bad) = if a.is_ok() { (a?, b) } else { (b?, a) };
            assert_eq!(ok.data["aggregateId"], doc(1));
            denied(bad, 409, "aifina.ledger.draft_revision_conflict")?;
            (c, r)
        } else {
            receive().await?;
            let late = scan(
                core.statement_custody(),
                &mount,
                &ctx,
                "late",
                SUPPLIER,
                24400000,
            )
            .await?;
            let r = send(bus, &ctx, &late).await?;
            denied(send(bus, &ctx, &confirm(late.clone(), 1)).await, 409, DUP)?;
            send(bus, &ctx, &stock()?).await?;
            (late, r)
        };
        let claim = accounting(
            callbacks!(dispatch, core, ctx.org_id),
            callbacks!(query, core),
            &rel,
        )
        .await?;
        denied(
            send(bus, &ctx, &claim).await,
            409,
            "aifina.ocr.original_required",
        )?;
        if scan_first {
            receive().await?;
        }
        denied(
            send(bus, &ctx, &claim).await,
            409,
            "aifina.ocr.original_required",
        )?;
        let tx = host.begin_immediate_write().await?;
        let id: String = tx.conn()?.query_row(ENVELOPE, [ORG], |r| r.get(0))?;
        let prior = tx
            .conn()?
            .prepare(PAIRS)?
            .query_map([ORG], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(prior, POSTED[..2]);
        tx.commit()?;
        let h = driver::Host {
            ctx: ctx.clone(),
            bus,
            query: &q,
            cas: core.statement_custody(),
            root: &mount,
            services: Default::default(),
        };
        let result = h.dispatch(verification(&mount, &ctx, &id)?).await?;
        assert_eq!(result.data["status"], "MCHD_VERIFIED");
        send(bus, &ctx, &claim).await?;
        assert!(send(bus, &ctx, &claim).await?.idempotency_replayed);
        if scan_first {
            payment_blocked(bus, &ctx).await?;
        }
        held(&q, &ctx, r.data["aggregateId"].as_str().ok_or("id")?).await?;
        (c, r.cmd_receipt_id)
    };
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = open_local_core(
        dir,
        ORG.into(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    let (host, bus, q, _) = core.settlement_ports();
    let replay = send(bus, &ctx, &call).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, receipt);
    held(&q, &ctx, replay.data["aggregateId"].as_str().ok_or("id")?).await?;
    if scan_first {
        use aifina_testkit::license::{signed_license, test_signing_key};
        for tenant_id in [ctx.tenant_id.clone(), aifina_core::TenantId::generate()] {
            let other = aifina_core::TenantCtx {
                tenant_id,
                org_id: OrgId::generate(),
                ..ctx.clone()
            };
            let tx = host.begin_immediate_write().await?;
            tx.conn()?.execute_batch(&seed(&other))?;
            tx.commit()?;
            send(
                bus,
                &other,
                &Call::new(
                    "lic.envelope.override",
                    "activate",
                    serde_json::from_str(&signed_license(&test_signing_key())?)?,
                ),
            )
            .await?;
            let control = scan(
                core.statement_custody(),
                &mount,
                &other,
                "invoice",
                PAID,
                24400001,
            )
            .await?;
            let own = send(bus, &other, &control).await?;
            check_foreign(&q, &other, &own, &replay).await?;
            denied(
                send(bus, &other, &confirm(control, 1)).await,
                404,
                "aifina.resource.not_found",
            )?;
            payment_blocked(bus, &ctx).await?;
        }
    }
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    let rows = db
        .prepare(STOCK)?
        .query_map([ORG], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows, [MOVEMENT]);
    let pairs = db
        .prepare(PAIRS)?
        .query_map([ORG], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(pairs, POSTED);
    let counts: Counts = db.query_row(COUNTS, [ORG], |r| r.try_into())?;
    if scan_first {
        assert_eq!(counts, (1, 0, 5 + i64::from(models()), 2));
        let reviews=db.prepare("SELECT reason FROM sys_audit_record WHERE org_id=?1 AND action='OCR_ROUNDING_REVIEWED' AND object_id=?2")?.query_map([ORG,replay.data["aggregateId"].as_str().ok_or("id")?],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
        assert_eq!(reviews.len(), 1);
        let review: serde_json::Value = serde_json::from_str(&reviews[0])?;
        assert_eq!(
            review["adjustment"],
            serde_json::json!({"currency":"RUB","minor":"-1"})
        );
        assert_eq!(review["factsHash"], replay.data["factsHash"]);
        check_pdf_audit(
            db.prepare(PROMPT)?
                .query_map([ORG], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?,
        )?;
    } else {
        assert_eq!(counts, (1, 0, 1, 0));
    }
    tx.commit()?;
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}

async fn check_foreign(
    q: &dyn aifina_ports::SemanticQuery,
    ctx: &aifina_core::TenantCtx,
    own: &aifina_ports::CommandReceipt,
    foreign: &aifina_ports::CommandReceipt,
) -> Res {
    let id = own.data["aggregateId"].as_str().ok_or("own")?;
    let projection = draft(q, ctx, id).await?;
    assert_eq!(projection["orgId"], ctx.org_id.as_str());
    assert_eq!(projection["becQuarantineHold"], false);
    denied(
        draft(
            q,
            ctx,
            foreign.data["aggregateId"].as_str().ok_or("foreign")?,
        )
        .await,
        404,
        "aifina.resource.not_found",
    )?;
    Ok(())
}

fn schema(db: &aifina_store_sqlite::rusqlite::Connection) -> Res<Vec<String>> {
    let keys=db.prepare("SELECT [from]||'>'||[to] FROM pragma_foreign_key_list('doc_primary_line') WHERE [table]='doc_primary_header' ORDER BY seq")?.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    assert_eq!(keys, ["org_id>org_id", "document_id>id"]);
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name='doc_primary_dedup_idx' AND sql IS NOT NULL ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<Result<Vec<_>,_>>()?)
}
