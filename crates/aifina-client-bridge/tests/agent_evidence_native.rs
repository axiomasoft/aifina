//! Evidence on an upgraded, encrypted native database with a persistent session vault.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, PrefixedUlid, canonicalize_jcs_string};
use aifina_store_sqlite::rusqlite::Connection;
use serde_json::Value;

#[path = "../../aifina-api/tests/support/agent_evidence.rs"]
mod evidence;
#[expect(unused_macros, reason = "The MCP test only needs host initialization")]
#[path = "support/journal_host.rs"]
mod journal_host;
use evidence::*;
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

fn schema(db: &Connection) -> Check<Vec<String>> {
    let keys=db.prepare("SELECT t.name||':'||f.\"from\"||':'||f.\"table\"||':'||f.\"to\"||':'||f.seq FROM sqlite_schema t JOIN pragma_foreign_key_list(t.name) f
        WHERE t.type='table' AND t.name IN ('agt_session','agt_run','agt_events') ORDER BY 1")?
        .query_map([],|r|r.get(0))?.collect::<Result<Vec<String>,_>>()?;
    assert_eq!(keys.len(), 8);
    assert!(
        keys.iter()
            .any(|k| k == "agt_events:confirmation_id:agt_confirmation_tokens:id:2")
    );
    assert!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    Ok(keys)
}

fn history(db: &Connection, org: &str) -> Check {
    let rows = db
        .prepare(HISTORY)?
        .query_map([org], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    assert_eq!(rows, [OLD]);
    Ok(())
}

async fn upgrade(core: &Core, org: &str) -> Check<Vec<String>> {
    let (host, _, _, ctx) = core.settlement_ports();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let fresh = schema(db)?;
    // Derive the predecessor from the installed STRICT schema, retaining its original parent FK.
    let ddl: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='agt_events'",
        [],
        |r| r.get(0),
    )?;
    let old = ddl
        .lines()
        .filter(|l| !l.contains("confirmation_id") && !l.contains("hitl_decision"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(",\n)", "\n)");
    db.execute_batch("DROP TABLE agt_events")?;
    db.execute_batch(&old)?;
    db.execute(COMPANY, (org, ctx?.tenant_id.as_str()))?;
    for sql in HISTORIC {
        db.execute(sql, [org])?;
    }
    history(db, org)?;
    for _ in 0..2 {
        aifina_store_sqlite::adapters::apply_data_plane_migrations(db)?;
        assert_eq!(schema(db)?, fresh);
        history(db, org)?;
        let n:i64=db.query_row("SELECT count(*) FROM agt_events WHERE org_id=?1 AND confirmation_id IS NULL AND hitl_decision IS NULL",[org],|r|r.get(0))?;
        assert_eq!(n, 1);
    }
    for sql in ACCOUNTS {
        assert_eq!(db.execute(sql, [org])?, 1600);
    }
    let err = db
        .execute(ORPHAN_CONFIRMATION, [org])
        .err()
        .ok_or("orphan confirmation")?;
    assert_eq!(err.sqlite_error().map(|e| e.extended_code), Some(787));
    db.execute_batch("SAVEPOINT sizes")?;
    for axis in 0..3 {
        for delta in [-1, 0, 1] {
            let [a, b, c] = boundary(axis, delta)?;
            let id = PrefixedUlid::generate("evt")?;
            let result = db.execute(INSERT, (org, id.as_str(), a, b, c));
            if delta == 1 {
                let err = result.err().ok_or("accepted oversized event")?;
                assert_eq!(err.sqlite_error().map(|e| e.extended_code), Some(275));
            } else {
                assert_eq!(result?, 1);
            }
        }
    }
    db.execute_batch("ROLLBACK TO sizes; RELEASE sizes")?;
    tx.commit()?;
    Ok(fresh)
}

async fn reopen(core: Core, dir: &str, seal: &str, org: &OrgId, fresh: &[String]) -> Check<Core> {
    assert!(shutdown_graceful(&core, 10000).await?.drained_cleanly);
    drop(core);
    let core = open_local_core(
        dir.into(),
        org.to_string(),
        "in_memory_test".into(),
        KeystoreUnlockCredential::os_vault(),
        seal.into(),
    )
    .await?;
    let (host, _, _, _) = core.settlement_ports();
    let tx = host.begin_immediate_write().await?;
    history(tx.conn()?, org.as_str())?;
    assert_eq!(schema(tx.conn()?)?, fresh);
    tx.commit()?;
    Ok(core)
}

async fn rpc(core: &Core, req: Value) -> Check<String> {
    Ok(query_metadata(core, "/mcp/v1".into(), canonicalize_jcs_string(&req)?).await?)
}

async fn observe(core: &Core, org: &str, winners: i64) -> Check<Vec<u8>> {
    let (host, _, _, _) = core.settlement_ports();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let counts:[i64;5]=db.query_row("SELECT
        (SELECT count(*) FROM agt_events WHERE org_id=?1 AND tool_name<>'history'),
        (SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type='agent.record_tool_result'),
        (SELECT count(*) FROM sys_outbox WHERE org_id=?1 AND topic='agent.record_tool_result'),
        (SELECT count(*) FROM cllm_metering_records WHERE org_id=?1 AND state='settled'),
        (SELECT count(*) FROM agt_events e JOIN local_cmd_receipt c ON c.org_id=e.org_id AND c.idempotency_key=e.metadata->>'request'
         JOIN sys_outbox o ON o.org_id=e.org_id AND o.event_id=c.cmd_receipt_id
         WHERE e.org_id=?1 AND o.payload_jcs->>'fingerprint'=e.metadata->>'fingerprint' AND c.result_jcs->'toolResult'=e.result)",
         [org],|r|Ok([r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?]))?;
    assert_eq!(counts, [winners; 5]);
    let (result,cipher):(String,Vec<u8>)=db.query_row("SELECT e.result,v.pii_surrogate_vault_cipher FROM agt_events e JOIN agt_run r ON (r.org_id,r.id)=(e.org_id,e.run_id)
        JOIN agt_taint_envelope v ON (v.org_id,v.session_id)=(r.org_id,r.session_id) WHERE e.org_id=?1 AND e.tool_name=?2",(org,PREVIEW),|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!(result, EXCESS);
    assert!(cipher.len() > 40);
    tx.commit()?;
    Ok(cipher)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_evidence_survives_upgrade_abort_and_reopen() -> Check {
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    let o = org.as_str();
    let fresh = upgrade(&init.core, o).await?;
    let core = reopen(init.core, &dir, &seal, &org, &fresh).await?;
    {
        let (_, bus, _, ctx) = core.settlement_ports();
        post(bus, &ctx?, "before").await?;
    }
    for (size, status, code) in ARGUMENT_LIMITS {
        error(&rpc(&core, malformed(size)?).await?, status, code)?;
    }
    assert_eq!(rpc(&core, preview(11)).await?, REPLY);
    let before = observe(&core, o, 1).await?;
    {
        let (host, _, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        assert_eq!(tx.conn()?.execute(CLOSE, [o])?, 1);
        tx.conn()?.execute_batch(
            "CREATE TRIGGER stop_append BEFORE INSERT ON agt_events
            BEGIN SELECT RAISE(ABORT,'stop evidence append'); END",
        )?;
        tx.commit()?;
    }
    let failure = rpc(&core, export("2026-03")).await?;
    assert_eq!(
        error(&failure, 500, "aifina.agent.storage_failed")?["detail"],
        "Internal server error"
    );
    assert_eq!(observe(&core, o, 1).await?, before);
    {
        let (host, _, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        let intents: i64 = tx.conn()?.query_row(
            "SELECT count(*) FROM cllm_metering_records WHERE org_id=?1 AND state='intent'",
            [o],
            |r| r.get(0),
        )?;
        assert_eq!(intents, 1);
        tx.conn()?.execute_batch(
            "DROP TRIGGER stop_append;
          CREATE TRIGGER stop_receipt BEFORE INSERT ON local_cmd_receipt
          WHEN NEW.command_type='agent.record_tool_result'
          BEGIN SELECT RAISE(ABORT,'stop evidence receipt'); END",
        )?;
        tx.commit()?;
    }
    let late = rpc(&core, export("2026-03")).await?;
    error(&late, 500, "aifina.infra.sqlite_write_failed")?;
    assert_eq!(observe(&core, o, 1).await?, before);
    {
        let (host, _, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        tx.conn()?.execute_batch("DROP TRIGGER stop_receipt")?;
        tx.commit()?;
    }
    let winner = duplicate(async |_| rpc(&core, export("2026-03")).await).await?;
    let uri = link(&winner)?;
    let raw = rpc(&core, resource(&uri)).await?;
    let c = claim(&raw, &uri)?;
    let addr = c["uri"].as_str().ok_or("vault URI")?;
    workbook(&c, &load_attachment_bytes(&core, addr.into(), None).await?)?;
    let committed = observe(&core, o, 2).await?;
    assert_ne!(before, committed);
    {
        let (_, bus, _, ctx) = core.settlement_ports();
        post(bus, &ctx?, "after").await?;
    }
    let core = reopen(core, &dir, &seal, &org, &fresh).await?;
    let (_, _, q, ctx) = core.settlement_ports();
    projection(&q, &ctx?, &uri, &c, "aifina.authz.access_denied").await?;
    assert_eq!(rpc(&core, preview(11)).await?, REPLY);
    error(
        &rpc(&core, preview(15)).await?,
        422,
        "aifina.analytics.invalid_report",
    )?;
    assert_eq!(rpc(&core, export("2026-03")).await?, winner);
    assert_eq!(rpc(&core, resource(&uri)).await?, raw);
    error(
        &rpc(&core, export("2026-04")).await?,
        409,
        "aifina.idempotency.payload_mismatch",
    )?;
    let (_other_root, _, _, other_org, other) = journal_host::initialize().await?;
    {
        let (host, _, _, ctx) = other.core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute(COMPANY, (other_org.as_str(), ctx?.tenant_id.as_str()))?;
        tx.commit()?;
    }
    let denial = error(
        &rpc(&other.core, resource(&uri)).await?,
        403,
        "aifina.auth.permission_denied",
    )?;
    assert_eq!(denial["detail"], "ERR_VAULT_CROSS_TENANT_FORBIDDEN");
    let alien = store_attachment_bytes(
        &other.core,
        b"foreign".to_vec(),
        "application/octet-stream".into(),
        "foreign-fixture-file".into(),
    )
    .await?;
    let p = error(
        &rpc(&core, foreign(&alien)).await?,
        403,
        "aifina.auth.permission_denied",
    )?;
    assert_eq!(p["detail"], "ERR_VAULT_CROSS_TENANT_FORBIDDEN");
    assert_eq!(observe(&core, o, 2).await?, committed);
    assert!(shutdown_graceful(&other.core, 10000).await?.drained_cleanly);
    assert!(shutdown_graceful(&core, 10000).await?.drained_cleanly);
    Ok(())
}
