//! Workbench recovery over the production pg command host.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;
include!("support/primary_pg.rs");
const DB: &str = "workbench_receipts";
use aifina_core::{CommandReceiptId, JournalEntryId, canonicalize_jcs_bytes};
use aifina_docs::workbench::{Edit, PendingPosts};
use aifina_ports::CommandReceipt;
use aifina_testkit::workbench_receipts_scenario as scenario;
use http_host::{host, post};

async fn drafts(h: &Runtime<'_>) -> Res<Value> {
    Ok(query(&h.reads, h.actor, scenario::DRAFTS, json!({"id":""})).await?)
}
async fn journal(h: &Runtime<'_>) -> Res<Value> {
    Ok(query(
        &h.reads,
        h.actor,
        "docs.workbench.journal",
        json!({"id":DOC}),
    )
    .await?)
}

async fn peer_checks(owner: &Runtime<'_>, peer: &TenantCtx, barrier: &tokio::sync::Barrier) -> Res {
    let other = Runtime::start(peer).await?;
    let sql="INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
         VALUES($1,$2,'UPD_503','2026-04-15','2026-04-15','RUB',2,1,0,1)";
    let mut tx = begin_write_tx(&other.pool, &scope(peer)?).await?;
    let control = sqlx::query(sql)
        .bind(peer.org_id.as_str())
        .bind("doc_00000000000000000000000031")
        .execute(tx.conn())
        .await?;
    assert_eq!(control.rows_affected(), 1);
    let denied = sqlx::query(sql)
        .bind(owner.actor.org_id.as_str())
        .bind("doc_00000000000000000000000031")
        .execute(tx.conn())
        .await
        .err()
        .ok_or("RLS")?;
    assert_eq!(
        denied.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501")
    );
    tx.rollback().await?;
    assert!(other.rows(GRAPH).await?.is_empty());
    assert_eq!(drafts(owner).await?["items"][0]["id"], DOC);
    assert_eq!(drafts(&other).await?, json!({"items":[]}));
    assert_eq!(
        query(
            &other.reads,
            peer,
            "docs.workbench.search",
            json!({"id":"412"})
        )
        .await?,
        json!({"items":[]})
    );
    barrier.wait().await;
    for _ in 0..2 {
        let (status, code, _) = other.send(stock()?).await.err().ok_or("foreign post")?;
        assert_eq!((status, code.as_str()), (409, scenario::CONFLICT));
        assert!(other.rows(Runtime::RECEIPTS).await?.is_empty());
        assert_eq!(other.rows(Runtime::POST_EFFECTS).await?, ["0"]);
        assert!(other.rows(GRAPH).await?.is_empty());
        barrier.wait().await;
        barrier.wait().await;
    }
    JournalEntryId::parse(
        journal(owner).await?["journalEntryId"]
            .as_str()
            .ok_or("journal")?,
    )?;
    assert_eq!(journal(&other).await?, json!({"journalEntryId":null}));
    let mut tx = begin_read_tx(&other.pool, &scope(peer)?).await?;
    for table in ["doc_header", "cmd_receipt", "fin_journal_entry"] {
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT count(*) FROM {table} WHERE org_id=$1"
        )))
        .bind(owner.actor.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(count, 0);
    }
    tx.commit().await?;
    other.pool.close().await;
    Ok(())
}

async fn tenants(owner: &TenantCtx, adjacent: &TenantCtx, unrelated: &TenantCtx) -> Res {
    let h = Runtime::start(owner).await?;
    command(&h.bus, owner, scenario::create()?).await?;
    h.install().await?;
    let barrier = tokio::sync::Barrier::new(3);
    let commit = async {
        barrier.wait().await;
        barrier.wait().await;
        scenario::unchanged(&h).await?;
        let (receipt, replay, doc) = h.send(stock()?).await.map_err(|e| format!("{e:?}"))?;
        assert!(!replay);
        assert_eq!(doc, DOC);
        barrier.wait().await;
        let (dup, flag, _) = h.send(stock()?).await.map_err(|e| format!("{e:?}"))?;
        assert!(flag);
        assert_eq!(dup, receipt);
        barrier.wait().await;
        scenario::outcome(&h, &receipt, &stock()?.idempotency).await?;
        barrier.wait().await;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    tokio::try_join!(
        commit,
        peer_checks(&h, adjacent, &barrier),
        peer_checks(&h, unrelated, &barrier)
    )?;
    h.pool.close().await;
    Ok(())
}

fn http_body(mut cmd: CommandEnvelope) -> Res<Value> {
    cmd.payload.as_object_mut().ok_or("post")?.remove("docId");
    Ok(cmd.payload)
}
async fn recover(actor: &TenantCtx) -> Res {
    let org = &actor.org_id;
    let id = DocumentId::parse(DOC)?;
    let h = Runtime::start(actor).await?;
    command(&h.bus, actor, scenario::create()?).await?;
    h.install().await?;
    let page = drafts(&h).await?;
    let mut pending = PendingPosts::new(org);
    assert!(pending.submit(Edit::capture(
        scenario::edited(&page, org)?,
        Some(0),
        [1, 3]
    ))?);
    let (pool, app) = host(pg()?, actor).await?;
    let path = format!("/api/v1/docs/primary/{DOC}/post");
    let bad = pending.command(&id)?;
    let bad_key = bad.idempotency_key.to_owned();
    let (status, flag, bytes) = post(&app, &path, &bad_key, &http_body(bad)?).await?;
    let problem: ProblemDetails = serde_json::from_slice(&bytes)?;
    assert_eq!((status.as_u16(), flag, problem.status), (422, false, 422));
    assert_eq!(
        problem.problem_type,
        "urn:axioma:problem:validation:invalid-payload"
    );
    assert_eq!(problem.code, "aifina.validation.invalid_payload");
    assert_eq!(problem.violations.len(), 1);
    assert_eq!(problem.violations[0].field, scenario::POINTER);
    assert_eq!(problem.violations[0].code, "invalid_dimension");
    let edit = pending.reject(&id, &problem).ok_or("lost edit")?;
    assert_eq!((edit.ocr_index, edit.selection), (Some(0), [1, 3]));
    scenario::unchanged(&h).await?;
    let fixed = scenario::correct(edit.draft().to_owned(), &bad_key)?;
    assert!(pending.submit(Edit::capture(fixed, Some(0), [1, 3]))?);
    let root = tempfile::tempdir()?;
    let checkpoint = root.path().join("checkpoint.jcs");
    std::fs::write(&checkpoint, pending.checkpoint()?)?;
    // Lose the request before dispatch. Resume into a fresh client and connection pool.
    drop((pending, app));
    pool.close().await;
    h.pool.close().await;
    let pending = PendingPosts::resume(org, &std::fs::read_to_string(&checkpoint)?)?;
    let (pool, app) = host(pg()?, actor).await?;
    let cmd = pending.command(&id)?;
    let key = cmd.idempotency_key.to_owned();
    let body = http_body(cmd)?;
    let (status, _, raw) = with_pg_tx_hook(
        stop_before_commit(org.to_string(), DOC.into()),
        post(&app, &path, &key, &body),
    )
    .await?;
    let stopped: ProblemDetails = serde_json::from_slice(&raw)?;
    assert_eq!(
        (status.as_u16(), stopped.status, stopped.code.as_str()),
        (503, 503, "aifina.runtime.shutting_down")
    );
    assert_eq!(stopped.detail, "before_commit");
    drop((pending, app));
    pool.close().await;
    let h = Runtime::start(actor).await?;
    scenario::unchanged(&h).await?;
    let pending = PendingPosts::resume(org, &std::fs::read_to_string(&checkpoint)?)?;
    let retry = pending.command(&id)?;
    let (pool, app) = host(pg()?, actor).await?;
    assert_eq!(retry.idempotency_key, key);
    let (status, replay, accepted) = post(&app, &path, &key, &http_body(retry)?).await?;
    assert_eq!(
        (status.as_u16(), replay),
        (200, false),
        "{}",
        String::from_utf8_lossy(&accepted)
    );
    // Keep the response only as an observer. The recovering editor has no receipt yet.
    drop((pending, app));
    pool.close().await;
    h.pool.close().await;
    let mut pending = PendingPosts::resume(org, &std::fs::read_to_string(checkpoint)?)?;
    let (pool, app) = host(pg()?, actor).await?;
    let retry = pending.command(&id)?;
    assert_eq!(retry.idempotency_key, key);
    let (status, replayed, raw) = post(
        &app,
        &path,
        &retry.idempotency_key,
        &http_body(pending.command(&id)?)?,
    )
    .await?;
    assert_eq!((status.as_u16(), replayed), (200, true));
    assert_eq!(raw, accepted);
    let wire: Value = serde_json::from_slice(&raw)?;
    assert_eq!(canonicalize_jcs_bytes(&wire)?, raw.as_ref());
    let receipt = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::parse(
            wire["meta"]["cmdReceiptId"].as_str().ok_or("receipt")?,
        )?,
        data: wire["data"].to_owned(),
        status_code: status.as_u16(),
        idempotency_replayed: replayed,
    };
    assert!(pending.acknowledge(&id, &receipt));
    assert!(!pending.acknowledge(&id, &receipt));
    let (status, _, changed) = post(
        &app,
        &path,
        &key,
        &json!({"expectedDraftRevision":1,"resources":{}}),
    )
    .await?;
    let mismatch: ProblemDetails = serde_json::from_slice(&changed)?;
    assert_eq!((status.as_u16(), mismatch.status), (422, 422));
    assert_eq!(mismatch.code, "aifina.idempotency.fingerprint_mismatch");
    assert_eq!(
        mismatch.problem_type,
        "urn:axioma:problem:idempotency:fingerprint-mismatch"
    );
    let mut tx = begin_read_tx(&pool, &scope(actor)?).await?;
    let saved:Vec<(String,String)>=sqlx::query_as("SELECT id,result_json FROM cmd_receipt WHERE org_id=$1 AND command_type='POST /api/v1/docs/primary/{docId}/post' AND status='COMPLETED' AND status_code=200").bind(org.as_str()).fetch_all(tx.conn()).await?;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0, receipt.cmd_receipt_id.as_str());
    assert_eq!(saved[0].1.as_bytes(), raw.as_ref());
    tx.commit().await?;
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn runtime_workbench_replay_and_isolation() -> Res {
    let (a, mut b, c, serial, web, race) = (ctx(), ctx(), ctx(), ctx(), ctx(), ctx());
    b.tenant_id = a.tenant_id.clone();
    let all = [&a, &b, &c, &serial, &web, &race];
    let admin = initialize(pg()?, &all).await?;
    for actor in all {
        fixture(
            &admin,
            actor,
            format!(
                "{} UPDATE core_organization SET functional_currency='RUB' WHERE id='{}';",
                seed(&actor.org_id),
                actor.org_id
            ),
        )
        .await?;
    }
    let prior = upgrade(&admin, &a).await?;
    admin.close().await;
    let mut clean = Runtime::start(&serial).await?;
    assert_eq!(catalog(&clean.pool).await?, prior);
    let expected = scenario::exercise(&mut clean, false).await?;
    clean.pool.close().await;
    let mut raced = Runtime::start(&race).await?;
    let actual = scenario::exercise(&mut raced, true).await?;
    assert_eq!(actual, expected);
    assert_eq!(catalog(&raced.pool).await?, prior);
    raced.pool.close().await;
    eprintln!("PG19 serial = concurrent {actual}");
    recover(&web).await?;
    tenants(&a, &b, &c).await?;
    Ok(())
}
