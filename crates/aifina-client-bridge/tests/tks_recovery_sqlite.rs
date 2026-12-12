//! Native encrypted relay with a signed authority seal, writer handover and durable CAS.
use aifina_client_bridge::api::{
    KeystoreUnlockCredential, open_local_core, query_metadata, shutdown_graceful,
};
use aifina_store_sqlite::{
    adapters::{ru_tks::SqliteDeliveryStore, tax},
    local_authority_anchor::{LocalAuthorityAnchor, LocalDbAuthorityState},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    rusqlite::{self, Connection},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    three_slot_keystore::{MasterKeyBundle, ThreeSlotKeystoreFile},
};
use aifina_testkit::tks_receipts::*;
use ed25519_dalek::SigningKey;
use std::{path::Path, sync::RwLock};
use zeroize::Zeroizing;
#[expect(
    unused_macros,
    dead_code,
    reason = "Use native initialization without journal command callbacks"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/receipt_hold.rs"]
mod receipt_hold;
#[path = "../../aifina-testkit/tests/support/tks_recovery.rs"]
mod recovery;
use recovery::{Case, FAULTS, QUEUED, TestResult, outage};

const PASSWORD: &str = "StoreTesting#2026!";
const FENCED: &str = "aifina.sys.placement_fenced";

#[tokio::test]
async fn takeover_before_send_and_after_lost_response() -> TestResult {
    for mode in ["paused", "accepted", "bare", "switched", "standby"] {
        Box::pin(run(mode)).await?;
    }
    Ok(())
}

struct Writer {
    host: SqliteLifecycleHost,
    seal: RwLock<LocalAuthorityAnchor>,
    vault: LocalVaultCasAdapter,
}
fn state(db: &Connection) -> TestResult<LocalDbAuthorityState> {
    let (lineage_id, epoch, seq): (String, i64, i64) = db.query_row(
        "SELECT active_lineage_id,writer_epoch,effect_seq FROM _aifina_authority_state WHERE id=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(LocalDbAuthorityState {
        lineage_id,
        writer_epoch: u64::try_from(epoch)?,
        effect_seq: u64::try_from(seq)?,
        doc_numbers: Default::default(),
    })
}

impl Writer {
    async fn open(
        dir: &Path,
        seal: &Path,
        key: &SigningKey,
        bundle: &MasterKeyBundle,
    ) -> TestResult<Self> {
        let host = SqliteLifecycleHost::open(
            dir.join("standalone.aifina"),
            &bundle.dek_zeroizing(),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?;
        let tx = host.begin_immediate_write().await?;
        let local = state(tx.conn()?)?;
        let anchor = LocalAuthorityAnchor::load_and_verify(
            seal.join("seal.jcs"),
            dir,
            key.verifying_key(),
            &local,
        )?;
        anchor.assert_write_allowed()?;
        assert_eq!(anchor.seal().expected_writer_epoch, local.writer_epoch);
        tx.commit()?;
        let vault = LocalVaultCasAdapter::new(dir.join("cas"), bundle.dmk_zeroizing())?;
        Ok(Self {
            host,
            seal: RwLock::new(anchor),
            vault,
        })
    }
    fn store(&self) -> SqliteDeliveryStore<'_> {
        SqliteDeliveryStore(&self.host, &self.seal)
    }

    async fn queue(&self, case: &Case) -> TestResult {
        let tx = self.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
            VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",
            [case.ctx.org_id.as_str(),case.ctx.tenant_id.as_str()])?;
        let (global, rows) = filing(false)?;
        db.execute_batch(&global)?;
        db.execute_batch(&rows)?;
        tx.commit()?;
        let tx = self.host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let (approval, body) = case.approved()?;
        let response = approval
            .run(async {
                tax::command(
                    conn,
                    &case.ctx,
                    "ru.tks.submit",
                    &body,
                    "approved-return-731",
                    CLAIM_AT,
                )
            })
            .await?;
        assert_eq!(response, QUEUED);
        tx.commit()?;
        Ok(())
    }

    async fn verify(&self, delivered: bool) -> TestResult<Option<String>> {
        let tx = self.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for (sql, expect) in evidence(delivered) {
            let actual = db
                .prepare(&sql)?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            assert_eq!(actual, expect);
        }
        let event = db.query_row(
            "SELECT min(event_id) FROM sys_outbox WHERE org_id=?1 AND topic='ru.tks.pdo'",
            [aifina_testkit::tks_history::ORG],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(event)
    }

    async fn promote(
        &self,
        dir: &Path,
        seal: &Path,
        key: &SigningKey,
    ) -> TestResult<RwLock<LocalAuthorityAnchor>> {
        let tx = self.host.begin_immediate_write().await?;
        let mut local = state(tx.conn()?)?;
        let mut next = LocalAuthorityAnchor::load_and_verify(
            seal.join("seal.jcs"),
            dir,
            key.verifying_key(),
            &local,
        )?;
        next.fence_after_commit_failure("reconcile interrupted writer");
        next.enter_fenced_reconciliation()?;
        // Keep lineage fixed to isolate an epoch-only mismatch on the old handle.
        let lineage = local.lineage_id.to_owned();
        next.reconcile_doc_sequences_and_promote(&mut local, lineage, &Default::default(), key)?;
        assert_eq!(local.writer_epoch, 2);
        assert_eq!(tx.conn()?.execute("UPDATE _aifina_authority_state SET writer_epoch=?1 WHERE id=1 AND writer_epoch=1 AND active_lineage_id=?2",
            (i64::try_from(local.writer_epoch)?,&local.lineage_id))?,1);
        tx.commit()?;
        // A separately signed, active writer at epoch two with the wrong lineage.
        let mut wrong = next.seal().payload();
        wrong.active_lineage_id = "lin_01J00000000000000000000732".into();
        let other = LocalAuthorityAnchor::initialize_new(seal.join("other.jcs"), dir, wrong, key)?;
        other.assert_write_allowed()?;
        Ok(RwLock::new(other))
    }

    async fn close(self) -> TestResult {
        self.host.suspend_or_shutdown(true).await?;
        Ok(())
    }
}

async fn run(mode: &'static str) -> TestResult {
    let case = Case::new()?;
    let (_root, dir, seal, org, init) =
        journal_host::initialize_for(case.ctx.org_id.to_owned()).await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);
    let path = Path::new(&dir);
    let authority = Path::new(&seal);
    let ks = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?;
    let bundle = ks.unlock_with_master_password(PASSWORD.as_bytes())?;
    let hex = Zeroizing::new(std::fs::read_to_string(authority.join("authority.key"))?);
    let mut seed = Zeroizing::new([0; 32]);
    hex::decode_to_slice(hex.trim(), seed.as_mut())?;
    let key = SigningKey::from_bytes(&seed);
    let open = || Writer::open(path, authority, &key, &bundle);
    let old = open().await?;
    old.queue(&case).await?;
    receipt_hold::refuse_nonstatutory(&case, &old).await?;
    if !matches!(mode, "paused" | "accepted") {
        let provider = case.outage(&old.store(), mode).await?;
        old.close().await?;
        let new = open().await?;
        case.resume(&new.store(), &new.vault, &provider).await?;
        let tx = new.host.begin_immediate_write().await?;
        let actual: String = tx
            .conn()?
            .query_row(outage::STATE, [org.as_str(), ID], |r| r.get(0))?;
        assert_eq!(actual, outage::expected(mode));
        tx.commit()?;
        return new.close().await;
    }
    let accepted = mode == "accepted";
    let winner = case.race(&old.store()).await?;
    old.verify(false).await?;
    let wrong = if accepted {
        case.send(
            &old.store(),
            winner,
            503,
            "aifina.infra.upstream_unavailable",
        )
        .await?;
        old.promote(path, authority, &key).await?
    } else {
        let wrong = old.promote(path, authority, &key).await?;
        case.send(&old.store(), winner, 409, FENCED).await?;
        wrong
    };
    case.fenced(|| old.store(), 409, FENCED).await?;
    case.fenced(|| SqliteDeliveryStore(&old.host, &wrong), 409, FENCED)
        .await?;
    old.close().await?;
    let current = open().await?;
    current.verify(false).await?;
    if !accepted {
        case.unresolved(&current.store(), &current.vault).await?;
        current.verify(false).await?;
        return current.close().await;
    }
    case.invalid_receipts(&current.store()).await?;
    current.verify(false).await?;
    receipt_hold::verify(&case, &current).await?;
    faults(&case, &current).await?;
    current.close().await?;

    let next = open().await?;
    next.verify(false).await?;
    case.reconcile(&next.store(), &next.vault).await?;
    let original = next.verify(true).await?.ok_or("missing receipt")?;
    next.close().await?;
    let last = open().await?;
    receipt_hold::locked(&org, &last.vault).await?;
    case.replay(&last.store(), &last.vault).await?;
    assert_eq!(last.verify(true).await?, Some(original));
    last.close().await?;

    let core = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    let raw = query_metadata(
        &core,
        "ru.tks.pdo".into(),
        format!(r#"{{"submissionId":"{ID}"}}"#),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(raw, PDO);
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn faults(case: &Case, w: &Writer) -> TestResult {
    for (table, action, detail) in FAULTS {
        let tx = w.host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&format!("CREATE TEMP TRIGGER suppress_ack BEFORE {action} ON {table} BEGIN SELECT RAISE(IGNORE); END;"))?;
        tx.commit()?;
        case.fault(&w.store(), &w.vault, action, detail).await?;
        w.verify(false).await?;
        let tx = w.host.begin_immediate_write().await?;
        tx.conn()?.execute_batch("DROP TRIGGER suppress_ack")?;
        tx.commit()?;
    }
    Ok(())
}
