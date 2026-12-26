use super::{
    InitializedLocalEngine, LocalCoreEngine, SqliteLocalCommandBus,
    authority_files::write_authority_key_new_exclusive, licensing::load_sqlite_entitlement_store,
    problem_from_core, resolve_os_vault, validate_master_password,
};
use crate::api::ProblemDetailsDto;
use aifina_core::{OrgId, PrefixedUlid};
use aifina_store_sqlite::local_authority_anchor::{
    AuthorityAnchorError, AuthoritySealPayload, LocalAuthorityAnchor,
};
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile;
use ed25519_dalek::SigningKey;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use zeroize::Zeroizing;

struct BootstrapRollbackGuard {
    paths: Vec<PathBuf>,
    armed: bool,
}

impl BootstrapRollbackGuard {
    const fn new() -> Self {
        Self {
            paths: Vec::new(),
            armed: true,
        }
    }

    fn track(&mut self, path: PathBuf) {
        self.paths.push(path);
    }

    const fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for BootstrapRollbackGuard {
    fn drop(&mut self) {
        if self.armed {
            for p in self.paths.iter().rev() {
                let _ = fs::remove_file(p);
            }
        }
    }
}

impl LocalCoreEngine {
    /// Initializes a brand-new standalone encrypted database, 3-slot keystore, and external
    /// Ed25519 `LocalAuthorityAnchor` (`seal.jcs`), requiring a user-supplied master password and
    /// returning the 24-word BIP-39 recovery mnemonic to the caller.
    pub(crate) async fn initialize(
        app_data_dir: &str,
        org_id_raw: &str,
        os_vault_mode: &str,
        master_password: Zeroizing<String>,
        authority_seal_dir: &str,
    ) -> Result<InitializedLocalEngine, ProblemDetailsDto> {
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
        validate_master_password(master_password.as_bytes())?;

        let base_dir = PathBuf::from(app_data_dir);
        let seal_dir = PathBuf::from(authority_seal_dir);
        fs::create_dir_all(&base_dir).map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Data Directory Create Failed",
                e.to_string(),
                Some(super::preflight::DATA_HINT.to_owned()),
            )
        })?;

        let db_path = base_dir.join("standalone.aifina");
        let ks_path = base_dir.join("standalone.aifina.keystore");
        let cas_root = base_dir.join("cas_vault");
        let seal_path = seal_dir.join("seal.jcs");
        let authority_key_path = seal_dir.join("authority.key");

        // Fail-closed bootstrap guard: refuse if DB, keystore, OR an existing authority anchor
        // (`seal.jcs` / `authority.key`) already exists in `seal_dir`, and validate that `seal_dir`
        // resides strictly outside `base_dir` BEFORE creating or mutating any files.
        if ks_path.symlink_metadata().is_ok() || db_path.symlink_metadata().is_ok() {
            return Err(ProblemDetailsDto::from_parts(
                409,
                "urn:aifina:problem:auth:keystore_already_exists",
                "aifina.auth.keystore_already_exists",
                "Standalone Database Already Initialized",
                "keystore or database file already exists in app_data_dir".to_owned(),
                Some("Use open_local_core() to unlock the existing database.".to_owned()),
            ));
        }
        if seal_path.symlink_metadata().is_ok() || authority_key_path.symlink_metadata().is_ok() {
            return Err(ProblemDetailsDto::from_parts(
                409,
                "urn:aifina:problem:storage:authority_anchor_already_exists",
                "aifina.storage.authority_anchor_already_exists",
                "Authority Anchor Already Exists",
                "seal.jcs or authority.key already exists in authority_seal_dir; refusing to overwrite an existing database's authority anchor".to_owned(),
                Some("Supply a dedicated empty authority_seal_dir for each standalone database.".to_owned()),
            ));
        }
        LocalAuthorityAnchor::validate_seal_outside_db_dir(&seal_path, &base_dir).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:storage:authority_seal_invalid",
                "aifina.storage.authority_seal_invalid",
                "Invalid Authority Seal Directory",
                e.to_string(),
                Some("Place authority_seal_dir strictly outside app_data_dir.".to_owned()),
            )
        })?;

        super::preflight::check_writer(&base_dir, &seal_dir)?;

        // Generate fresh Ed25519 authority keypair & lineage before persisting anything.
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(seed.as_mut()).map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:crypto:rng-failed",
                "aifina.crypto.rng_failed",
                "OS CSPRNG Failed",
                e.to_string(),
                None,
            )
        })?;
        let signing_key = SigningKey::from_bytes(&seed);
        let verifying_key_hex = hex::encode(signing_key.verifying_key().to_bytes());

        let lineage_id = PrefixedUlid::generate("lin")
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:ulid_failed",
                    "aifina.core.ulid_failed",
                    "Lineage ULID Generation Failed",
                    e.to_string(),
                    None,
                )
            })?
            .as_str()
            .to_owned();

        let initial_seal_payload = AuthoritySealPayload {
            origin_lineage_id: lineage_id.clone(),
            active_lineage_id: lineage_id.clone(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: BTreeMap::new(),
        };

        // Run Argon2id + OS vault wrapping in memory FIRST so a keystore/vault failure never
        // writes partial anchor artifacts into `seal_dir`.
        let vault = resolve_os_vault(os_vault_mode, &base_dir)?;
        let canonical_db_id = org_id.as_str().to_owned();
        let canonical_db_id_clone = canonical_db_id.clone();
        let (ks, bundle, mnemonic) = tokio::task::spawn_blocking(move || {
            ThreeSlotKeystoreFile::initialize_new(
                &canonical_db_id_clone,
                master_password.as_bytes(),
                vault.as_ref(),
            )
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:auth:keystore-init-failed",
                    "aifina.auth.keystore_init_failed",
                    "Keystore Init Failed",
                    e.to_string(),
                    Some(super::preflight::vault_hint()),
                )
            })
        })
        .await
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:runtime:task_join_failed",
                "aifina.runtime.task_join_failed",
                "Keystore Init Task Failed",
                e.to_string(),
                None,
            )
        })??;

        let mut rollback = BootstrapRollbackGuard::new();

        // Each external anchor acquires its final name only after the complete file is synced.
        let anchor = LocalAuthorityAnchor::initialize_new(
            seal_path.clone(),
            &base_dir,
            initial_seal_payload,
            &signing_key,
        )
        .map_err(|e| match e {
            AuthorityAnchorError::SealAlreadyExists => ProblemDetailsDto::from_parts(
                409,
                "urn:aifina:problem:storage:authority_anchor_already_exists",
                "aifina.storage.authority_anchor_already_exists",
                "Authority Anchor Already Exists",
                e.to_string(),
                Some(
                    "Supply a dedicated empty authority_seal_dir for each standalone database."
                        .to_owned(),
                ),
            ),
            other => ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:storage:authority_seal_invalid",
                "aifina.storage.authority_seal_invalid",
                "Invalid Authority Seal Directory",
                other.to_string(),
                Some("Place authority_seal_dir strictly outside app_data_dir.".to_owned()),
            ),
        })?;
        rollback.track(seal_path.clone());

        write_authority_key_new_exclusive(&authority_key_path, &signing_key)?;
        rollback.track(authority_key_path);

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
        rollback.track(ks_path);

        let dek = bundle.dek_zeroizing();
        let dmk = bundle.dmk_zeroizing();
        let host = Arc::new(
            SqliteLifecycleHost::open(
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
                        "Ensure DB path is on local storage and sqlite3mc 2.7.1 is linked."
                            .to_owned(),
                    ),
                )
            })?
            .with_bootstrap_org(org_id.clone()),
        );
        rollback.track(db_path.clone());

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
                    "CREATE TABLE _aifina_authority_state (
                        id INTEGER PRIMARY KEY CHECK (id = 1),
                        origin_lineage_id TEXT NOT NULL,
                        active_lineage_id TEXT NOT NULL,
                        writer_epoch INTEGER NOT NULL,
                        effect_seq INTEGER NOT NULL,
                        verifying_key_hex TEXT NOT NULL
                    ) STRICT;
                    CREATE TABLE sys_doc_sequence (
                        series_key TEXT PRIMARY KEY,
                        last_number INTEGER NOT NULL
                    ) STRICT;
                    CREATE TABLE local_cmd_receipt (
                        org_id TEXT NOT NULL,
                        idempotency_key TEXT NOT NULL,
                        cmd_receipt_id TEXT NOT NULL,
                        aggregate_id TEXT NOT NULL,
                        expected_version INTEGER,
                        new_version INTEGER NOT NULL,
                        command_type TEXT NOT NULL,
                        payload_jcs TEXT NOT NULL,
                        committed_at_utc_ms INTEGER NOT NULL,
                        PRIMARY KEY (org_id, idempotency_key)
                    ) STRICT;",
                )
                .map_err(|e| {
                    aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                        e.to_string(),
                    )
                })?;
                conn.execute(
                    "INSERT INTO _aifina_authority_state
                     (id, origin_lineage_id, active_lineage_id, writer_epoch, effect_seq, verifying_key_hex)
                     VALUES (1, ?1, ?2, 1, 0, ?3);",
                    aifina_store_sqlite::rusqlite::params![
                        &lineage_id,
                        &lineage_id,
                        &verifying_key_hex
                    ],
                )
                .map_err(|e| {
                    aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                        e.to_string(),
                    )
                })?;
                super::apply_local_schema(conn)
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

        let entitlement_store = load_sqlite_entitlement_store(&base_dir)?;
        let cas = Arc::new(LocalVaultCasAdapter::new(cas_root, dmk).map_err(problem_from_core)?);
        let authority = Arc::new(RwLock::new(anchor));
        crate::adapters::start_rollups(&host, &org_id, &authority);
        let command_bus = Arc::new(SqliteLocalCommandBus::new(
            super::intake::open_keyring(&seal_dir, &base_dir)?,
            cas.clone(),
            Arc::clone(&host),
            Arc::clone(&authority),
            Some(signing_key),
            entitlement_store,
        ));

        let basis_authority = Arc::new(RwLock::new(
            super::persona::LocalBasisAuthority::standalone(
                &org_id,
                jiff::Timestamp::now().as_second(),
            )?,
        ));
        rollback.disarm();
        Ok(InitializedLocalEngine {
            engine: Self {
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
            },
            recovery_mnemonic_24_words: mnemonic,
            canonical_db_id,
            seal_path,
        })
    }
}
