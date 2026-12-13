//! Annual filing through the encrypted native writer and an independent frozen predecessor.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_ports::CommandEnvelope;
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::license::{signed_license, test_signing_key};
use aifina_testkit::{statement_seal_scenario as s, vat_scenario::fixtures};
use s::{EDGES, ID, Res as TestRes, TABLES};

#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(unused_macros, reason = "typed ports preserve receipt identities")]
#[path = "support/journal_host.rs"]
mod journal_host;
use encrypted_connection::with_encrypted_conn;
#[expect(
    dead_code,
    reason = "only the frozen catalog and composite key checks apply"
)]
#[path = "support/tax_predecessor.rs"]
mod prior;
const PASSWORD: &str = "StoreTesting#2026!";

fn read(db: &Connection, c: &TenantCtx) -> TestRes<s::Evidence> {
    let mut stmt = db.prepare(s::SNAPSHOT)?;
    let mut rows = stmt.query([c.org_id.as_str(), ID])?;
    let row = rows.next()?.ok_or("snapshot missing")?;
    let data = (
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    );
    assert!(rows.next()?.is_none());
    Ok(data)
}
fn catalog(db: &Connection) -> TestRes {
    prior::keys(db, TABLES, EDGES)?;
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))?,
        "ok"
    );
    Ok(())
}

#[tokio::test]
async fn populated_predecessor() -> TestRes {
    let (root, _, _, _, init) = journal_host::initialize().await?;
    let mut c = init.core.settlement_ports().3?;
    c.org_id = OrgId::parse(fixtures::P41_ORG_ID)?;
    c.tenant_id = TenantId::parse(aifina_testkit::regcloud::TENANT)?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let path = root.path().join("store");
    let ks = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?;
    let key = ks
        .unlock_with_master_password(PASSWORD.as_bytes())?
        .dek_zeroizing();
    let file = path.join("archive.aifina");
    let open =
        || SqliteLifecycleHost::open(&file, &key, SyncProfile::Normal, DeviceProfile::Desktop, 0);
    let host = open()?;
    prior::seed(&host, &path).await?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(&s::predecessor(&c, false))?;
    s::history(read(tx.conn()?, &c)?);
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    for _ in 0..2 {
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        apply_data_plane_migrations(db)?;
        catalog(db)?;
        s::history(read(db, &c)?);
        tx.commit()?;
        host.suspend_or_shutdown(true).await?;
    }
    Ok(())
}

fn inspect(xml: &[u8], pdf: &[u8], full: bool) -> TestRes {
    let text = encoding_rs::WINDOWS_1251.decode(xml).0;
    for tag in [
        "ОснСр СумОтч=\"2953\"",
        "КредитЗадолж СумОтч=\"930\"",
        "ПрочОбяз СумОтч=\"1073\"",
        "НалПрибОпНеЧист СумОтч=\"-20\"",
        "ЧистПрибУб СумОтч=\"420\"",
    ] {
        assert!(text.contains(tag), "{tag}");
    }
    for tag in [
        "СвАудит НаимОрг=\"Аудит &amp; Ко\"",
        "АудитОтчет НаимФайлАО=\"NO_BUHAO_",
        "ПрАудит=\"1\"",
        "ОтчетИзмКап",
        "ДвижениеДен",
        "ВкладСоб СумОтч=\"3000\" СумПред=\"1000\"",
        "ПриобрВнАктив СумОтч=\"-1220\"",
        "ПродПТРУ СумОтч=\"200\"",
    ] {
        assert_eq!(text.contains(tag), full, "{tag}");
    }
    if let Some(exe) = std::env::var_os("AIFINA_VERAPDF") {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile()?;
        std::fs::write(file.path(), pdf)?;
        let result = std::process::Command::new(exe)
            .args(["--flavour", "2u", "--format", "text"])
            .arg(file.path())
            .output()?;
        let out = String::from_utf8(result.stdout)?;
        assert!(
            result.status.success() && out.starts_with("PASS"),
            "{out} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        eprintln!("veraPDF 2u PASS full={full}");
    }
    Ok(())
}

async fn annual(full: bool, race: bool) -> TestRes<s::Evidence> {
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    let open = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
    };
    let c = init.core.settlement_ports().3?;
    let mut others = [c.clone(), c.clone()];
    others[1].tenant_id = TenantId::generate();
    {
        let (db, bus, _, _) = init.core.settlement_ports();
        let tx = db.begin_immediate_write().await?;
        for other in &mut others {
            other.org_id = OrgId::generate();
        }
        for ctx in [&c, &others[0], &others[1]] {
            tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
        }
        tx.conn()?.execute_batch(&s::seed(&c, false, full)?)?;
        catalog(tx.conn()?)?;
        tx.commit()?;
        for other in &others {
            bus.dispatch(
                other,
                CommandEnvelope {
                    command_key: "lic.envelope.override".into(),
                    idempotency_key: format!("license-{}", other.org_id),
                    payload: serde_json::from_str(&signed_license(&test_signing_key())?)?,
                },
            )
            .await?;
        }
        if race {
            s::interrupt(
                &c,
                bus,
                init.core.statement_custody(),
                full,
                "axioma.archive.blob_not_found",
            )
            .await?;
            if full {
                s::recover(&c, init.core.statement_custody(), full).await?;
                let tx = db.begin_immediate_write().await?;
                tx.conn()?.execute_batch("CREATE TRIGGER interrupt_file BEFORE INSERT ON tax_return_file BEGIN SELECT RAISE(ABORT,'interrupted annual file'); END;")?;
                tx.commit()?;
                s::rollback(&c, bus).await?;
            }
            let tx = db.begin_immediate_write().await?;
            if full {
                tx.conn()?.execute_batch("DROP TRIGGER interrupt_file")?;
            }
            assert_eq!(
                tx.conn()?.query_row(
                    "SELECT count(*) FROM tax_return_snapshot WHERE org_id=?1",
                    [org.as_str()],
                    |r| r.get::<_, i64>(0)
                )?,
                0
            );
            tx.commit()?;
        }
    }
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let core = open().await?;
    s::recover(&c, core.statement_custody(), full).await?;
    let bus = core.settlement_ports().1;
    let rt = tokio::runtime::Handle::current();
    let receipts = s::commit(&c, full, race, |ctx, cmd| {
        rt.block_on(bus.dispatch(ctx, cmd))
    })?;
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = open().await?;
    let (db, bus, q, _) = core.settlement_ports();
    let tx = db.begin_immediate_write().await?;
    let ev = read(tx.conn()?, &c)?;
    tx.commit()?;
    let pdf = s::evidence(
        &c,
        core.statement_custody(),
        full,
        &ev,
        "axioma.archive.legal_hold_locked",
    )
    .await?;
    inspect(&ev.2, &pdf, full)?;
    s::replay(&c, bus, &q, &others, full, &receipts).await?;
    let tx = db.begin_immediate_write().await?;
    let conn = tx.conn()?;
    assert_eq!(conn.query_row("SELECT count(*) FROM fin_period_lock WHERE org_id=?1 AND book_code='RSBU' AND lock_status='BFO_APPROVED_SEALED' AND lock_epoch=4",[org.as_str()],|r|r.get::<_,i64>(0))?,12);
    assert_eq!(read(conn, &c)?, ev);
    for other in others {
        assert!(
            !conn
                .prepare(s::SNAPSHOT)?
                .exists([other.org_id.as_str(), ID])?
        );
    }
    catalog(conn)?;
    tx.commit()?;
    drop(q);
    shutdown_graceful(&core, 5000).await?;
    Ok(ev)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn custody_restart_and_terminal_seal() -> TestRes {
    let serial = annual(true, false).await?;
    let raced = annual(true, true).await?;
    assert_eq!(serial.1, raced.1);
    assert_eq!(serial.3, raced.3);
    annual(false, true).await?;
    Ok(())
}

#[test]
fn reproducible_signed_pack() -> TestRes {
    let build = || {
        fixtures::signed_release(
            1_800_000_000,
            &[
                "forms/fns/0710099_511/mapping.json",
                "forms/fns/0710099_511/profile.json",
                "forms/fns/0710099_511/ks_girbo_511.json",
                "forms/fns/0710099_511/schema.zip",
                "templates/typst/bfo_0710099_159n.typ",
            ],
        )
    };
    let first = build()?;
    let second = build()?;
    assert_eq!(first.digest, second.digest);
    eprintln!("signed ATCP {}", first.digest);
    Ok(())
}
