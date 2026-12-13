//! Cutover on a populated encrypted store and a new process after lost acknowledgements.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_migration::opening::*;
use aifina_store_sqlite::rusqlite::Connection;
use aifina_testkit::{document_scenario::Call, vat_scenario::fixtures};
use serde_json::{Value, json};
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/opening_restart/donor.rs"]
mod donor;
#[path = "../../aifina-api/tests/opening_restart/evidence.rs"]
mod evidence;
#[expect(
    dead_code,
    reason = "Only the historical data and digest helpers are shared with intake"
)]
#[path = "../../aifina-api/tests/support/migration_projection.rs"]
mod projection;
use projection::{COMPANY, Check, OLD, PRIOR, PRIOR_BATCH, PRIOR_ROW, PRIOR_RUN};
#[path = "../../aifina-api/tests/opening_restart/revisions.rs"]
mod revisions;
use donor::RUN;
async fn send(core: &Core, org: &OrgId, call: Call) -> Result<bool, String> {
    dispatch_command(core, envelope(org, call)?)
        .await
        .map(|r| r.idempotency_replayed)
        .map_err(|e| e.to_string())
}
use journal_host::envelope;
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

fn rows(db: &Connection, sql: &str, org: &OrgId) -> Check<Vec<String>> {
    Ok(db
        .prepare(sql)?
        .query_map([org.as_str()], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}
fn schema(db: &Connection) -> Check<Vec<String>> {
    let keys=db.prepare("SELECT t.name||':'||f.\"from\"||':'||f.\"table\"||':'||f.\"to\" FROM sqlite_schema t JOIN pragma_foreign_key_list(t.name) f
        WHERE t.type='table' AND (t.name LIKE 'imp_%' OR t.name IN ('inv_cost_lot','hr_avg_earnings_12m')) ORDER BY 1")?
        .query_map([],|r|r.get(0))?.collect::<Result<Vec<String>,_>>()?;
    assert!(
        keys.iter()
            .any(|k| k == "imp_doc_sync_state:posted_entry_id:fin_journal_entry:id")
    );
    assert!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    Ok(keys)
}

async fn reopen(dir: &str, seal: &str, org: &OrgId) -> Check<Core> {
    Ok(open_local_core(
        dir.into(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}
async fn close(core: Core) -> Check {
    assert!(shutdown_graceful(&core, 10000).await?.drained_cleanly);
    drop(core);
    Ok(())
}

async fn read(core: &Core, key: &str, v: Value) -> Check<Value> {
    Ok(serde_json::from_str(
        &query_metadata(core, key.into(), canonicalize_jcs_string(&v)?).await?,
    )?)
}

async fn opening(dir: &str, seal: &str, org: &OrgId, core: Core) -> Check {
    let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let fresh = {
        let (host, _, _, ctx) = core.settlement_ports();
        let tenant = ctx?.tenant_id;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let fresh = schema(db)?;
        db.execute_batch("DROP TABLE imp_doc_sync_state; DROP TABLE imp_subledger_opening; DROP TABLE imp_onec_osv_staging;")?;
        let binding = (org.as_str(), tenant.as_str());
        db.execute(COMPANY, binding)?;
        db.execute(PRIOR_BATCH, [org.as_str()])?;
        db.execute(PRIOR_ROW, [org.as_str()])?;
        db.execute(PRIOR_RUN, binding)?;
        for pass in 0..=2 {
            if pass != 0 {
                aifina_store_sqlite::adapters::apply_data_plane_migrations(db)?;
                assert_eq!(schema(db)?, fresh);
            }
            assert_eq!(
                db.query_row(PRIOR, binding, |r| r.get::<_, String>(0))?,
                OLD
            );
        }
        db.execute_batch(&donor::seed(org, &rel, false)?)?;
        tx.commit()?;
        fresh
    };
    close(core).await?;
    let core = reopen(dir, seal, org).await?;
    let (unit, event) = donor::provision(callbacks!(dispatch, core, org), rel.request).await?;
    let (sql, package) = donor::package(org, &unit, &event, false)?;
    {
        let (host, _, _, ctx) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(
            db.query_row(PRIOR, (org.as_str(), ctx?.tenant_id.as_str()), |r| r
                .get::<_, String>(0))?,
            OLD
        );
        assert_eq!(schema(db)?, fresh);
        db.execute_batch(&sql)?;
        tx.commit()?;
    }
    let selector = || json!({"runId":RUN});
    let bad = envelope(&OrgId::generate(), Call::new(OPEN, "foreign", json!({})))?;
    let problem = dispatch_command(&core, bad)
        .await
        .err()
        .ok_or("org bypass")?;
    assert_eq!(
        (problem.status, problem.code.as_str()),
        (403, "aifina.auth.org_mismatch")
    );
    let dispatch = async |call| send(&core, org, call).await;
    dispatch(Call::new(CONFIRM, "review", package)).await?;
    assert!(!dispatch(Call::new(OPEN, "post", selector())).await?);
    close(core).await?;
    let core = reopen(dir, seal, org).await?;
    let dispatch = async |call| send(&core, org, call).await;
    assert!(dispatch(Call::new(OPEN, "post", selector())).await?);
    let report = read(&core, REPORT, selector()).await?;
    evidence::certificate(&report, async |uri: &str| {
        Ok(load_attachment_bytes(&core, uri.into(), None).await?)
    })
    .await?;
    for (sql, shipped) in [(evidence::CONTROLS, false), (evidence::SHIPPED, true)] {
        if shipped {
            dispatch(donor::shipment(&unit)).await?;
        }
        let (host, _, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        evidence::check(rows(tx.conn()?, sql, org)?, shipped)?;
        assert_eq!(schema(tx.conn()?)?, fresh);
        tx.commit()?;
    }
    close(core).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_cutover() -> Check {
    if let Ok(stop) = std::env::var(revisions::WORKER) {
        let org = OrgId::parse(&std::env::var("OPENING_ORG")?)?;
        let core = reopen(
            &std::env::var("OPENING_DIR")?,
            &std::env::var("OPENING_SEAL")?,
            &org,
        )
        .await?;
        let ids = {
            let (host, _, _, _) = core.settlement_ports();
            let tx = host.begin_immediate_write().await?;
            let ids = rows(tx.conn()?, revisions::CHECKPOINT, &org)?;
            tx.commit()?;
            ids
        };
        return revisions::process(stop.parse()?, ids, callbacks!(dispatch, core, org)).await;
    }
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    Box::pin(opening(&dir, &seal, &org, init.core)).await?;
    let mut child = revisions::worker()?;
    child
        .env("OPENING_DIR", &dir)
        .env("OPENING_SEAL", &seal)
        .env("OPENING_ORG", org.as_str());
    revisions::interrupt(child).await?;
    let core = reopen(&dir, &seal, &org).await?;
    assert!(send(&core, &org, revisions::delivery(5000)?).await?);
    revisions::races(async |_, call| send(&core, &org, call).await).await?;
    close(core).await?;
    let core = reopen(&dir, &seal, &org).await?;
    let err = dispatch_command(
        &core,
        envelope(&org, revisions::revision("stale", 10_000_000))?,
    )
    .await
    .err()
    .ok_or("superseded version accepted")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.migration.run_conflict")
    );
    let err = dispatch_command(&core, envelope(&org, revisions::wrong_currency())?)
        .await
        .err()
        .ok_or("foreign currency accepted")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.migration.invalid_import")
    );
    revisions::verify(async |key: &str, v| read(&core, key, v).await).await?;
    {
        let (host, _, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let hash=db.query_row("SELECT hex(version_hash_sha256) FROM imp_doc_sync_state WHERE org_id=?1 AND source_doc_id=?2 AND is_active",(org.as_str(),revisions::ISOLATED),|r|r.get(0))?;
        revisions::totals(rows(db, revisions::TOTALS, &org)?, hash);
        schema(db)?;
        tx.commit()?;
    }
    close(core).await
}
