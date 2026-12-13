//! Encrypted migration intake and durable custody.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{CommandReceiptId, OrgId, TenantId};
use aifina_migration::ingest::staging::INGEST;
use aifina_store_sqlite::{
    rusqlite::Connection, three_slot_keystore::FileExternalRetentionKeyring,
};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

#[expect(
    unused_macros,
    reason = "Native custody requires the complete command receipt"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/migration_projection.rs"]
mod projection;
use projection::*;
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

async fn reopen(dir: &str, seal: &str, org: &OrgId) -> Check<Core> {
    Ok(open_local_core(
        dir.into(),
        org.to_string(),
        "in_memory_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}

async fn upload(core: &Core, case: &Case) -> Check<Value> {
    for bytes in std::iter::once(&case.bytes).chain(&case.sheet) {
        let uri = store_attachment_bytes(
            core,
            bytes.to_owned(),
            "application/octet-stream".into(),
            CommandReceiptId::generate().to_string(),
        )
        .await?;
        assert_eq!(uri, digest(bytes));
    }
    case.body(true, |bytes| Ok(digest(bytes)))
}

async fn retained(core: &Core, case: &Case) -> Check {
    for bytes in std::iter::once(&case.bytes).chain(&case.sheet) {
        let got = load_attachment_bytes(core, digest(bytes), None).await?;
        assert_eq!(digest(&got), digest(bytes));
    }
    Ok(())
}

fn command(org: &OrgId, key: &str, body: &Value) -> Check<CommandEnvelopeDto> {
    Ok(journal_host::envelope(
        org,
        Call::new(INGEST, key, body.to_owned()),
    )?)
}

async fn reject(core: &Core, cmd: CommandEnvelopeDto, status: u16, code: &str) -> Check {
    let e = dispatch_command(core, cmd)
        .await
        .err()
        .ok_or("command should fail")?;
    sanitized(&e.detail);
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}

async fn send(core: &Core, org: &OrgId, key: &str, body: &Value) -> Check<CommandReceiptDto> {
    let dto = dispatch_command(core, command(org, key, body)?).await?;
    assert!(!dto.idempotency_replayed);
    CommandReceiptId::parse(&dto.cmd_receipt_id)?;
    Ok(dto)
}

async fn replay(
    core: &Core,
    org: &OrgId,
    key: &str,
    body: &Value,
    prior: &CommandReceiptDto,
) -> Check {
    let dto = dispatch_command(core, command(org, key, body)?).await?;
    assert!(dto.idempotency_replayed);
    assert_eq!(dto.cmd_receipt_id, prior.cmd_receipt_id);
    assert_eq!(dto.aggregate_id, prior.aggregate_id);
    assert_eq!(dto.committed_at_utc_ms, prior.committed_at_utc_ms);
    assert_eq!(dto.new_version, 1);
    Ok(())
}

async fn inspect(
    core: &Core,
    case: &Case,
    dto: &CommandReceiptDto,
    want: Option<usize>,
) -> Check<usize> {
    let (host, _, _, ctx) = core.settlement_ports();
    let ctx = ctx?;
    let org = ctx.org_id.as_str();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let raw:String=db.query_row("SELECT result_jcs FROM local_cmd_receipt WHERE org_id=?1 AND cmd_receipt_id=?2 AND aggregate_id=?3 AND command_type='migration.ingest'",
        (org,&dto.cmd_receipt_id,&dto.aggregate_id),|r|r.get(0))?;
    let data: Value = serde_json::from_str(&raw)?;
    assert_eq!(data["aggregateId"], dto.aggregate_id);
    let params = (org, &dto.aggregate_id);
    let batch = db.query_row(BATCH, params, |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })?;
    let rows = db
        .prepare(ROWS)?
        .query_map(params, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let inserted = rows.len();
    case.check(org, &data, batch, rows, want.unwrap_or(inserted))?;
    Ok(inserted)
}

async fn counts(core: &Core, want: [i64; 7]) -> Check {
    let (host, _, _, ctx) = core.settlement_ports();
    let ctx = ctx?;
    let org = ctx.org_id.as_str();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let counts=db.query_row("SELECT
        (SELECT count(*) FROM imp_batch WHERE org_id=?1),
        (SELECT count(*) FROM imp_row WHERE org_id=?1),
        (SELECT count(*) FROM pii_vault_subject WHERE org_id=?1),
        (SELECT count(*) FROM pii_vault_key WHERE org_id=?1),
        (SELECT count(*) FROM pii_vault_cipher WHERE org_id=?1),
        (SELECT count(*) FROM pii_vault_blind_index WHERE org_id=?1),
        (SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type='migration.ingest')",
        [org],|r|Ok([r.get::<_,i64>(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?]))?;
    assert_eq!(counts, want);
    let mut stmt=db.prepare("SELECT raw FROM imp_row WHERE org_id=?1
        UNION ALL SELECT donor_profile_jcs FROM imp_batch WHERE org_id=?1
        UNION ALL SELECT payload_jcs || coalesce(result_jcs,'') FROM local_cmd_receipt WHERE org_id=?1
        UNION ALL SELECT payload_jcs FROM sys_outbox WHERE org_id=?1")?;
    for text in stmt.query_map([org], |r| r.get::<_, String>(0))? {
        sanitized(&text?);
    }
    Ok(())
}

async fn decrypted(core: &Core, dir: &str, seal: &str) -> Check<String> {
    let (host, _, _, ctx) = core.settlement_ports();
    let ctx = ctx?;
    let org = ctx.org_id.as_str();
    let keys = FileExternalRetentionKeyring::open_outside_db_dir(
        Path::new(seal).join("pii-retention-keyring.json"),
        Path::new(dir),
    )?;
    let tx = host.begin_immediate_write().await?;
    let slots = tx
        .conn()?
        .prepare(SLOTS)?
        .query_map([org], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    vault(&keys, org, slots)
}

fn fks(db: &Connection) -> Check<Vec<String>> {
    let mut stmt = db.prepare(
        "SELECT t.name||':'||f.id||':'||f.seq||':'||f.'from'||':'||f.'table'||':'||f.'to'
        FROM sqlite_schema t JOIN pragma_foreign_key_list(t.name) f
        WHERE t.name IN ('imp_batch','imp_row','imp_migration_run','imp_anomaly') ORDER BY 1",
    )?;
    let list = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for suffix in [
        ":batch_id:imp_batch:id",
        ":source_row_id:imp_row:id",
        ":run_id:imp_migration_run:id",
    ] {
        assert!(list.iter().any(|fk| fk.ends_with(suffix)), "{list:?}");
    }
    assert!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    Ok(list)
}

async fn foreign_and_upgrade(owner: &Core, body: &Value, first: &Case, subject: &str) -> Check {
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    reject(
        owner,
        command(&org, BAD, &json!({}))?,
        403,
        "aifina.auth.org_mismatch",
    )
    .await?;
    reject(
        &init.core,
        command(&org, FIRST, body)?,
        404,
        "axioma.archive.blob_not_found",
    )
    .await?;
    counts(&init.core, [0; 7]).await?;
    let (host, bus, _, ctx) = owner.settlement_ports();
    let mut wrong = ctx?;
    wrong.tenant_id = TenantId::generate();
    let e = bus
        .dispatch(
            &wrong,
            aifina_ports::CommandEnvelope {
                command_key: INGEST.into(),
                idempotency_key: "foreign-migration-attempt".into(),
                payload: body.to_owned(),
            },
        )
        .await
        .err()
        .ok_or("tenant escaped")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    let fresh = fks(host.begin_immediate_write().await?.conn()?)?;
    let check = |db: &Connection, tenant: &str| -> Check {
        let keys = db
            .prepare(PRIOR)?
            .query_map((org.as_str(), tenant), |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(keys, [OLD]);
        Ok(())
    };
    {
        let (host, _, _, ctx) = init.core.settlement_ports();
        let tenant = ctx?.tenant_id;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch("DROP INDEX imp_row_org_dedup_uq; DROP TABLE imp_anomaly")?;
        let binding = (org.as_str(), tenant.as_str());
        db.execute(COMPANY, binding)?;
        db.execute(PRIOR_BATCH, [org.as_str()])?;
        db.execute(PRIOR_ROW, [org.as_str()])?;
        db.execute(PRIOR_RUN, binding)?;
        check(db, tenant.as_str())?;
        for _ in 0..2 {
            aifina_store_sqlite::adapters::apply_data_plane_migrations(db)?;
            assert_eq!(fks(db)?, fresh);
            check(db, tenant.as_str())?;
        }
        tx.commit()?;
    }
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let other = reopen(&dir, &seal, &org).await?;
    {
        let (host, _, _, ctx) = other.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        check(tx.conn()?, ctx?.tenant_id.as_str())?;
        assert_eq!(fks(tx.conn()?)?, fresh);
        let unique:i64=tx.conn()?.query_row("SELECT count(*) FROM pragma_index_list('imp_row') WHERE name='imp_row_org_dedup_uq' AND \"unique\"=1",[],|r|r.get(0))?;
        assert_eq!(unique, 1);
    }
    let input = upload(&other, first).await?;
    let receipt = send(&other, &org, FIRST, &input).await?;
    inspect(&other, first, &receipt, Some(503)).await?;
    assert_ne!(decrypted(&other, &dir, &seal).await?, subject);
    shutdown_graceful(&other, 5000).await?;
    Ok(())
}

#[tokio::test]
async fn encrypted_intake_survives_rollback_contention_and_reopen() -> Check {
    let logs = record_logs()?;
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    let first = original()?;
    let bad = corrupt()?;
    let body = upload(&init.core, &first).await?;
    let malformed = upload(&init.core, &bad).await?;
    {
        let (host, _, _, ctx) = init.core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute(COMPANY, (org.as_str(), ctx?.tenant_id.as_str()))?;
        tx.conn()?.execute_batch(
            "CREATE TRIGGER stop_cipher BEFORE INSERT ON pii_vault_cipher
            BEGIN SELECT RAISE(ABORT,'interrupted vault write'); END",
        )?;
        tx.commit()?;
    }
    reject(
        &init.core,
        command(&org, BAD, &malformed)?,
        400,
        "aifina.validation.invalid_payload",
    )
    .await?;
    retained(&init.core, &bad).await?;
    reject(
        &init.core,
        command(&org, FIRST, &body)?,
        500,
        "aifina.tax.storage_error",
    )
    .await?;
    counts(&init.core, [0; 7]).await?;
    {
        let tx = init
            .core
            .settlement_ports()
            .0
            .begin_immediate_write()
            .await?;
        tx.conn()?.execute_batch("DROP TRIGGER stop_cipher")?;
        tx.commit()?;
    }
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let core = reopen(&dir, &seal, &org).await?;
    retained(&core, &first).await?;
    let (one, two) = {
        let barrier = tokio::sync::Barrier::new(2);
        let start = async |key: &str| {
            barrier.wait().await;
            send(&core, &org, key, &body).await
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::try_join!(start(FIRST), start(RIVAL))
        })
        .await??
    };
    assert_ne!(one.aggregate_id, two.aggregate_id);
    let mut winners = [
        inspect(&core, &first, &one, None).await?,
        inspect(&core, &first, &two, None).await?,
    ];
    winners.sort();
    assert_eq!(winners, [0, 503]);
    let mut changed = first.body(true, |bytes| Ok(digest(bytes)))?;
    changed["topology"] = json!("OPERATIONAL_ONLY");
    reject(
        &core,
        command(&org, FIRST, &changed)?,
        409,
        "aifina.idempotency.payload_mismatch",
    )
    .await?;
    replay(&core, &org, FIRST, &body, &one).await?;
    counts(&core, [2, 503, 1, 2, 2, 1, 2]).await?;
    let subject = decrypted(&core, &dir, &seal).await?;
    let mut saved = Vec::new();
    for case in matrix()? {
        let request = upload(&core, &case).await?;
        let receipt = send(&core, &org, case.key, &request).await?;
        inspect(&core, &case, &receipt, Some(case.inserted)).await?;
        saved.push((case, request, receipt));
    }
    counts(&core, [11, 2006, 1, 2, 2, 1, 11]).await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = reopen(&dir, &seal, &org).await?;
    retained(&core, &bad).await?;
    retained(&core, &first).await?;
    replay(&core, &org, FIRST, &body, &one).await?;
    replay(&core, &org, RIVAL, &body, &two).await?;
    for (case, request, receipt) in saved {
        retained(&core, &case).await?;
        replay(&core, &org, case.key, &request, &receipt).await?;
        inspect(&core, &case, &receipt, Some(case.inserted)).await?;
    }
    assert_eq!(decrypted(&core, &dir, &seal).await?, subject);
    foreign_and_upgrade(&core, &body, &first, &subject).await?;
    counts(&core, [11, 2006, 1, 2, 2, 1, 11]).await?;
    shutdown_graceful(&core, 5000).await?;
    check_logs(&logs)
}
