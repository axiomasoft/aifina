//! Rebuild a production package in the restored store with an isolated structural schema.
use super::*;
use aifina_org::pii_vault::SignedWormActHistory;
use aifina_store_sqlite::{adapters::archive::restore_files, encrypted_vacuum_backup::*};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    fs::File,
    io::{Cursor, Read},
    process::Command,
};
use zip::{ZipArchive, ZipWriter};

pub(super) fn configured_child() -> Res<bool> {
    if std::env::var_os("AIFINA_ARCHIVE_RECOVERY_CHILD").is_some() {
        return Ok(false);
    }
    let schemas = tempfile::tempdir()?;
    std::fs::write(
        schemas.path().join("ON_DOCNPNO_5_03.xsd"),
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
 <xs:element name="Файл"><xs:complexType><xs:sequence><xs:element name="Документ"><xs:complexType>
 <xs:sequence><xs:element name="СвОтпрДок" type="xs:anyType"/><xs:element name="СвПолДок" type="xs:anyType"/>
 <xs:element name="СвНП" type="xs:anyType"/><xs:element name="Подписант" type="xs:anyType"/><xs:element name="ДокПредстНО" type="xs:anyType"/></xs:sequence>
 <xs:attribute name="КНД" use="required" fixed="1184002"/><xs:attribute name="ДатаДок" use="required"/>
 </xs:complexType></xs:element></xs:sequence><xs:attribute name="ИдФайл" use="required"/>
 <xs:attribute name="ВерсПрог"/><xs:attribute name="ВерсФорм" use="required" fixed="5.03"/>
 </xs:complexType></xs:element></xs:schema>"#,
    )?;
    let status = Command::new(std::env::current_exe()?)
        .args(["--exact", "sealed_retention_and_recovery", "--nocapture"])
        .env("AIFINA_PRIMARY_XSD_DIR", schemas.path())
        .env("AIFINA_ARCHIVE_RECOVERY_CHILD", "1")
        .status()?;
    assert!(status.success());
    Ok(true)
}
const DEMAND: &str = "tax_01J00000000000000000000012";
pub(super) fn demand(db: &Connection, org: &OrgId) -> Res {
    let flow = "tax_01J00000000000000000000011";
    db.execute("INSERT INTO ru_tks_docflow(org_id,id,operator_name,operator_docflow_id,state,updated_at_ms) VALUES(?1,?2,'KONTUR_EXTERN','received','ACCEPTED',0)",[org.as_str(),flow])?;
    db.execute("INSERT INTO ru_tks_demand(org_id,id,docflow_id,demand_number,form_knd,article,delivered_on,received_on,receipt_due_on,answer_due_on,fns_authority_code) VALUES(?1,?2,?3,'1165013_1','1165050','93','2026-03-01','2026-03-02','2026-03-09','2026-03-16','7701')",[org.as_str(),DEMAND,flow])?;
    Ok(())
}

pub(super) async fn package(h: &SqliteLifecycleHost, c: &TenantCtx) -> Res<Vec<u8>> {
    let tx = h.begin_immediate_write().await?;
    let body = json!({"demandId":DEMAND,"fileId":"ON_DOCNPNO_7701_7701_01","sender":{"name":"Company","inn":"7701234567","kpp":"770101001"},
 "authorityName":"Office","signerSurname":"Test","signerName":"Signer","items":[{"docId":DOC,"itemCode":"1.01","documentKnd":"1115131"}]});
    let raw = tax::command(
        tx.conn()?,
        c,
        "ru.tks.build_archive_package",
        &body,
        "rebuild",
        1_800_000_000_000,
    )?;
    let result: Value = serde_json::from_str(&raw)?;
    assert_eq!(result["formKnd"], "1184076");
    let bytes = STANDARD.decode(result["packageB64"].as_str().ok_or("missing package")?)?;
    let mut zip = ZipArchive::new(Cursor::new(&bytes))?;
    assert_eq!(zip.len(), 3);
    let mut xml = Vec::new();
    zip.by_name("record.xml")?.read_to_end(&mut xml)?;
    assert_eq!(xml, b"<original/>\r\n");
    let sig = zip
        .file_names()
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|n| n.starts_with("record_SGN_") && n.ends_with(".sgn"))
        .ok_or("signature")?
        .into_owned();
    let mut payload = Vec::new();
    zip.by_name(&sig)?.read_to_end(&mut payload)?;
    assert_eq!(payload, b"detached\0\xff");
    drop(zip);
    Ok(bytes)
}

pub(super) struct Backups<'a> {
    pub(super) base: &'a Path,
    pub(super) key: &'a Key,
    pub(super) ks: &'a Path,
}
impl Backups<'_> {
    pub(super) fn save(&self, db: &Connection, name: &str) -> Res {
        create_backup_archive(
            db,
            self.key,
            &self.base.join(format!("{name}.aifina-backup")),
            &self.base.join("stage"),
            &BackupBundleInputs {
                keystore_path: self.ks,
                cas_sha256_dir: None,
                regcontent_dir: None,
                tuf_state_jcs: b"{}",
                external_receipts_ledger_jcs: b"{}",
            },
        )?;
        // The backup only authorizes copies into SQLite's private snapshot.
        let e = db
            .execute(
                "INSERT INTO main.fin_storno_ceiling SELECT * FROM main.fin_storno_ceiling WHERE 0",
                [],
            )
            .err()
            .ok_or("direct ceiling write admitted")?;
        assert_eq!(
            e.sqlite_error()
                .ok_or("SQLite authorization")?
                .extended_code,
            23
        );
        Ok(())
    }
    pub(super) async fn recover(
        &self,
        c: &TenantCtx,
        vault: &archive_subject::Vault,
        history: &SignedWormActHistory,
        expected: &[u8],
    ) -> Res {
        let vk = ed25519_dalek::SigningKey::from_bytes(&[17; 32]).verifying_key();
        let replay = BackupWormReplayContext {
            keyring: vault.keys.as_ref(),
            worm_history: history,
            required_cutoff_utc_ms: aifina_core::BusinessDate::parse("2049-01-03")?
                .to_utc_midnight_ms()?,
            verifying_key: &vk,
        };
        let restore = |name: &str, dest: &Path| {
            restore_and_verify_backup_with_worm_replay(
                &self.base.join(format!("{name}.aifina-backup")),
                dest,
                self.key,
                Some(&replay),
            )
        };
        let org = &c.org_id;
        let surviving = LocalVaultCasAdapter::new(self.base.join("surviving"), self.key.clone())?;
        for (name, count) in [("after", 0), ("before", 3)] {
            let dest = self.base.join(name);
            let info = restore(name, &dest)?;
            assert_eq!(info.restored_cas_blob_count, 4);
            assert_eq!(
                info.worm_replay_report.ok_or("replay")?.reapplied_count,
                count
            );
            let writer = host(&info.restored_db_path, self.key)?;
            if name == "before" {
                let interrupted = writer.begin_immediate_write().await?;
                drop(restore_files(interrupted.conn()?, &surviving, &dest)?);
                drop(interrupted);
            }
            let tx = writer.begin_immediate_write().await?;
            if name == "before" {
                let old: i64 = tx.conn()?.query_row(
                    "SELECT retain_until_epoch_secs FROM custody_blob WHERE org_id=?1 AND sha256_hex=?2",
                    [org.as_str(), XML], |r| r.get(0),
                )?;
                assert_eq!(old, 1_988_150_399);
            }
            let marker = restore_files(tx.conn()?, &surviving, &dest)?;
            tx.commit()?;
            marker.acknowledge()?;
            drop(writer);
            let (db, _guard) = open_hardened_connection(
                &info.restored_db_path,
                self.key,
                false,
                SyncProfile::Normal,
                DeviceProfile::Desktop,
            )?;
            schema(&db)?;
            let held:i64=db.query_row("SELECT count(*) FROM custody_blob WHERE org_id=?1
                AND sha256_hex IN (?2,?3) AND hold_mode='WORM_RETENTION' AND retain_until_epoch_secs=4165516799",
                [org.as_str(),XML,SIG], |r|r.get(0))?;
            assert_eq!(held, 2);
            custody(&surviving, org, true, "axioma.archive.legal_hold_locked").await?;
            open_custody(&surviving, org).await?;
            archive_subject::terminal(&SqlitePiiVaultStore::new(db)?, org).await?;
            drop(_guard);
            assert_eq!(
                package(&host(&info.restored_db_path, self.key)?, c).await?,
                expected
            );
        }
        let mut source = ZipArchive::new(File::open(self.base.join("after.aifina-backup"))?)?;
        let mut copy = ZipWriter::new(File::create(self.base.join("missing.aifina-backup"))?);
        let missing = format!("cas/sha256/{org}/{SIG}.enc");
        for i in 0..source.len() {
            let entry = source.by_index(i)?;
            if entry.name()? != missing {
                copy.raw_copy_file(entry)?;
            }
        }
        copy.finish()?;
        let dest = self.base.join("disposable");
        let e = restore("missing", &dest)
            .err()
            .ok_or("incomplete restore")?;
        assert_eq!(
            e.to_string(),
            format!("BACKUP_CAS_BLOB_MISSING_OR_CORRUPT: missing CAS blob '{missing}'")
        );
        assert!(!dest.exists());
        Ok(())
    }
}
