//! Real native command and semantic hosts over two encrypted databases.
#![forbid(unsafe_code)]
#[path = "../../aifina-api/tests/support/close/mod.rs"]
mod close;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(
    unused_macros,
    reason = "This contract checks the typed receipt and error DTOs directly"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::{
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::{
    document_scenario::Call, month_close_fixtures::seed_month_close_tax_pack_sql,
    tax_bundle::Release,
};
use close::{
    FINDINGS, Host, INVALID_INPUTS, Res, period,
    releases::{self, bundle, inputs},
};
use encrypted_connection::with_encrypted_conn;
use flutter_rust_bridge::RustOpaqueNom;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
const PASSWORD: &str = "StoreTesting#2026!";

struct Store {
    _root: tempfile::TempDir,
    dir: String,
    seal: String,
    org: OrgId,
}
struct Native<'a> {
    core: RustOpaqueNom<AifinaLocalCore>,
    org: &'a OrgId,
    observer: Connection,
}
impl Store {
    async fn create(packs: &[Release; 2]) -> Res<Self> {
        let (root, dir, seal, org, init) = journal_host::initialize().await?;
        shutdown_graceful(&init.core, 5000)
            .await
            .map_err(|e| e.to_string())?;
        drop(init);
        let seed = close::seed(&org, false, packs)?;
        with_encrypted_conn(Path::new(&dir), |db| {
            db.execute("INSERT OR REPLACE INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES (?1,1000,'Test','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str()]).map_err(|e|e.to_string())?;
            db.execute_batch(&seed_month_close_tax_pack_sql())
                .map_err(|e| e.to_string())?;
            db.execute_batch(&seed).map_err(|e| e.to_string())
        })?;
        Ok(Self {
            _root: root,
            dir,
            seal,
            org,
        })
    }
    async fn open(&self) -> Res<Native<'_>> {
        let core = open_local_core(
            self.dir.clone(),
            self.org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            self.seal.clone(),
        )
        .await
        .map_err(|e| e.to_string())?;
        let path = Path::new(&self.dir);
        let ks = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?;
        let bundle = ks.unlock_with_master_password(PASSWORD.as_bytes())?;
        let (observer, _) = open_hardened_connection(
            &path.join("standalone.aifina"),
            &bundle.dek_zeroizing(),
            true,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        Ok(Native {
            core,
            org: &self.org,
            observer,
        })
    }
}
impl Native<'_> {
    async fn close(self) -> Res {
        drop(self.observer);
        shutdown_graceful(&self.core, 5000)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}
impl Host for Native<'_> {
    async fn write(&self, c: Call) -> Res<(String, bool)> {
        let tag = c.idempotency.clone();
        let r = dispatch_command(&self.core, journal_host::envelope(self.org, c)?)
            .await
            .map_err(|e| format!("{tag} {e:?}"))?;
        Ok((r.cmd_receipt_id, r.idempotency_replayed))
    }
    async fn read(&self, key: &str, v: Value) -> Res<(u16, Value)> {
        match query_metadata(&self.core, key.into(), canonicalize_jcs_string(&v)?).await {
            Err(e) => Ok((e.status, serde_json::to_value(e)?)),
            Ok(raw) => {
                let mut v: Value = serde_json::from_str(&raw)?;
                assert_eq!(raw, canonicalize_jcs_string(&v)?);
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("nextCursor");
                }
                Ok((200, v))
            }
        }
    }
    async fn rows(&self, sql: &'static str) -> Res<Vec<String>> {
        let sql = sql.replace(
            "idempotency_key||'|'||id FROM cmd_receipt",
            "idempotency_key||'|'||cmd_receipt_id FROM local_cmd_receipt",
        );
        Ok(self
            .observer
            .prepare(&sql)?
            .query_map([self.org.as_str()], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }
    async fn hash(&self) -> Res<String> {
        let mut hash = Sha256::new();
        for &(name, order) in close::TABLES {
            let (table, order) = match name {
                "cmd_receipt" => ("local_cmd_receipt", order),
                "sys_outbox" => ("sync_outbox", "id"),
                _ => (name, order),
            };
            let mut stmt = self.observer.prepare_cached(&format!(
                "SELECT * FROM {table} WHERE org_id=?1 ORDER BY {order}"
            ))?;
            let n = stmt.column_count();
            let mut rows = stmt.query([self.org.as_str()])?;
            hash.update(table);
            while let Some(row) = rows.next()? {
                for i in 0..n {
                    use aifina_store_sqlite::rusqlite::types::ValueRef;
                    let field = row.get_ref(i)?;
                    hash.update([field.data_type() as u8]);
                    match field {
                        ValueRef::Null => (),
                        ValueRef::Integer(v) => hash.update(v.to_be_bytes()),
                        ValueRef::Text(b) | ValueRef::Blob(b) => {
                            hash.update(b.len().to_be_bytes());
                            hash.update(b);
                        }
                        ValueRef::Real(_) => return Err("non-integral field".into()),
                    }
                }
            }
        }
        Ok(hex::encode(hash.finalize()))
    }
}

#[tokio::test]
async fn sealed_close_and_release_rollover_survive_native_restart() -> Res {
    let at = jiff::Timestamp::now().as_second();
    let packs = [bundle(at, 1)?, bundle(at, 2)?];
    let (a, b) = (Store::create(&packs).await?, Store::create(&packs).await?);
    let (oracle, twin) = (a.open().await?, b.open().await?);
    oracle.invalid(FINDINGS, period(), INVALID_INPUTS).await?;
    let receipts = Box::pin(close::exercise(&oracle, &twin, &packs[0])).await?;
    let snapshot = oracle.observer.unchecked_transaction()?;
    for pass in 0..2 {
        let row: String =
            snapshot.query_row(releases::ACTIVE_PAIR, [a.org.as_str()], |r| r.get(0))?;
        releases::assert_pinned(&row, &packs[0])?;
        if pass == 0 {
            releases::rollover(&oracle, &packs[0], &packs[1]).await?;
        }
    }
    snapshot.commit()?;
    twin.close().await?;
    // Valid successor bytes under a sibling org and under a different tenant
    // must not satisfy the local schedule, even on a shared database file.
    let bytes = close::releases::archive(&packs[1])?;
    with_encrypted_conn(Path::new(&b.dir), |db| {
        for (org, tenant) in [
            (
                a.org.to_string(),
                format!("{}_{}", aifina_core::TenantId::PREFIX, &b.org.as_str()[4..]),
            ),
            (
                b.org.to_string(),
                format!("{}_{}", aifina_core::TenantId::PREFIX, &a.org.as_str()[4..]),
            ),
        ] {
            let added=db.execute("INSERT INTO tax_pack_install
                (id,org_id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,
                 status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
                SELECT ?1,?2,?3,'sibling',i.jurisdiction_id,'2.0.0',p.manifest_hash,i.signature_ed25519,'ACTIVE',1,p.id,
                i.manifest_jcs,i.pack_data_jcs,?4,i.trust_state_jcs
                FROM tax_pack_install i JOIN regc_package p ON p.manifest_hash=?5
                WHERE i.org_id=?6 AND i.semver='1.0.0'",
                (aifina_core::TaxId::generate().to_string(),org,tenant,&bytes,&packs[1].digest,b.org.as_str())).map_err(|e|e.to_string())?;
            assert_eq!(added, 1);
        }
        Ok(())
    })?;
    let twin = b.open().await?;
    twin.write(inputs("foreign", &packs[1].digest, true, true)?)
        .await?;
    twin.invalid(FINDINGS, period(), INVALID_INPUTS).await?;
    twin.close().await?;
    with_encrypted_conn(Path::new(&b.dir), |db| {
        let fks:i64=db.query_row("SELECT count(*) FROM pragma_foreign_key_list('tax_pack_install') WHERE ([from]='package_id' AND [table]='regc_package') OR ([from]='jurisdiction_id' AND [table]='tax_jurisdiction')",[], |r|r.get(0)).map_err(|e|e.to_string())?;
        assert_eq!(fks, 2);
        let n = db
            .execute(close::releases::CORRUPT, [b.org.as_str(), &packs[1].digest])
            .map_err(|e| e.to_string())?;
        assert_eq!(n, 1);
        Ok(())
    })?;
    let broken = b.open().await?;
    close::releases::damaged(&broken).await?;
    broken.close().await?;
    oracle.close().await?;
    let opened = a.open().await?;
    close::restart(&opened, &packs, receipts).await?;
    opened.close().await?;
    Ok(())
}
