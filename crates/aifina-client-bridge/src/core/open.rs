use super::{
    LocalCoreEngine, SqliteLocalCommandBus,
    authority_files::{load_authority_signing_key, read_db_authority_state_readonly},
    licensing::load_sqlite_entitlement_store,
    problem_from_core, resolve_os_vault, validate_master_password,
};
use crate::api::{KeystoreUnlockCredential, KeystoreUnlockKind, ProblemDetailsDto};
use aifina_core::OrgId;
use aifina_store_sqlite::local_authority_anchor::{InstanceWriteMode, LocalAuthorityAnchor};
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use zeroize::Zeroizing;

impl LocalCoreEngine {
    /// Opens an EXISTING standalone encrypted database using an explicit [`KeystoreUnlockCredential`],
    /// verifies external Ed25519 `seal.jcs` via read-only DB inspection STRICTLY BEFORE opening any
    /// writable connection, and enters `CLONED_INSTANCE_READ_ONLY` on stale/cloned state.
    pub(crate) async fn open(
        app_data_dir: &str,
        org_id_raw: &str,
        os_vault_mode: &str,
        credential: KeystoreUnlockCredential,
        authority_seal_dir: &str,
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
        let seal_dir = PathBuf::from(authority_seal_dir);
        let db_path = base_dir.join("standalone.aifina");
        let ks_path = base_dir.join("standalone.aifina.keystore");
        let cas_root = base_dir.join("cas_vault");
        let seal_path = seal_dir.join("seal.jcs");
        let authority_key_path = seal_dir.join("authority.key");

        if !ks_path.exists() || !db_path.exists() {
            return Err(ProblemDetailsDto::from_parts(
                404,
                "urn:aifina:problem:auth:keystore_not_initialized",
                "aifina.auth.keystore_not_initialized",
                "Standalone Database Not Initialized",
                "keystore or database file does not exist in app_data_dir".to_owned(),
                Some(
                    "Call initialize_local_core() with a user master password to bootstrap a new keystore."
                        .to_owned(),
                ),
            ));
        }

        let vault = resolve_os_vault(os_vault_mode, &base_dir)?;
        let ks_path_clone = ks_path.clone();

        // Unlock keystore on blocking pool (Argon2id + OS vault safe inside Tokio runtime).
        let (bundle, bootstrap_org) = tokio::task::spawn_blocking(move || {
            let mut ks = ThreeSlotKeystoreFile::read_from_file(&ks_path_clone).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    401,
                    "urn:aifina:problem:auth:keystore-unlock-failed",
                    "aifina.auth.keystore_unlock_failed",
                    "Keystore Load Failed",
                    e.to_string(),
                    Some("Verify master password or 24-word BIP-39 Recovery Key.".to_owned()),
                )
            })?;

            let unlocked = match credential.kind {
                KeystoreUnlockKind::OsVault => {
                    ks.unlock_with_os_vault(vault.as_ref()).map_err(|e| {
                        ProblemDetailsDto::from_parts(
                            503,
                            "urn:aifina:problem:auth:os-vault-unavailable",
                            "aifina.auth.os_vault_unavailable",
                            "OS Vault Unavailable",
                            e.to_string(),
                            Some(format!(
                                "{} Можно войти с мастер-паролем.",
                                super::preflight::vault_hint()
                            )),
                        )
                    })
                }
                KeystoreUnlockKind::MasterPassword => {
                    let pw = Zeroizing::new(credential.password.unwrap_or_default());
                    let bundle = ks.unlock_with_master_password(pw.as_bytes()).map_err(|e| {
                        ProblemDetailsDto::from_parts(
                            401,
                            "urn:aifina:problem:auth:keystore-unlock-failed",
                            "aifina.auth.keystore_unlock_failed",
                            "Master Password Unlock Failed",
                            e.to_string(),
                            Some(
                                "Check master password or recover via 24-word BIP-39 mnemonic."
                                    .to_owned(),
                            ),
                        )
                    })?;
                    if credential.rebind_os_vault {
                        ks.rebind_os_vault(&bundle, vault.as_ref()).map_err(|e| {
                            ProblemDetailsDto::from_parts(
                                503,
                                "urn:aifina:problem:auth:os-vault-unavailable",
                                "aifina.auth.os_vault_unavailable",
                                "OS Vault Rebind Failed",
                                e.to_string(),
                                Some(super::preflight::vault_hint()),
                            )
                        })?;
                        ks.write_atomic_jcs(&ks_path_clone).map_err(|e| {
                            ProblemDetailsDto::from_parts(
                                500,
                                "urn:aifina:problem:infra:storage-io",
                                "aifina.infra.storage_io",
                                "Keystore Persist Failed",
                                e.to_string(),
                                None,
                            )
                        })?;
                    }
                    Ok(bundle)
                }
                KeystoreUnlockKind::RecoveryMnemonic => {
                    let mn = Zeroizing::new(credential.mnemonic_24_words.unwrap_or_default());
                    let bundle = ks.unlock_with_recovery_mnemonic(&mn).map_err(|e| {
                        ProblemDetailsDto::from_parts(
                            401,
                            "urn:aifina:problem:auth:invalid-recovery-mnemonic",
                            "aifina.auth.invalid_recovery_mnemonic",
                            "Recovery Mnemonic Unlock Failed",
                            e.to_string(),
                            Some("Verify all 24 English BIP-39 recovery words.".to_owned()),
                        )
                    })?;
                    let mut dirty = false;
                    if let Some(new_pw) = credential.new_master_password {
                        let new_pw_z = Zeroizing::new(new_pw);
                        validate_master_password(new_pw_z.as_bytes())?;
                        ks.set_master_password(&bundle, new_pw_z.as_bytes())
                            .map_err(|e| {
                                ProblemDetailsDto::from_parts(
                                    500,
                                    "urn:aifina:problem:auth:keystore-init-failed",
                                    "aifina.auth.keystore_init_failed",
                                    "Password Rotation Failed",
                                    e.to_string(),
                                    Some(
                                        "Повторите восстановление без смены мастер-пароля."
                                            .to_owned(),
                                    ),
                                )
                            })?;
                        dirty = true;
                    }
                    if credential.rebind_os_vault {
                        ks.rebind_os_vault(&bundle, vault.as_ref()).map_err(|e| {
                            ProblemDetailsDto::from_parts(
                                503,
                                "urn:aifina:problem:auth:os-vault-unavailable",
                                "aifina.auth.os_vault_unavailable",
                                "OS Vault Rebind Failed",
                                e.to_string(),
                                Some(super::preflight::vault_hint()),
                            )
                        })?;
                        dirty = true;
                    }
                    if dirty {
                        ks.write_atomic_jcs(&ks_path_clone).map_err(|e| {
                            ProblemDetailsDto::from_parts(
                                500,
                                "urn:aifina:problem:infra:storage-io",
                                "aifina.infra.storage_io",
                                "Keystore Persist Failed",
                                e.to_string(),
                                None,
                            )
                        })?;
                    }
                    Ok(bundle)
                }
            };
            // Slot authentication covers canonical_db_id. Never derive the first-run
            // binding from the untrusted organization requested by the caller.
            unlocked.map(|bundle| (bundle, OrgId::parse(&ks.canonical_db_id).ok()))
        })
        .await
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:runtime:task_join_failed",
                "aifina.runtime.task_join_failed",
                "Keystore Unlock Task Failed",
                e.to_string(),
                None,
            )
        })??;

        let dek = bundle.dek_zeroizing();
        let dmk = bundle.dmk_zeroizing();

        // STEP 1: Strictly READ-ONLY authority inspection BEFORE opening any write connection!
        let db_path_ro = db_path.clone();
        let dek_ro = Zeroizing::new(*dek);
        let (local_authority_state, verifying_key) = tokio::task::spawn_blocking(move || {
            read_db_authority_state_readonly(&db_path_ro, &dek_ro)
        })
        .await
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:runtime:task_join_failed",
                "aifina.runtime.task_join_failed",
                "Authority Inspection Task Failed",
                e.to_string(),
                None,
            )
        })??;

        // STEP 2: Load & verify external Ed25519-signed `seal.jcs` strictly outside `base_dir`.
        let anchor = LocalAuthorityAnchor::load_and_verify(
            seal_path,
            &base_dir,
            verifying_key,
            &local_authority_state,
        )
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                423,
                "urn:aifina:problem:storage:authority_seal_invalid",
                "aifina.storage.authority_seal_invalid",
                "Authority Seal Verification Failed",
                e.to_string(),
                Some(
                    "Verify external seal.jcs integrity and location outside app_data_dir."
                        .to_owned(),
                ),
            )
        })?;

        // STEP 3: Open SQLite host strictly according to verified authority write mode!
        // In `ClonedInstanceReadOnly`: open ZERO writer connections (read-only host only).
        let (host, signing_key_opt) = match anchor.mode() {
            InstanceWriteMode::ActiveWriter => {
                let sk = load_authority_signing_key(&authority_key_path, &verifying_key)?;
                super::preflight::check_writer(&base_dir, &seal_dir)?;
                let h = SqliteLifecycleHost::open(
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
                        None,
                    )
                })?;
                let h = match bootstrap_org {
                    Some(org) => h.with_bootstrap_org(org),
                    None => h,
                };
                (Arc::new(h), Some(sk))
            }
            InstanceWriteMode::ClonedInstanceReadOnly
            | InstanceWriteMode::FencedReconciliationMode => {
                let h = SqliteLifecycleHost::open_read_only(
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
                        "Read-Only SQLite Open Failed",
                        e.to_string(),
                        None,
                    )
                })?;
                (Arc::new(h), None)
            }
        };

        let cas = Arc::new(LocalVaultCasAdapter::new(cas_root, dmk).map_err(problem_from_core)?);
        if anchor.mode() == InstanceWriteMode::ActiveWriter {
            let tx_lic = host.begin_immediate_write().await.map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:sqlite-tx-failed",
                    "aifina.infra.sqlite_tx_failed",
                    "Licensing Migration Failed",
                    e.to_string(),
                    None,
                )
            })?;
            tx_lic
                .conn()
                .and_then(super::apply_local_schema)
                .map_err(|e| {
                    ProblemDetailsDto::from_parts(
                        500,
                        "urn:aifina:problem:infra:sqlite-tx-failed",
                        "aifina.infra.sqlite_tx_failed",
                        "Licensing Migration Failed",
                        e.to_string(),
                        None,
                    )
                })?;
            let conn = tx_lic.conn().map_err(|e| {
                problem_from_core(aifina_core::ProblemDetails::from_code(
                    "aifina.infra.sqlite_tx_failed",
                    e.to_string(),
                ))
            })?;
            let restore =
                aifina_store_sqlite::adapters::archive::restore_files(conn, &cas, &base_dir)
                    .map_err(problem_from_core)?;
            tx_lic.commit().map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:sqlite-tx-failed",
                    "aifina.infra.sqlite_tx_failed",
                    "Licensing Migration Commit Failed",
                    e.to_string(),
                    None,
                )
            })?;
            restore.acknowledge().map_err(problem_from_core)?;
        }

        let entitlement_store = load_sqlite_entitlement_store(&base_dir)?;
        let authority = Arc::new(RwLock::new(anchor));
        crate::adapters::start_rollups(&host, &org_id, &authority);
        let command_bus = Arc::new(SqliteLocalCommandBus::new(
            super::intake::open_keyring(&seal_dir, &base_dir)?,
            cas.clone(),
            Arc::clone(&host),
            Arc::clone(&authority),
            signing_key_opt,
            entitlement_store,
        ));

        let basis_authority = Arc::new(RwLock::new(
            super::persona::LocalBasisAuthority::standalone(
                &org_id,
                jiff::Timestamp::now().as_second(),
            )?,
        ));
        let engine = Self {
            bank_worker: Default::default(),
            mcp_host: Default::default(),
            org_id,
            dek,
            host,
            authority,
            session_keys: command_bus.migration_keyring.clone(),
            command_bus,
            cas,
            palette_db_guard: Default::default(),
            basis_authority,
        };
        if !engine.host.is_read_only()
            && let Ok(proxy) = crate::BANK_CONNECTOR.try_with(Arc::clone)
        {
            engine.activate_bank(
                engine.local_tenant_context(aifina_core::CommandReceiptId::generate())?,
                proxy,
            );
        }
        Ok(engine)
    }
}
