//! Internal offline local core engine backing `RustOpaque<AifinaLocalCore>` in `aifina-client-bridge`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use aifina_core::{OrgId, canonicalize_jcs_string, scan_json_strict};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_store_sqlite::os_secret_store::{
    InMemoryOsSecretStore, NativeOsSecretStore, OsSecretStorePort,
};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_store_sqlite::three_slot_keystore::{MasterKeyBundle, ThreeSlotKeystoreFile};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::api::{
    BinaryDocumentMeta, CommandEnvelopeDto, CommandReceiptDto, IntentEvent, ProblemDetailsDto,
    ShutdownReport,
};
use crate::frb_generated::StreamSink;

/// Offline standalone core engine holding the encrypted `sqlite3mc` host, CAS vault, and session state.
pub(crate) struct LocalCoreEngine {
    org_id: OrgId,
    dek: Zeroizing<[u8; 32]>,
    host: SqliteLifecycleHost,
    cas: LocalVaultCasAdapter,
    receipts: RwLock<BTreeMap<String, CommandReceiptDto>>,
}

impl LocalCoreEngine {
    pub(crate) async fn open(
        app_data_dir: &str,
        org_id_raw: &str,
        os_vault_mode: &str,
    ) -> Result<Self, ProblemDetailsDto> {
        let org_id = OrgId::parse(org_id_raw).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:core:invalid_org_id",
                "aifina.core.invalid_org_id",
                "Invalid Organization ID",
                e.to_string(),
                Some("Supply a valid prefixed ULID org_01J...".to_owned()),
            )
        })?;

        let base_dir = PathBuf::from(app_data_dir);
        let db_path = base_dir.join("standalone.aifina");
        let ks_path = base_dir.join("standalone.aifina.keystore");
        let cas_root = base_dir.join("cas_vault");

        let vault: Arc<dyn OsSecretStorePort> = if os_vault_mode == "in_memory_test" {
            Arc::new(InMemoryOsSecretStore::new())
        } else {
            Arc::new(NativeOsSecretStore::new())
        };

        let bundle: MasterKeyBundle = if ks_path.exists() {
            let ks = ThreeSlotKeystoreFile::read_from_file(&ks_path).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    401,
                    "urn:aifina:problem:auth:keystore-unlock-failed",
                    "aifina.auth.keystore_unlock_failed",
                    "Keystore Load Failed",
                    e.to_string(),
                    Some("Verify master password or 24-word BIP-39 Recovery Key.".to_owned()),
                )
            })?;
            ks.unlock_with_os_vault(vault.as_ref()).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    503,
                    "urn:aifina:problem:auth:os-vault-unavailable",
                    "aifina.auth.os_vault_unavailable",
                    "OS Vault Unavailable",
                    e.to_string(),
                    Some(
                        "Unlock via SLOT_2_MASTER_PASSWORD and rebind SLOT_1_OS_VAULT.".to_owned(),
                    ),
                )
            })?
        } else {
            let (ks, bundle, _mnemonic) = ThreeSlotKeystoreFile::initialize_new(
                org_id.as_str(),
                b"AifinaBootstrap!2026#",
                vault.as_ref(),
            )
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:auth:keystore-init-failed",
                    "aifina.auth.keystore_init_failed",
                    "Keystore Init Failed",
                    e.to_string(),
                    None,
                )
            })?;
            ks.write_atomic_jcs(&ks_path).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:storage-io",
                    "aifina.infra.storage_io",
                    "Keystore Write Failed",
                    e.to_string(),
                    None,
                )
            })?;
            bundle
        };

        let dek = bundle.dek_zeroizing();
        let dmk = bundle.dmk_zeroizing();
        let host = SqliteLifecycleHost::open(
            &db_path,
            &dek,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            2,
        )
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-open-failed",
                "aifina.infra.sqlite_open_failed",
                "Encrypted SQLite Open Failed",
                e.to_string(),
                Some(
                    "Ensure DB path is on local storage and sqlite3mc 2.7.1 is linked.".to_owned(),
                ),
            )
        })?;

        let tx = host.begin_immediate_write().await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-tx-failed",
                "aifina.infra.sqlite_tx_failed",
                "Bootstrap Transaction Failed",
                e.to_string(),
                None,
            )
        })?;
        tx.conn()
            .and_then(|conn| {
                conn.execute_batch(
                    "CREATE TABLE IF NOT EXISTS local_cmd_receipt (
                        idempotency_key TEXT PRIMARY KEY,
                        cmd_id TEXT NOT NULL,
                        command_type TEXT NOT NULL,
                        payload_jcs TEXT NOT NULL,
                        committed_at_utc_ms INTEGER NOT NULL
                    ) STRICT;",
                )
                .map_err(|e| {
                    aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                        e.to_string(),
                    )
                })
            })
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:sqlite-tx-failed",
                    "aifina.infra.sqlite_tx_failed",
                    "Bootstrap DDL Failed",
                    e.to_string(),
                    None,
                )
            })?;
        tx.commit().map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-tx-failed",
                "aifina.infra.sqlite_tx_failed",
                "Bootstrap Commit Failed",
                e.to_string(),
                None,
            )
        })?;

        let cas = LocalVaultCasAdapter::new(cas_root, dmk).map_err(|e| {
            ProblemDetailsDto::from_parts(
                e.status,
                &e.problem_type,
                &e.code,
                &e.title,
                e.detail,
                e.hint,
            )
        })?;

        Ok(Self {
            org_id,
            dek,
            host,
            cas,
            receipts: RwLock::new(BTreeMap::new()),
        })
    }

    pub(crate) async fn dispatch_command(
        &self,
        envelope: CommandEnvelopeDto,
    ) -> Result<CommandReceiptDto, ProblemDetailsDto> {
        // Strict Zero-Float lexical scan on incoming JCS payload.
        scan_json_strict(envelope.payload_jcs.as_bytes()).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:core:invalid_payload",
                "aifina.core.invalid_payload",
                "Invalid Command Payload",
                e.to_string(),
                Some("Submit canonical RFC 8785 JCS without floating-point literals.".to_owned()),
            )
        })?;

        if let Ok(cache) = self.receipts.read()
            && let Some(existing) = cache.get(&envelope.idempotency_key)
        {
            let mut replayed = existing.clone();
            replayed.idempotency_replayed = true;
            return Ok(replayed);
        }

        let now_ms = jiff::Timestamp::now().as_millisecond();
        let tx = self.host.begin_immediate_write().await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:runtime:shutting_down",
                "aifina.runtime.shutting_down",
                "Storage Unavailable",
                e.to_string(),
                Some("Retry with the same Idempotency-Key once core is active.".to_owned()),
            )
        })?;

        tx.conn()
            .and_then(|conn| {
                conn.execute(
                    "INSERT OR IGNORE INTO local_cmd_receipt
                     (idempotency_key, cmd_id, command_type, payload_jcs, committed_at_utc_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5);",
                    aifina_store_sqlite::rusqlite::params![
                        envelope.idempotency_key,
                        envelope.cmd_id,
                        envelope.command_type,
                        envelope.payload_jcs,
                        now_ms
                    ],
                )
                .map_err(|e| {
                    aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                        e.to_string(),
                    )
                })
            })
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:sqlite-write-failed",
                    "aifina.infra.sqlite_write_failed",
                    "Command Persistence Failed",
                    e.to_string(),
                    None,
                )
            })?;
        tx.commit().map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-write-failed",
                "aifina.infra.sqlite_write_failed",
                "Command Commit Failed",
                e.to_string(),
                None,
            )
        })?;

        let receipt = CommandReceiptDto {
            cmd_receipt_id: envelope.cmd_id,
            aggregate_id: format!("doc_{}", &self.org_id.as_str()[4..]),
            new_version: envelope.expected_version.unwrap_or(0).saturating_add(1),
            idempotency_replayed: false,
            committed_at_utc_ms: now_ms,
        };
        if let Ok(mut cache) = self.receipts.write() {
            cache.insert(envelope.idempotency_key, receipt.clone());
        }
        Ok(receipt)
    }

    pub(crate) async fn fetch_ui_schema_v2(
        &self,
        schema_id: &str,
    ) -> Result<String, ProblemDetailsDto> {
        if schema_id.trim().is_empty() {
            return Err(ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:studio:invalid_schema_id",
                "aifina.studio.invalid_schema_id",
                "Invalid UI Schema ID",
                "schema_id must be non-empty".to_owned(),
                None,
            ));
        }
        let doc = serde_json::json!({
            "schemaVersion": "aifina.ui/v2",
            "schemaId": schema_id,
            "revisionId": "cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
            "title": format!("AiFina Managed Form: {schema_id}"),
            "entityRef": "ledger.manual_memo",
            "brandOklch": ["0.62", "0.14", "245"],
            "root": {
                "id": "page_root",
                "component": "AfPage",
                "children": [
                    {
                        "id": "main_form",
                        "component": "AfForm",
                        "columns": 2,
                        "children": [
                            {
                                "id": "amount_field",
                                "component": "AfField",
                                "bind": "/amount",
                                "fieldKind": "money",
                                "label": "Сумма"
                            }
                        ]
                    }
                ]
            }
        });
        canonicalize_jcs_string(&doc).map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:core:jcs_failed",
                "aifina.core.jcs_failed",
                "JCS Canonicalization Failed",
                e.to_string(),
                None,
            )
        })
    }

    pub(crate) async fn put_attachment_bytes(
        &self,
        bytes: &[u8],
        content_type: &str,
        idempotency_key: &str,
    ) -> Result<String, ProblemDetailsDto> {
        let receipt = self
            .cas
            .put_immutable_blob(&self.org_id, bytes, content_type, idempotency_key)
            .await
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    e.status,
                    &e.problem_type,
                    &e.code,
                    &e.title,
                    e.detail,
                    e.hint,
                )
            })?;
        Ok(receipt.blob_ref.0)
    }

    pub(crate) async fn load_attachment_bytes(
        &self,
        vault_uri: &str,
        _max_width_px: Option<u32>,
    ) -> Result<Vec<u8>, ProblemDetailsDto> {
        let blob_ref = CustodyBlobRef(vault_uri.to_owned());
        self.cas
            .get_blob_stream(&self.org_id, &blob_ref, None, None)
            .await
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    e.status,
                    &e.problem_type,
                    &e.code,
                    &e.title,
                    e.detail,
                    e.hint,
                )
            })
    }

    pub(crate) async fn render_pdf_a(
        &self,
        template_id: &str,
        document_id: &str,
        standard: &str,
    ) -> Result<(BinaryDocumentMeta, Vec<u8>), ProblemDetailsDto> {
        // Produces deterministic PDF/A header bytes (full Typst templates wire in Phase 3).
        let payload = format!(
            "%PDF-1.7\n%AiFina template={template_id} doc={document_id} std={standard}\n%%EOF\n"
        )
        .into_bytes();
        let sha256_hex = hex::encode(Sha256::digest(&payload));
        let meta = BinaryDocumentMeta {
            mime_type: "application/pdf".to_owned(),
            pdf_standard: if standard == "a-3u" {
                "PDF/A-3u".to_owned()
            } else {
                "PDF/A-2u+UA-1".to_owned()
            },
            sha256_hex,
            page_count: 1,
        };
        Ok((meta, payload))
    }

    pub(crate) async fn register_intent_sink(
        &self,
        sink: StreamSink<IntentEvent>,
        cancel: CancellationToken,
    ) -> Result<(), ProblemDetailsDto> {
        let _ = (sink, cancel);
        Ok(())
    }

    pub(crate) async fn suspend_storage(&self) -> Result<ShutdownReport, ProblemDetailsDto> {
        let report = self.host.suspend_or_shutdown(false).await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:wal-checkpoint-failed",
                "aifina.infra.wal_checkpoint_failed",
                "WAL Suspend Failed",
                e.to_string(),
                None,
            )
        })?;
        Ok(ShutdownReport {
            wal_busy: i32::try_from(report.busy).unwrap_or(i32::MAX),
            wal_log_frames: i32::try_from(report.log).unwrap_or(i32::MAX),
            wal_checkpointed_frames: i32::try_from(report.checkpointed).unwrap_or(i32::MAX),
            open_sqlite_connections: u32::try_from(report.open_connections).unwrap_or(u32::MAX),
            drained_cleanly: report.busy == 0
                && report.log == report.checkpointed
                && report.open_connections == 0,
        })
    }

    pub(crate) async fn resume_storage(&self) -> Result<(), ProblemDetailsDto> {
        self.host.resume_storage(&self.dek, 2).await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:runtime:shutting_down",
                "aifina.runtime.shutting_down",
                "Storage Resume Failed",
                e.to_string(),
                None,
            )
        })
    }

    pub(crate) async fn shutdown_wal_and_close(
        &self,
        _timeout: Duration,
    ) -> Result<ShutdownReport, ProblemDetailsDto> {
        let report = self.host.suspend_or_shutdown(true).await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:wal-checkpoint-failed",
                "aifina.infra.wal_checkpoint_failed",
                "Graceful Shutdown Failed",
                e.to_string(),
                None,
            )
        })?;
        Ok(ShutdownReport {
            wal_busy: i32::try_from(report.busy).unwrap_or(i32::MAX),
            wal_log_frames: i32::try_from(report.log).unwrap_or(i32::MAX),
            wal_checkpointed_frames: i32::try_from(report.checkpointed).unwrap_or(i32::MAX),
            open_sqlite_connections: u32::try_from(report.open_connections).unwrap_or(u32::MAX),
            drained_cleanly: report.busy == 0
                && report.log == report.checkpointed
                && report.open_connections == 0,
        })
    }
}
