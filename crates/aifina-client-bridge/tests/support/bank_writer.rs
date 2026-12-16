//! Sealed writer, restart and precommit checks shared by the bank schedules.
use super::*;
pub(super) const PASSWORD: &str = "StoreTesting#2026!";
pub(super) fn context() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

pub(super) fn writer(path: &Path, dek: &Zeroizing<[u8; 32]>) -> Check<Arc<SqliteLifecycleHost>> {
    Ok(Arc::new(SqliteLifecycleHost::open(
        path,
        dek,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?))
}

// Keep the native fixture's external authority independent from both database copies.
pub(super) struct Authority<'a> {
    home: &'a Path,
    seal: &'a Path,
    signer: SigningKey,
    dek: Zeroizing<[u8; 32]>,
}
impl<'a> Authority<'a> {
    pub(super) fn new(home: &'a Path, seal: &'a Path) -> Check<Self> {
        let ks = ThreeSlotKeystoreFile::read_from_file(&home.join("standalone.aifina.keystore"))?;
        let dek = ks
            .unlock_with_master_password(PASSWORD.as_bytes())?
            .dek_zeroizing();
        let raw = Zeroizing::new(std::fs::read_to_string(seal.join("authority.key"))?);
        let mut seed = Zeroizing::new([0; 32]);
        hex::decode_to_slice(raw.trim(), seed.as_mut())?;
        Ok(Self {
            home,
            seal,
            signer: SigningKey::from_bytes(&seed),
            dek,
        })
    }

    fn verify(
        &self,
        db: &aifina_store_sqlite::rusqlite::Connection,
    ) -> Check<(LocalAuthorityAnchor, LocalDbAuthorityState)> {
        let (lineage_id,epoch,seq):(String,i64,i64)=db.query_row(
            "SELECT active_lineage_id,writer_epoch,effect_seq FROM _aifina_authority_state WHERE id=1",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let local = LocalDbAuthorityState {
            lineage_id,
            writer_epoch: epoch.try_into()?,
            effect_seq: seq.try_into()?,
            doc_numbers: Default::default(),
        };
        assert!(!db.prepare("SELECT 1 FROM sys_doc_sequence")?.exists([])?);
        let anchor = LocalAuthorityAnchor::load_and_verify(
            self.seal.join("seal.jcs"),
            self.home,
            self.signer.verifying_key(),
            &local,
        )?;
        Ok((anchor, local))
    }
    pub(super) async fn open(&self, file: &str) -> Check<Arc<SqliteBankStore>> {
        let host = writer(&self.home.join(file), &self.dek)?;
        let tx = host.begin_immediate_write().await?;
        let (anchor, _) = self.verify(tx.conn()?)?;
        tx.commit()?;
        Ok(Arc::new(SqliteBankStore(
            host,
            Arc::new(RwLock::new(anchor)),
        )))
    }
    pub(super) async fn promote(
        &self,
        old: &SqliteBankStore,
        epoch: u64,
    ) -> Check<SqliteBankStore> {
        let tx = old.0.begin_immediate_write().await?;
        let (mut next, mut state) = self.verify(tx.conn()?)?;
        if epoch == 2 {
            next.fence_after_commit_failure("writer frozen for recovery");
        }
        next.enter_fenced_reconciliation()?;
        let lineage = state.lineage_id.to_owned();
        next.reconcile_doc_sequences_and_promote(
            &mut state,
            lineage,
            &Default::default(),
            &self.signer,
        )?;
        assert_eq!(state.writer_epoch, epoch);
        assert_eq!(
            tx.conn()?.execute(
                "UPDATE _aifina_authority_state SET writer_epoch=?1
          WHERE id=1 AND writer_epoch=1 AND active_lineage_id=?2",
                (i64::try_from(epoch)?, state.lineage_id)
            )?,
            1
        );
        tx.commit()?;
        Ok(SqliteBankStore(old.0.clone(), Arc::new(RwLock::new(next))))
    }
}

pub(super) async fn native_queue(
    dir: &str,
    seal: &str,
    c: &TenantCtx,
    expiry: i64,
) -> Check<(String, String)> {
    let org = &c.org_id;
    let reopen = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    installation::inspect(dir, |db| {
        installation::keys(db)?;
        db.execute(catalog::USD, [])?;
        db.execute(catalog::ORGANIZATION, [org.as_str(), c.tenant_id.as_str()])?;
        db.execute_batch(&bank_lease::parents(org.as_str()))?;
        db.execute(
            "UPDATE bnk_connection SET expires_at_ms=?2 WHERE org_id=?1",
            (org.as_str(), expiry),
        )?;
        db.execute_batch("CREATE TRIGGER reject_qr BEFORE INSERT ON local_cmd_receipt
          WHEN NEW.command_type='bank.generate_sbp_qr' AND EXISTS (SELECT 1 FROM bnk_sync_job WHERE org_id=NEW.org_id)
          BEGIN SELECT RAISE(ABORT,'precommit'); END;")?;
        Ok(())
    })?;
    let core = reopen().await?;
    let send = || envelope(org, qr("refresh"));
    let e = dispatch_command(&core, send()?)
        .await
        .err()
        .ok_or("trigger")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (500, "aifina.infra.sqlite_write_failed")
    );
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let counts = "SELECT (SELECT count(*) FROM bnk_sync_job WHERE org_id=?1),
      (SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type='bank.generate_sbp_qr')";
    installation::inspect(dir, |db| {
        db.execute_batch("DROP TRIGGER reject_qr")?;
        assert_eq!(
            db.query_row(counts, [org.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?,
            (0, 0)
        );
        Ok(())
    })?;
    let core = reopen().await?;
    drop(dispatch_command(&core, send()?).await?);
    let replay = dispatch_command(&core, send()?).await?;
    assert!(replay.idempotency_replayed);
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let core = reopen().await?;
    let again = dispatch_command(&core, send()?).await?;
    assert!(again.idempotency_replayed);
    assert_eq!(again.cmd_receipt_id, replay.cmd_receipt_id);
    assert_eq!(again.aggregate_id, replay.aggregate_id);
    let read: Result<Value, String> = (callbacks!(query, core))(CONNECTIONS, json!({})).await;
    assert_eq!(read?, json!([{"id":CONN,"provider":"tochka"}]));
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    installation::inspect(dir, |db| {
        assert_eq!(
            db.query_row(counts, [org.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?,
            (1, 1)
        );
        assert_eq!(db.query_row("SELECT id FROM bnk_sync_job WHERE org_id=?1 AND state='QUEUED' AND request_key='metadata-contract-refresh'",
            [org.as_str()], |r| r.get::<_, String>(0))?, again.aggregate_id);
        Ok(())
    })?;
    Ok((again.aggregate_id, again.cmd_receipt_id))
}
