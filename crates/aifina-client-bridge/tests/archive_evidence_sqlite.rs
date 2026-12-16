//! Encrypted native receipt, restart and post-commit evidence checks.
#![forbid(unsafe_code)]
#[path = "../../aifina-testkit/tests/support/archive_delivery.rs"]
mod delivery;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, ru_tks::SqliteDeliveryStore, tax},
    local_authority_anchor::{LocalAuthorityAnchor, LocalDbAuthorityState},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    archive_evidence_scenario::*,
    archive_retention_scenario::{CONTROL, Res, VIEW, seal},
    document_scenario::Call,
};
use journal_host::*;
use serde_json::{Value, json};
use std::{path::Path, sync::RwLock};
use zeroize::Zeroizing;
const PASSWORD: &str = "StoreTesting#2026!";

fn context(org: OrgId) -> Res<TenantCtx> {
    let suffix = &org.as_str()[4..];
    Ok(TenantCtx {
        tenant_id: TenantId::parse(&format!("ten_{suffix}"))?,
        actor_id: ActorId::parse(&format!("{}_{suffix}", ActorId::PREFIX))?,
        org_id: org,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        staff_epoch: 1,
        policy_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}
fn schema(db: &Connection) -> Res {
    let mut q=db.prepare("SELECT m.name||':'||group_concat(f.[from],',' ORDER BY f.seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY f.seq)
 FROM sqlite_schema m,pragma_foreign_key_list(m.name) f WHERE m.type='table' AND m.name IN ('doc_archive_evidence','ru_tks_demand_archive_item','ru_tks_demand_archive_response') GROUP BY m.name,f.id ORDER BY 1")?;
    let keys = q
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    assert_eq!(keys, KEYS);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    Ok(())
}
fn install(db: &Connection, c: &TenantCtx, demand: &str) -> Res {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
 VALUES(?1,?2,1,'Company','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[c.org_id.as_str(),c.tenant_id.as_str()])?;
    let day = BusinessDate::parse("2026-03-05")?;
    db.execute_batch(&inbound(&c.org_id, demand, day, false)?)?;
    Ok(())
}
fn local(
    db: &Connection,
    c: &TenantCtx,
    call: Call,
    at: i64,
) -> Result<String, aifina_core::ProblemDetails> {
    let mut writer = c.to_owned();
    writer.correlation_id = CommandReceiptId::generate();
    tax::command(db, &writer, call.key, &call.body, &call.idempotency, at)
}
fn result(db: &Connection, c: &TenantCtx) -> Res<Value> {
    let raw:String=db.query_row("SELECT payload FROM sync_outbox WHERE org_id=?1 AND item_type='ru.tks.build_archive_package' AND idempotency_key='metadata-contract-build'",[c.org_id.as_str()],|r|r.get(0))?;
    let value = serde_json::from_str(&raw)?;
    assert_eq!(raw, canonicalize_jcs_string(&value)?);
    Ok(value)
}
fn isolation(db: &Connection, owner: &TenantCtx) -> Res {
    let before = result(db, owner)?;
    for tenant in [owner.tenant_id.to_owned(), TenantId::generate()] {
        let mut c = context(OrgId::generate())?;
        c.tenant_id = tenant;
        install(db, &c, OTHER)?;
        local(db, &c, seal(CONTROL, "control"), NOW)?;
        let raw = local(db, &c, package(OTHER, "control-package"), NOW)?;
        let id = serde_json::from_str::<Value>(&raw)?["submissionId"].to_owned();
        let read = |id: &Value| tax::query(db, &c, "ru.tks.prepare", &json!({"returnId":id}), NOW);
        assert_eq!(read(&id)?.data["formKnd"], "1184076");
        let e = read(&before["submissionId"]).err().ok_or("foreign read")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.tax.invalid_input")
        );
        let e = local(db, &c, package(DEMAND, "foreign"), NOW)
            .err()
            .ok_or("foreign write")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (404, "aifina.resource.not_found")
        );
        assert_eq!(result(db, owner)?, before);
    }
    Ok(())
}

async fn approve(h: &SqliteLifecycleHost, c: &TenantCtx, data: &Value) -> Res {
    let (id, _) = inspect(data)?;
    let tx = h.begin_immediate_write().await?;
    tx.conn()?.execute_batch(&signer(
        c,
        data["digestToSign"].as_str().ok_or("digest")?,
        NOW,
        false,
    )?)?;
    tx.commit()?;
    for (tag, sql, time, status, code) in [
        (
            "revoked",
            "UPDATE doc_mchd_cache SET status='REVOKED' WHERE org_id=?1",
            NOW,
            403,
            "aifina.authz.access_denied",
        ),
        (
            "scope",
            r#"UPDATE doc_mchd_registry SET authority_jcs='["03","21"]' WHERE org_id=?1"#,
            NOW,
            403,
            "aifina.authz.access_denied",
        ),
        (
            "late",
            "UPDATE doc_mchd_registry SET valid_from_ms=0 WHERE org_id=?1",
            NOW + 1000,
            422,
            "aifina.validation.invalid_payload",
        ),
    ] {
        let tx = h.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(db.execute(sql, [c.org_id.as_str()])?, 1);
        let call = submit(&id, tag);
        let err = delivery::approved(c, &call.body, time)?
            .run(async { local(db, c, call, time) })
            .await
            .err()
            .ok_or("accepted invalid submission")?;
        assert_eq!((err.status, err.code.as_str()), (status, code), "{err}");
        assert_eq!(
            tax::query(db, c, "ru.tks.outbox", &json!({}), time)?.data,
            json!([])
        );
        drop(tx);
    }
    let tx = h.begin_immediate_write().await?;
    let call = submit(&id, "valid");
    let db = tx.conn()?;
    let raw = delivery::approved(c, &call.body, NOW)?
        .run(async { local(db, c, call, NOW) })
        .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&raw)?,
        json!({"aggregateId":id,"status":"QUEUED"})
    );
    tx.commit()?;
    Ok(())
}

async fn authority(
    h: &SqliteLifecycleHost,
    base: &Path,
    seal: &Path,
) -> Res<RwLock<LocalAuthorityAnchor>> {
    let tx = h.begin_immediate_write().await?;
    let (lineage_id, epoch, seq): (String, i64, i64) = tx.conn()?.query_row(
        "SELECT active_lineage_id,writer_epoch,effect_seq FROM _aifina_authority_state WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let state = LocalDbAuthorityState {
        lineage_id,
        writer_epoch: u64::try_from(epoch)?,
        effect_seq: u64::try_from(seq)?,
        doc_numbers: Default::default(),
    };
    let raw = Zeroizing::new(std::fs::read_to_string(seal.join("authority.key"))?);
    let mut key = Zeroizing::new([0; 32]);
    hex::decode_to_slice(raw.trim(), key.as_mut())?;
    let vk = ed25519_dalek::SigningKey::from_bytes(&key).verifying_key();
    Ok(RwLock::new(LocalAuthorityAnchor::load_and_verify(
        seal.join("seal.jcs"),
        base,
        vk,
        &state,
    )?))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archived_submission() -> Res {
    if delivery::configured("archived_submission")? {
        return Ok(());
    }
    let (_dir, dir, anchor, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let c = context(org.to_owned())?;
    let base = Path::new(&dir);
    let keys = ThreeSlotKeystoreFile::read_from_file(&base.join("standalone.aifina.keystore"))?
        .unlock_with_master_password(PASSWORD.as_bytes())?;
    let lifecycle = || {
        SqliteLifecycleHost::open(
            base.join("standalone.aifina"),
            &keys.dek_zeroizing(),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    let open = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            anchor.to_owned(),
        )
        .await
    };
    {
        let h = lifecycle()?;
        let tx = h.begin_immediate_write().await?;
        let db = tx.conn()?;
        schema(db)?;
        db.execute_batch(BEFORE)?;
        install(db, &c, DEMAND)?;
        db.execute_batch(&calendar(BusinessDate::parse("2026-03-05")?)?)?;
        db.execute_batch(&timestamp(&c, false))?;
        tx.commit()?;
        for _ in 0..2 {
            let tx = h.begin_immediate_write().await?;
            apply_data_plane_migrations(tx.conn()?)?;
            schema(tx.conn()?)?;
            tx.commit()?;
        }
    }
    let core = open().await?;
    originals(
        async |call| {
            Ok(dispatch_command(&core, envelope(&org, call)?)
                .await?
                .aggregate_id)
        },
        async |id: &str| Ok((callbacks!(query, core))(VIEW, json!({"id":id})).await?),
    )
    .await?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    {
        let h = lifecycle()?;
        let tx = h.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&history(&org, false)?)?;
        tx.conn()?.execute_batch("CREATE TRIGGER cut BEFORE INSERT ON local_cmd_receipt WHEN NEW.command_type='ru.tks.build_archive_package' AND EXISTS(SELECT 1 FROM sys_outbox WHERE org_id=NEW.org_id AND topic='ru.tks.archive.prepared') BEGIN SELECT RAISE(ABORT,'cut after inventory'); END;")?;
        tx.commit()?;
        windows(&h, &c).await?;
    }
    let core = open().await?;
    let build = || envelope(&org, package(DEMAND, "build"));
    let e = dispatch_command(&core, build()?).await.expect_err("cut");
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (
            500,
            "aifina.infra.sqlite_write_failed",
            "Internal server error"
        )
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    {
        let h = lifecycle()?;
        let tx = h.begin_immediate_write().await?;
        assert!(
            !tx.conn()?
                .prepare(
                    "SELECT 1 FROM sys_outbox WHERE org_id=?1 AND topic='ru.tks.archive.prepared'"
                )?
                .exists([org.as_str()])?
        );
        tx.conn()?.execute_batch("DROP TRIGGER cut")?;
        tx.commit()?;
    }
    let core = open().await?;
    let gate = tokio::sync::Barrier::new(2);
    let run = async || -> Res<_> {
        gate.wait().await;
        Ok(dispatch_command(&core, build()?).await?)
    };
    let (a, b) = tokio::try_join!(run(), run())?;
    assert_ne!(a.idempotency_replayed, b.idempotency_replayed);
    assert_eq!(a.cmd_receipt_id, b.cmd_receipt_id);
    CommandReceiptId::parse(&a.cmd_receipt_id)?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = open().await?;
    let replay = dispatch_command(&core, build()?).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, a.cmd_receipt_id);
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let data = {
        let h = lifecycle()?;
        let tx = h.begin_immediate_write().await?;
        result(tx.conn()?, &c)?
    };
    let (id, hash) = inspect(&data)?;
    let core = open().await?;
    let e = dispatch_command(&core, envelope(&org, submit(&id, "unapproved"))?)
        .await
        .expect_err("no proof");
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.auth.ai_execution_forbidden")
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let auth = async |h: &SqliteLifecycleHost| authority(h, base, Path::new(&anchor)).await;
    {
        let h = lifecycle()?;
        {
            let tx = h.begin_immediate_write().await?;
            isolation(tx.conn()?, &c)?;
        }
        approve(&h, &c, &data).await?;
        delivery::claim(&SqliteDeliveryStore(&h, &auth(&h).await?), &c, &id, NOW).await?;
        h.suspend_or_shutdown(true).await?;
    }
    let h = lifecycle()?;
    let cas = LocalVaultCasAdapter::new(base.join("cas_vault"), keys.dmk_zeroizing())?;
    let anchor = auth(&h).await?;
    let store = SqliteDeliveryStore(&h, &anchor);
    let pdo = delivery::reconcile(&store, &c, &id, &cas, NOW).await?;
    for _ in 0..2 {
        let tx = h.begin_immediate_write().await?;
        let db = tx.conn()?;
        apply_data_plane_migrations(db)?;
        schema(db)?;
        assert_eq!(result(db, &c)?, data);
        assert_eq!(db.query_row("SELECT lower(hex(inventory_sha256)) FROM ru_tks_demand_archive_response WHERE org_id=?1 AND id=?2",[org.as_str(),id.as_str()],|r|r.get::<_,String>(0))?,hash);
        let rows = db
            .prepare(RESPONSE)?
            .query_map([org.as_str(), id.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        accepted(rows, "2026-03-07", NOW);
        assert_eq!(
            tax::query(db, &c, "ru.tks.pdo", &json!({"submissionId":id}), NOW)?.data,
            pdo
        );
        let e = db
            .execute(
                "DELETE FROM ru_tks_demand_archive_response WHERE org_id=?1 AND id=?2",
                [org.as_str(), id.as_str()],
            )
            .expect_err("immutable");
        assert_eq!(e.sqlite_error().ok_or("sqlite")?.extended_code, 1811);
        tx.commit()?;
    }
    recover_every_scan_page(&h).await
}

async fn recover_every_scan_page(h: &SqliteLifecycleHost) -> Res {
    let c = context(OrgId::generate())?;
    let tx = h.begin_immediate_write().await?;
    let db = tx.conn()?;
    install(db, &c, DEMAND)?;
    originals(
        async |call| {
            let v: Value = serde_json::from_str(&local(db, &c, call, NOW)?)?;
            Ok(v["aggregateId"].as_str().ok_or("document")?.into())
        },
        async |id: &str| Ok(tax::query(db, &c, VIEW, &json!({"id":id}), NOW)?.data),
    )
    .await?;
    // RGB24 with four-byte aligned rows. Five 19 MiB rasters at 100 DPI.
    let mut pixels = Vec::new();
    let mut size = 0;
    for level in [10_u8, 20, 30, 40, 50] {
        let raster = vec![level; 4864 * 4096];
        size += raster.len();
        for row in raster.as_chunks::<4864>().0 {
            pixels.extend_from_slice(&row[..4863]);
        }
    }
    assert_eq!(size, 95 * 1024 * 1024);
    db.execute_batch("CREATE TEMP TABLE scan_input(rgb TEXT)")?;
    db.execute("INSERT INTO scan_input VALUES(?1)", [hex::encode(pixels)])?;
    db.execute_batch(&full_scan(&c.org_id)?)?;
    let result = serde_json::from_str(&local(db, &c, package(DEMAND, "full"), NOW)?)?;
    let mut levels = Vec::new();
    check_files(&result, 2, |index, bytes| {
        let pdf = lopdf::Document::load_mem(bytes)?;
        let count = [4, 1][index - 1];
        let ids = pdf.get_pages();
        assert_eq!(ids.len(), count);
        for id in ids.into_values() {
            let images = pdf.get_page_images(id)?;
            let [img] = images.as_slice() else {
                return Err("image count".into());
            };
            assert_eq!(
                (img.width, img.height, img.bits_per_component),
                (2432, 6144, Some(8))
            );
            assert_eq!(img.content.len(), 2432 * 6144);
            levels.push(img.content[0]);
            assert!(img.content.iter().all(|&b| b == img.content[0]));
        }
        Ok(())
    })?;
    assert_eq!(levels, [10, 20, 30, 40, 50]);
    Ok(())
}

async fn windows(h: &SqliteLifecycleHost, c: &TenantCtx) -> Res {
    let key = "docs.archive.restamp_due";
    let drain = |db: &Connection, at| local(db, c, Call::new(key, "drain", json!({})), at);
    let tx = h.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        serde_json::from_str::<Value>(&drain(db, 1_820_418_359_000)?)?,
        json!({"aggregateId":c.org_id,"processed":0})
    );
    let serial = local(db, c, package(DEMAND, "serial"), NOW)?;
    inspect(&serde_json::from_str(&serial)?)?;
    assert_eq!(db.execute("UPDATE sys_outbox SET payload_jcs=replace(payload_jcs,'[0,','[1,') WHERE org_id=?1 AND topic='docs.archive.restamp'",[c.org_id.as_str()])?, 1);
    let stale = drain(db, 1_820_504_759_000).err().ok_or("stale pin")?;
    assert_eq!(
        (stale.status, stale.code.as_str()),
        (409, "aifina.archive.evidence_conflict")
    );
    drop(tx);
    for (at, status, code) in [
        (1_820_504_759_000, 503, "aifina.infra.upstream_unavailable"),
        (1_820_591_159_000, 503, "aifina.infra.upstream_unavailable"),
        (
            1_828_280_759_000,
            422,
            "aifina.crypto.cades_a_restamp_window_violation",
        ),
    ] {
        let tx = h.begin_immediate_write().await?;
        let e = drain(tx.conn()?, at).err().ok_or("unexpected append")?;
        assert_eq!((e.status, e.code.as_str()), (status, code), "{e}");
        drop(tx);
        let tx = h.begin_immediate_write().await?;
        pending(
            tx.conn()?
                .prepare(SCHEDULE)?
                .query_map([c.org_id.as_str()], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<Result<Vec<_>, _>>()?,
        )?;
    }
    Ok(())
}
