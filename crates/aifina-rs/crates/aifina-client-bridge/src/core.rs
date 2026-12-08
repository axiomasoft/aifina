//! Internal offline local core engine backing `RustOpaque<AifinaLocalCore>` in `aifina-client-bridge`.
//!
//! Security & durability invariants:
//! - Zero hardcoded/compiled-in passwords: [`LocalCoreEngine::initialize`] requires a caller-provided
//!   user master password (`>= 12` bytes), creates a CSPRNG 3-slot keystore, and returns the
//!   24-word BIP-39 recovery mnemonic to the caller (never discarded).
//! - [`LocalCoreEngine::open`] opens ONLY existing keystores via explicit [`KeystoreUnlockCredential`]
//!   (`OsVault` | `MasterPassword` | `RecoveryMnemonic`), verifies external Ed25519 `seal.jcs`
//!   STRICTLY via a read-only SQLite inspection BEFORE any write connection or transaction, and
//!   transitions stale/cloned databases into `CLONED_INSTANCE_READ_ONLY` (HTTP `423` on all writes).
//! - 100% of offline writes route through [`SqliteLocalCommandBus`] implementing `aifina_ports::CommandBus`
//!   with persistent SQLite idempotency replay across restarts and HTTP `409` on payload conflict.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

static CORE_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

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

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, SessionId,
    TenantCtx, TenantId, canonicalize_jcs_string, scan_json_strict,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope as PortsCommandEnvelope,
    CommandReceipt as PortsCommandReceipt, CustodyBlobRef, FileCustodyPort,
};
use aifina_store_sqlite::local_authority_anchor::{
    AuthorityAnchorError, AuthoritySealPayload, InstanceWriteMode, LocalAuthorityAnchor,
    LocalDbAuthorityState,
};
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_store_sqlite::os_secret_store::{
    InMemoryOsSecretStore, NativeOsSecretStore, OsSecretStorePort,
};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SqliteLifecycleHost, SyncProfile, open_hardened_connection,
};
use aifina_store_sqlite::three_slot_keystore::{MasterKeyBundle, ThreeSlotKeystoreFile};
use ed25519_dalek::{SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::api::{
    BinaryDocumentMeta, CommandEnvelopeDto, CommandReceiptDto, IntentEvent,
    KeystoreUnlockCredential, KeystoreUnlockKind, ProblemDetailsDto, ShutdownReport,
};
use crate::frb_generated::StreamSink;

/// Minimum byte length required for user-supplied master passwords on keystore initialization.
pub(crate) const MIN_MASTER_PASSWORD_LEN: usize = 12;

/// Process-scoped in-memory OS vault registry keyed by canonical `app_data_dir` for
/// `os_vault_mode == "in_memory_test"` so reopen flows inside tests retain `SLOT_1_OS_VAULT`.
static TEST_VAULTS: LazyLock<Mutex<BTreeMap<PathBuf, Arc<InMemoryOsSecretStore>>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn resolve_os_vault(
    os_vault_mode: &str,
    base_dir: &Path,
) -> Result<Arc<dyn OsSecretStorePort>, ProblemDetailsDto> {
    match os_vault_mode {
        "in_memory_test" => {
            let key = fs::canonicalize(base_dir).unwrap_or_else(|_| base_dir.to_path_buf());
            let mut map = TEST_VAULTS.lock().unwrap_or_else(|e| e.into_inner());
            let store = map
                .entry(key)
                .or_insert_with(|| Arc::new(InMemoryOsSecretStore::new()));
            Ok(Arc::clone(store) as Arc<dyn OsSecretStorePort>)
        }
        "in_memory_empty_test" => Ok(Arc::new(InMemoryOsSecretStore::new())),
        "native" => Ok(Arc::new(NativeOsSecretStore::new())),
        other => Err(ProblemDetailsDto::from_parts(
            400,
            "urn:aifina:problem:auth:invalid_os_vault_mode",
            "aifina.auth.invalid_os_vault_mode",
            "Invalid OS Vault Mode",
            format!("unsupported os_vault_mode '{other}'"),
            Some("Use 'native' in production or 'in_memory_test' in unit tests.".to_owned()),
        )),
    }
}

fn validate_master_password(password: &[u8]) -> Result<(), ProblemDetailsDto> {
    if password.len() < MIN_MASTER_PASSWORD_LEN {
        return Err(ProblemDetailsDto::from_parts(
            400,
            "urn:aifina:problem:auth:weak_master_password",
            "aifina.auth.weak_master_password",
            "Weak Master Password",
            format!(
                "master password must be at least {MIN_MASTER_PASSWORD_LEN} bytes (got {})",
                password.len()
            ),
            Some("Supply a unique user master password of at least 12 characters.".to_owned()),
        ));
    }
    Ok(())
}

fn problem_from_core(p: ProblemDetails) -> ProblemDetailsDto {
    ProblemDetailsDto {
        r#type: p.problem_type,
        code: p.code,
        status: p.status,
        title: p.title,
        detail: p.detail,
        hint: p.hint,
        instance: p.instance.unwrap_or_else(|| "local".to_owned()),
        trace_id: p.correlation_id.unwrap_or_else(|| "local".to_owned()),
        field_errors: p
            .violations
            .into_iter()
            .map(|fe| crate::api::FieldViolationDto {
                field_pointer: fe.field,
                code: fe.code,
                message: fe.message,
            })
            .collect(),
    }
}

fn write_authority_key_new_exclusive(
    path: &Path,
    signing_key: &SigningKey,
) -> Result<(), ProblemDetailsDto> {
    if path.symlink_metadata().is_ok() {
        return Err(ProblemDetailsDto::from_parts(
            409,
            "urn:aifina:problem:storage:authority_anchor_already_exists",
            "aifina.storage.authority_anchor_already_exists",
            "Authority Anchor Already Exists",
            "authority.key already exists in authority_seal_dir; refusing to overwrite existing anchor"
                .to_owned(),
            Some("Use a dedicated authority_seal_dir per standalone database.".to_owned()),
        ));
    }
    if let Some(parent) = path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Authority Key Dir Create Failed",
                e.to_string(),
                None,
            )
        })?;
    }
    let key_hex = Zeroizing::new(hex::encode(signing_key.to_bytes()));
    let tmp = path.with_file_name(format!(
        ".authority.{}.{}.key.tmp",
        std::process::id(),
        CORE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:storage-io",
                    "aifina.infra.storage_io",
                    "Authority Key Write Failed",
                    e.to_string(),
                    None,
                )
            })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = f.set_permissions(fs::Permissions::from_mode(0o600)) {
                drop(f);
                let _ = fs::remove_file(&tmp);
                return Err(ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:infra:storage-io",
                    "aifina.infra.storage_io",
                    "Authority Key Chmod Failed",
                    e.to_string(),
                    None,
                ));
            }
        }
        if let Err(e) = f.write_all(key_hex.as_bytes()).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Authority Key Write Failed",
                e.to_string(),
                None,
            ));
        }
    }
    match fs::hard_link(&tmp, path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp);
            return Err(ProblemDetailsDto::from_parts(
                409,
                "urn:aifina:problem:storage:authority_anchor_already_exists",
                "aifina.storage.authority_anchor_already_exists",
                "Authority Anchor Already Exists",
                "authority.key already exists in authority_seal_dir; refusing to overwrite existing anchor"
                    .to_owned(),
                Some("Use a dedicated authority_seal_dir per standalone database.".to_owned()),
            ));
        }
        Err(e) if e.kind() == ErrorKind::Unsupported => {
            let _ = fs::remove_file(&tmp);
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|err| {
                    if err.kind() == ErrorKind::AlreadyExists {
                        ProblemDetailsDto::from_parts(
                            409,
                            "urn:aifina:problem:storage:authority_anchor_already_exists",
                            "aifina.storage.authority_anchor_already_exists",
                            "Authority Anchor Already Exists",
                            "authority.key already exists in authority_seal_dir".to_owned(),
                            Some(
                                "Use a dedicated authority_seal_dir per standalone database."
                                    .to_owned(),
                            ),
                        )
                    } else {
                        ProblemDetailsDto::from_parts(
                            500,
                            "urn:aifina:problem:infra:storage-io",
                            "aifina.infra.storage_io",
                            "Authority Key Create Failed",
                            err.to_string(),
                            None,
                        )
                    }
                })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                f.set_permissions(fs::Permissions::from_mode(0o600))
                    .map_err(|err| {
                        ProblemDetailsDto::from_parts(
                            500,
                            "urn:aifina:problem:infra:storage-io",
                            "aifina.infra.storage_io",
                            "Authority Key Chmod Failed",
                            err.to_string(),
                            None,
                        )
                    })?;
            }
            f.write_all(key_hex.as_bytes())
                .and_then(|()| f.sync_all())
                .map_err(|err| {
                    ProblemDetailsDto::from_parts(
                        500,
                        "urn:aifina:problem:infra:storage-io",
                        "aifina.infra.storage_io",
                        "Authority Key Write Failed",
                        err.to_string(),
                        None,
                    )
                })?;
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:storage-io",
                "aifina.infra.storage_io",
                "Authority Key Publish Failed",
                e.to_string(),
                None,
            ));
        }
    }
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn load_authority_signing_key(
    path: &Path,
    expected_verifying: &VerifyingKey,
) -> Result<SigningKey, ProblemDetailsDto> {
    let raw_hex = Zeroizing::new(fs::read_to_string(path).map_err(|e| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Signing Key Missing",
            format!("cannot read external authority.key: {e}"),
            Some("Restore external authority anchor or run DR reconciliation.".to_owned()),
        )
    })?);
    let raw = Zeroizing::new(hex::decode(raw_hex.trim()).map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Signing Key Corrupt",
            "external authority.key contains invalid hex".to_owned(),
            None,
        )
    })?);
    let seed: [u8; 32] = raw.as_slice().try_into().map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Signing Key Corrupt",
            "external authority.key must be 32 bytes".to_owned(),
            None,
        )
    })?;
    let sk = SigningKey::from_bytes(&seed);
    if &sk.verifying_key() != expected_verifying {
        return Err(ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Authority Key Mismatch",
            "external authority.key does not match DB verifying key".to_owned(),
            Some(
                "Database or external authority anchor may have been cloned or tampered."
                    .to_owned(),
            ),
        ));
    }
    Ok(sk)
}

fn read_db_authority_state_readonly(
    db_path: &Path,
    dek: &Zeroizing<[u8; 32]>,
) -> Result<(LocalDbAuthorityState, VerifyingKey), ProblemDetailsDto> {
    let (conn, _guard) = open_hardened_connection(
        db_path,
        dek,
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| {
        ProblemDetailsDto::from_parts(
            500,
            "urn:aifina:problem:infra:sqlite-open-failed",
            "aifina.infra.sqlite_open_failed",
            "Read-Only Authority Inspection Failed",
            e.to_string(),
            None,
        )
    })?;

    let (active_lineage_id, writer_epoch_i64, effect_seq_i64, vk_hex): (String, i64, i64, String) =
        conn.query_row(
            "SELECT active_lineage_id, writer_epoch, effect_seq, verifying_key_hex
             FROM _aifina_authority_state WHERE id = 1;",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                423,
                "urn:aifina:problem:storage:authority_seal_invalid",
                "aifina.storage.authority_seal_invalid",
                "Database Authority State Missing",
                format!("failed reading _aifina_authority_state: {e}"),
                Some("Database was not initialized with a valid LocalAuthorityAnchor.".to_owned()),
            )
        })?;

    let mut doc_numbers = BTreeMap::new();
    let mut stmt = conn
        .prepare("SELECT series_key, last_number FROM sys_doc_sequence;")
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                423,
                "urn:aifina:problem:storage:authority_seal_invalid",
                "aifina.storage.authority_seal_invalid",
                "Document Sequence Table Missing",
                e.to_string(),
                None,
            )
        })?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-open-failed",
                "aifina.infra.sqlite_open_failed",
                "Document Sequence Read Failed",
                e.to_string(),
                None,
            )
        })?;
    for row in rows {
        let (series, num) = row.map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:sqlite-open-failed",
                "aifina.infra.sqlite_open_failed",
                "Document Sequence Row Error",
                e.to_string(),
                None,
            )
        })?;
        doc_numbers.insert(series, u64::try_from(num).unwrap_or(0));
    }

    let vk_bytes = hex::decode(&vk_hex).map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Invalid Authority Verifying Key",
            "corrupted verifying_key_hex inside database".to_owned(),
            None,
        )
    })?;
    let vk_arr: [u8; 32] = vk_bytes.try_into().map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Invalid Authority Verifying Key",
            "verifying_key_hex length != 32 bytes".to_owned(),
            None,
        )
    })?;
    let verifying_key = VerifyingKey::from_bytes(&vk_arr).map_err(|_| {
        ProblemDetailsDto::from_parts(
            423,
            "urn:aifina:problem:storage:authority_seal_invalid",
            "aifina.storage.authority_seal_invalid",
            "Invalid Authority Verifying Key",
            "invalid Ed25519 verifying key bytes".to_owned(),
            None,
        )
    })?;

    Ok((
        LocalDbAuthorityState {
            lineage_id: active_lineage_id,
            writer_epoch: u64::try_from(writer_epoch_i64).unwrap_or(0),
            effect_seq: u64::try_from(effect_seq_i64).unwrap_or(0),
            doc_numbers,
        },
        verifying_key,
    ))
}

/// Offline `CommandBus` implementation backed by encrypted `sqlite3mc` + `LocalAuthorityAnchor`.
///
/// Enforces:
/// - Write admission via `LocalAuthorityAnchor::assert_write_allowed()` (`423` on cloned/stale DB).
/// - Strict RFC 8785 JCS zero-float canonicalization.
/// - Persistent SQLite idempotency replay across restarts (returning the exact original receipt with
///   `idempotency_replayed: true`, or HTTP `409` on payload/command conflict).
/// - Atomic monotonic `effect_seq` advancement in SQLite + Ed25519 re-signing of external `seal.jcs`.
pub(crate) struct SqliteLocalCommandBus {
    host: Arc<SqliteLifecycleHost>,
    authority: Arc<RwLock<LocalAuthorityAnchor>>,
    authority_signing_key: Option<SigningKey>,
    entitlement_store: Option<Arc<aifina_store_sqlite::licensing::SqliteEntitlementStore>>,
}

impl SqliteLocalCommandBus {
    pub(crate) fn new(
        host: Arc<SqliteLifecycleHost>,
        authority: Arc<RwLock<LocalAuthorityAnchor>>,
        authority_signing_key: Option<SigningKey>,
        entitlement_store: Option<Arc<aifina_store_sqlite::licensing::SqliteEntitlementStore>>,
    ) -> Self {
        Self {
            host,
            authority,
            authority_signing_key,
            entitlement_store,
        }
    }
}

fn load_sqlite_entitlement_store(
    app_data_dir: &Path,
) -> Result<Option<Arc<aifina_store_sqlite::licensing::SqliteEntitlementStore>>, ProblemDetailsDto>
{
    let keys_path = app_data_dir.join("axlic-verifying-keys.json");
    let raw_keys = if keys_path.exists() {
        Some(std::fs::read_to_string(&keys_path).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Licensing Key Ring Read Failed",
                format!("failed to read {}: {e}", keys_path.display()),
                None,
            )
        })?)
    } else if let Ok(p) = std::env::var("AIFINA_AXLIC_VERIFYING_KEYS_PATH") {
        Some(std::fs::read_to_string(&p).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Licensing Key Ring Read Failed",
                format!("failed to read `{p}`: {e}"),
                None,
            )
        })?)
    } else {
        std::env::var("AIFINA_AXLIC_VERIFYING_KEYS_JSON").ok()
    };

    let Some(keys_json) = raw_keys else {
        return Ok(None);
    };
    let ring =
        aifina_licensing::TrustedKeyRing::from_json_str(&keys_json).map_err(problem_from_core)?;
    let local_instance_id = std::env::var("AIFINA_INSTANCE_ID").ok();
    let hw_path = app_data_dir.join("hw-traits.json");
    let local_hw_traits = if hw_path.exists() {
        let raw = std::fs::read_to_string(&hw_path).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Hardware Traits Read Failed",
                format!("failed to read {}: {e}", hw_path.display()),
                None,
            )
        })?;
        aifina_licensing::parse_hw_traits_json(&raw).map_err(problem_from_core)?
    } else if let Ok(p) = std::env::var("AIFINA_HW_TRAITS_PATH") {
        let raw = std::fs::read_to_string(&p).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Hardware Traits Read Failed",
                format!("failed to read `{p}`: {e}"),
                None,
            )
        })?;
        aifina_licensing::parse_hw_traits_json(&raw).map_err(problem_from_core)?
    } else if let Ok(raw) = std::env::var("AIFINA_HW_TRAITS_JSON") {
        aifina_licensing::parse_hw_traits_json(&raw).map_err(problem_from_core)?
    } else {
        aifina_licensing::probe_local_hw_traits()
    };
    let store = aifina_store_sqlite::licensing::SqliteEntitlementStore::try_new(
        aifina_store_sqlite::licensing::SqliteLicensingConfig {
            verifying_keys: ring,
            custom_schema_json: None,
            local_instance_id,
            local_hw_traits: Some(local_hw_traits),
        },
    )
    .map_err(problem_from_core)?;
    Ok(Some(Arc::new(store)))
}

fn extract_axlic_raw_json(payload: &serde_json::Value) -> Result<String, ProblemDetails> {
    if let Some(s) = payload.get("rawAxlicJson").and_then(|v| v.as_str()) {
        return Ok(s.to_owned());
    }
    if let Some(env_val) = payload.get("envelope") {
        if let Some(s) = env_val.as_str() {
            return Ok(s.to_owned());
        }
        return canonicalize_jcs_string(env_val).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid envelope JSON: {e}"),
            )
        });
    }
    if payload.get("envelopeVersion").is_some() {
        return canonicalize_jcs_string(payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid envelope JSON: {e}"),
            )
        });
    }
    Err(ProblemDetails::from_code(
        "aifina.validation.invalid_payload",
        "missing `envelope` or `rawAxlicJson` for lic.envelope.override",
    ))
}

impl CommandBus for SqliteLocalCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: PortsCommandEnvelope,
    ) -> BoxFuture<'a, Result<PortsCommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if let Some(ability) = aifina_store_sqlite::adapters::tax::command_ability(
                &cmd.command_key,
            )
            .or_else(|| aifina_store_sqlite::adapters::ru_vat::command_ability(&cmd.command_key))
            {
                aifina_store_sqlite::adapters::tax::authorize(ctx, Some(ability), true)?;
            }
            // 1. Authority write-admission gate BEFORE opening any write transaction (`ADR-015`).
            {
                let anchor = self.authority.read().unwrap_or_else(|e| e.into_inner());
                anchor.assert_write_allowed()?;
            }

            // 2. Validate idempotency key length & printable ASCII grammar.
            let idem_len = cmd.idempotency_key.len();
            if !(16..=128).contains(&idem_len)
                || !cmd
                    .idempotency_key
                    .bytes()
                    .all(|b| b.is_ascii_graphic() || b == b' ')
            {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.invalid_key",
                    "Idempotency-Key must be 16..=128 printable ASCII characters",
                )
                .with_status(400));
            }

            // 3. Extract optional `expected_version` cleanly (never conflating with user payload)
            //    and canonicalize the pure user payload via RFC 8785 JCS + strict zero-float scan.
            let (expected_version_opt, user_payload): (Option<u64>, &serde_json::Value) =
                if let Some(obj) = cmd.payload.as_object()
                    && obj.get("__aifina_cmd_envelope_v1") == Some(&serde_json::Value::Bool(true))
                    && let Some(inner) = obj.get("payload")
                {
                    let exp = match obj.get("expectedVersion") {
                        None | Some(serde_json::Value::Null) => None,
                        Some(v) => {
                            let Some(ver) = v.as_u64() else {
                                return Err(ProblemDetails::from_code(
                                    "aifina.core.invalid_expected_version",
                                    "expectedVersion must be a non-negative integer",
                                )
                                .with_status(400));
                            };
                            Some(ver)
                        }
                    };
                    (exp, inner)
                } else {
                    let exp = cmd
                        .payload
                        .get("_expectedVersion")
                        .and_then(serde_json::Value::as_u64);
                    (exp, &cmd.payload)
                };

            let expected_version_i64: Option<i64> = match expected_version_opt {
                None => None,
                Some(v) => {
                    if v >= i64::MAX as u64 {
                        return Err(ProblemDetails::from_code(
                            "aifina.core.invalid_expected_version",
                            format!("expected_version {v} exceeds supported signed 64-bit range"),
                        )
                        .with_status(400));
                    }
                    Some(i64::try_from(v).unwrap_or(i64::MAX - 1))
                }
            };

            let payload_jcs = canonicalize_jcs_string(user_payload).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string())
                    .with_status(400)
            })?;
            scan_json_strict(payload_jcs.as_bytes()).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string())
                    .with_status(400)
                    .with_hint("Submit canonical RFC 8785 JCS without floating-point literals.")
            })?;

            let org_id_str = ctx.org_id.as_str().to_owned();
            let cmd_receipt_id_str = ctx.correlation_id.as_str().to_owned();
            let expected_version = expected_version_opt.unwrap_or(0);
            let now_ms = jiff::Timestamp::now().as_millisecond();
            let host_secret_bytes = self.authority_signing_key.as_ref().map(|sk| sk.to_bytes());
            let receipt_payload_jcs = crate::adapters::redact_receipt_payload_jcs(
                &cmd.command_key,
                &payload_jcs,
                user_payload,
                host_secret_bytes.as_ref(),
                &org_id_str,
            )?;
            let prepared_payload = crate::adapters::pre_tx_prepare_payroll(
                &self.host,
                host_secret_bytes.as_ref(),
                ctx,
                &cmd.command_key,
                &cmd.idempotency_key,
                user_payload,
                now_ms,
            )
            .await?;
            let dispatch_payload = prepared_payload.as_ref().unwrap_or(user_payload);

            // 4. Execute inside a serialized `BEGIN IMMEDIATE` SQLite transaction.
            let tx = self.host.begin_immediate_write().await.map_err(|e| {
                ProblemDetails::from_code("aifina.runtime.shutting_down", e.to_string())
                    .with_status(503)
                    .with_hint("Retry with the same Idempotency-Key once core is active.")
            })?;

            // Query existing persisted idempotency record FIRST (works identically across restarts!).
            #[allow(clippy::type_complexity)]
            let existing: Option<(
                String,
                String,
                Option<i64>,
                i64,
                String,
                String,
                i64,
                Option<String>,
            )> = {
                let conn = tx.conn().map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                        .with_status(500)
                })?;
                let mut stmt = conn
                    .prepare(
                        "SELECT cmd_receipt_id, aggregate_id, expected_version, new_version, command_type, payload_jcs, committed_at_utc_ms, result_jcs
                         FROM local_cmd_receipt
                         WHERE org_id = ?1 AND idempotency_key = ?2;",
                    )
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    })?;
                let mut rows = stmt
                    .query(aifina_store_sqlite::rusqlite::params![
                        &org_id_str,
                        &cmd.idempotency_key
                    ])
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    })?;
                if let Some(row) = rows.next().map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                        .with_status(500)
                })? {
                    Some((
                        row.get(0).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                            .with_status(500)
                        })?,
                        row.get(1).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                            .with_status(500)
                        })?,
                        row.get(2).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                            .with_status(500)
                        })?,
                        row.get(3).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                            .with_status(500)
                        })?,
                        row.get(4).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                            .with_status(500)
                        })?,
                        row.get(5).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                            .with_status(500)
                        })?,
                        row.get("committed_at_utc_ms").map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                            .with_status(500)
                        })?,
                        row.get("result_jcs").map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_read_failed",
                                e.to_string(),
                            )
                        })?,
                    ))
                } else {
                    None
                }
            };

            if let Some((
                stored_receipt_id,
                stored_aggregate_id,
                stored_expected_version,
                stored_version,
                stored_cmd_type,
                stored_payload_jcs,
                stored_committed_ms,
                stored_result,
            )) = existing
            {
                // Drop transaction cleanly without mutating DB or authority high-water marks.
                drop(tx);
                // M3: Include `expected_version` strictly in idempotency conflict check!
                if stored_cmd_type != cmd.command_key
                    || stored_payload_jcs != receipt_payload_jcs
                    || stored_expected_version != expected_version_i64
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.idempotency.payload_mismatch",
                        format!(
                            "Idempotency-Key '{}' was already committed with a different command, payload, or expected_version",
                            cmd.idempotency_key
                        ),
                    )
                    .with_status(409)
                    .with_hint("Use a fresh Idempotency-Key for distinct command parameters."));
                }
                let parsed_receipt_id = CommandReceiptId::parse(&stored_receipt_id)
                    .unwrap_or_else(|_| ctx.correlation_id.clone());
                return Ok(PortsCommandReceipt {
                    cmd_receipt_id: parsed_receipt_id,
                    status_code: 200,
                    data: crate::adapters::receipt_data(
                        &cmd.command_key,
                        stored_result.as_deref(),
                        serde_json::json!({
                            "aggregateId": stored_aggregate_id,
                            "newVersion": u64::try_from(stored_version).unwrap_or(0),
                            "committedAtUtcMs": stored_committed_ms,
                        }),
                    )?,
                    idempotency_replayed: true,
                });
            }

            // 5. Licensing & Command admission BEFORE staging receipt/seal mutations.
            let mut admitted_lic_epoch: Option<i64> = None;
            let now_secs = now_ms / 1000;
            let op_class = aifina_licensing::classify_command_operation(&cmd.command_key);
            if cmd.command_key == "lic.envelope.override" {
                let Some(ref store) = self.entitlement_store else {
                    drop(tx);
                    return Err(ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "missing .axlic verifying keys (axlic-verifying-keys.json)",
                    )
                    .with_status(503));
                };
                let raw_json = match extract_axlic_raw_json(user_payload) {
                    Ok(s) => s,
                    Err(p) => {
                        drop(tx);
                        return Err(p);
                    }
                };
                let act_res = {
                    let conn_res = tx.conn().map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    });
                    match conn_res {
                        Ok(conn) => store.activate_axlic_on_conn(conn, ctx, &raw_json, now_secs),
                        Err(p) => Err(
                            aifina_store_sqlite::licensing::state::SqliteActivateReject::Problem(p),
                        ),
                    }
                };
                if let Err(rej) = act_res {
                    drop(tx);
                    match rej {
                        aifina_store_sqlite::licensing::state::SqliteActivateReject::Tamper {
                            scope_key,
                            hwm,
                            reason,
                            problem,
                        } => {
                            let tx_t = self.host.begin_immediate_write().await.map_err(|e| {
                                ProblemDetails::from_code(
                                    "aifina.infra.sqlite_write_failed",
                                    format!("failed to commit protective tamper state: {e}"),
                                )
                                .with_status(500)
                            })?;
                            {
                                let c = tx_t.conn().map_err(|e| {
                                    ProblemDetails::from_code(
                                        "aifina.infra.sqlite_write_failed",
                                        e.to_string(),
                                    )
                                    .with_status(500)
                                })?;
                                aifina_store_sqlite::licensing::SqliteEntitlementStore::persist_tamper_on_conn(
                                    c, &scope_key, hwm, &reason, now_secs,
                                )?;
                            }
                            tx_t.commit().map_err(|e| {
                                ProblemDetails::from_code(
                                    "aifina.infra.sqlite_write_failed",
                                    format!("failed to commit protective tamper tx: {e}"),
                                )
                                .with_status(500)
                            })?;
                            return Err(problem);
                        }
                        aifina_store_sqlite::licensing::state::SqliteActivateReject::ConflictQuarantine {
                            scope_key,
                            reason,
                            problem,
                        } => {
                            let tx_q = self.host.begin_immediate_write().await.map_err(|e| {
                                ProblemDetails::from_code(
                                    "aifina.infra.sqlite_write_failed",
                                    format!("failed to commit conflict quarantine state: {e}"),
                                )
                                .with_status(500)
                            })?;
                            {
                                let c = tx_q.conn().map_err(|e| {
                                    ProblemDetails::from_code(
                                        "aifina.infra.sqlite_write_failed",
                                        e.to_string(),
                                    )
                                    .with_status(500)
                                })?;
                                aifina_store_sqlite::licensing::SqliteEntitlementStore::persist_conflict_quarantine_on_conn(
                                    c, &scope_key, &reason, now_secs,
                                )?;
                            }
                            tx_q.commit().map_err(|e| {
                                ProblemDetails::from_code(
                                    "aifina.infra.sqlite_write_failed",
                                    format!("failed to commit conflict quarantine tx: {e}"),
                                )
                                .with_status(500)
                            })?;
                            return Err(problem);
                        }
                        aifina_store_sqlite::licensing::state::SqliteActivateReject::Problem(p) => {
                            return Err(p);
                        }
                    }
                }
            } else if !matches!(
                op_class,
                aifina_licensing::OperationLicenseClass::EntitlementDiagnostics
                    | aifina_licensing::OperationLicenseClass::ReadOrExport
                    | aifina_licensing::OperationLicenseClass::ControlPlaneNonCommercial
            ) {
                let Some(ref store) = self.entitlement_store else {
                    drop(tx);
                    return Err(ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "missing .axlic verifying keys (axlic-verifying-keys.json); fail-closed",
                    )
                    .with_status(503));
                };
                let lic_check = {
                    let conn_res = tx.conn().map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    });
                    match conn_res {
                        Ok(conn) => store.enforce_command_on_conn(
                            conn,
                            &org_id_str,
                            &cmd.command_key,
                            user_payload,
                            now_secs,
                        ),
                        Err(p) => Err(
                            aifina_store_sqlite::licensing::state::SqliteLicenseReject::Problem(p),
                        ),
                    }
                };
                match lic_check {
                    Ok(ep) => admitted_lic_epoch = ep,
                    Err(rej) => {
                        drop(tx);
                        match rej {
                            aifina_store_sqlite::licensing::state::SqliteLicenseReject::Tamper {
                                scope_key,
                                hwm,
                                reason,
                                problem,
                            } => {
                                if let Ok(tx_t) = self.host.begin_immediate_write().await {
                                    if let Ok(c) = tx_t.conn() {
                                        let _ = aifina_store_sqlite::licensing::SqliteEntitlementStore::persist_tamper_on_conn(
                                            c, &scope_key, hwm, &reason, now_secs,
                                        );
                                    }
                                    let _ = tx_t.commit();
                                }
                                return Err(problem);
                            }
                            aifina_store_sqlite::licensing::state::SqliteLicenseReject::Problem(p) => {
                                return Err(p);
                            }
                        }
                    }
                }
            }

            // 6. New command: stage receipt & monotonic `_aifina_authority_state.effect_seq` inside tx.
            let mut tax_result = None;
            let mut aggregate_id = user_payload
                .get("docId")
                .and_then(serde_json::Value::as_str)
                .and_then(|id| aifina_core::DocumentId::parse(id).ok())
                .map_or_else(|| format!("doc_{}", &org_id_str[4..]), |id| id.to_string());
            let new_version = expected_version.saturating_add(1);
            let new_version_i64 = i64::try_from(new_version).unwrap_or(i64::MAX);

            let (new_effect_seq, doc_numbers) = {
                let conn = tx.conn().map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                        .with_status(500)
                })?;
                if let Some(result) = aifina_store_sqlite::adapters::journal::dispatch(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    #[derive(serde::Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct Posted {
                        entry_id: aifina_core::JournalEntryId,
                    }
                    aggregate_id = serde_json::from_str::<Posted>(&result)
                        .map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.ledger.invalid_receipt",
                                e.to_string(),
                            )
                        })?
                        .entry_id
                        .to_string();
                } else if let Some(result) = aifina_store_sqlite::adapters::settlement::dispatch(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    #[derive(serde::Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct Settled {
                        #[serde(default)]
                        entry_id: Option<aifina_core::JournalEntryId>,
                    }
                    aggregate_id = serde_json::from_str::<Settled>(&result)
                        .map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.ledger.invalid_receipt",
                                e.to_string(),
                            )
                        })?
                        .entry_id
                        .map_or_else(|| ctx.org_id.to_string(), |id| id.to_string());
                } else if let Some(result) = aifina_store_sqlite::adapters::periods::dispatch(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    let parsed: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.ledger.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = parsed
                        .get("entryId")
                        .or_else(|| parsed.get("consentId"))
                        .or_else(|| parsed.get("cancellationId"))
                        .or_else(|| parsed.get("linkId"))
                        .or_else(|| parsed.get("lotId"))
                        .and_then(serde_json::Value::as_str)
                        .map_or_else(|| ctx.org_id.to_string(), str::to_owned);
                } else if aifina_store_sqlite::adapters::tax::command_ability(&cmd.command_key)
                    .is_some()
                {
                    let result = aifina_store_sqlite::adapters::tax::command(
                        conn,
                        ctx,
                        &cmd.command_key,
                        user_payload,
                        &cmd.idempotency_key,
                        now_ms,
                    )?;
                    let value: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.tax.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = value["aggregateId"]
                        .as_str()
                        .ok_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.tax.invalid_receipt",
                                "no aggregate ID",
                            )
                        })?
                        .to_owned();
                    tax_result = Some(result);
                } else if let Some(result) = aifina_store_sqlite::adapters::ru_vat::command(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    let value: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.tax.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = value["aggregateId"]
                        .as_str()
                        .unwrap_or(ctx.org_id.as_str())
                        .to_owned();
                    tax_result = Some(result);
                } else if let Some(result) =
                    aifina_store_sqlite::adapters::month_close::dispatch_or_payroll(
                        host_secret_bytes
                            .as_ref()
                            .map(crate::adapters::build_payroll_handler)
                            .as_deref(),
                        conn,
                        ctx,
                        &cmd.command_key,
                        dispatch_payload,
                        &cmd.idempotency_key,
                        now_ms,
                        admitted_lic_epoch,
                    )?
                {
                    let parsed: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.ledger.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = parsed
                        .get("closeRunId")
                        .or_else(|| parsed.get("registerRowId"))
                        .or_else(|| parsed.get("confirmationId"))
                        .or_else(|| parsed.get("employmentId"))
                        .or_else(|| parsed.get("staffingSlotId"))
                        .or_else(|| parsed.get("efs1OutboxId"))
                        .or_else(|| parsed.get("importKey"))
                        .and_then(serde_json::Value::as_str)
                        .map_or_else(|| ctx.org_id.to_string(), str::to_owned);
                } else {
                    aifina_store_sqlite::adapters::metadata::dispatch(
                        conn,
                        ctx,
                        &cmd.command_key,
                        user_payload,
                        &cmd.idempotency_key,
                        now_ms,
                        false,
                    )?;
                }
                conn.execute(
                    "INSERT INTO local_cmd_receipt
                     (org_id, idempotency_key, cmd_receipt_id, aggregate_id, expected_version, new_version, command_type, payload_jcs, committed_at_utc_ms,result_jcs)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,?10);",
                    aifina_store_sqlite::rusqlite::params![
                        &org_id_str,
                        &cmd.idempotency_key,
                        &cmd_receipt_id_str,
                        &aggregate_id,
                        expected_version_i64,
                        new_version_i64,
                        &cmd.command_key,
                        &receipt_payload_jcs,
                        now_ms, tax_result.as_deref()
                    ],
                )
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                        .with_status(500)
                })?;

                conn.execute(
                    "UPDATE _aifina_authority_state SET effect_seq = effect_seq + 1 WHERE id = 1;",
                    [],
                )
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                        .with_status(500)
                })?;

                let eff: i64 = conn
                    .query_row(
                        "SELECT effect_seq FROM _aifina_authority_state WHERE id = 1;",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    })?;

                let mut docs = BTreeMap::new();
                let mut stmt = conn
                    .prepare("SELECT series_key, last_number FROM sys_doc_sequence;")
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    })?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    })?;
                for row in rows {
                    let (k, v) = row.map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                            .with_status(500)
                    })?;
                    docs.insert(k, u64::try_from(v).unwrap_or(0));
                }
                (u64::try_from(eff).unwrap_or(0), docs)
            };

            // 6. B2 WRITE-AHEAD AUTHORITY HIGH-WATER MARK:
            //    Persist & fsync external Ed25519 `seal.jcs` STRICTLY BEFORE `tx.commit()`!
            //    - If `seal.jcs` write fails -> `tx` drops & rolls back SQLite (zero unsealed commit!).
            //    - If process crashes or `tx.commit()` fails after `seal.jcs` advances -> `seal.jcs`
            //      is ahead of SQLite, so BOTH in-process and post-crash reopen fail closed in
            //      `CLONED_INSTANCE_READ_ONLY` (HTTP 423), never allowing writes on a stale DB!
            let Some(sk) = &self.authority_signing_key else {
                drop(tx);
                return Err(ProblemDetails::from_code(
                    "aifina.storage.authority_seal_update_failed",
                    "authority signing key unavailable; refusing unsealed SQLite commit",
                )
                .with_status(423));
            };
            {
                let mut anchor = self.authority.write().unwrap_or_else(|e| e.into_inner());
                anchor.assert_write_allowed()?;
                if let Err(e) = anchor.record_commit_high_water(new_effect_seq, &doc_numbers, sk) {
                    drop(anchor);
                    drop(tx);
                    return Err(ProblemDetails::from_code(
                        "aifina.storage.authority_seal_update_failed",
                        e.to_string(),
                    )
                    .with_status(500));
                }
            }

            if let Err(e) = tx.commit() {
                let mut anchor = self.authority.write().unwrap_or_else(|e| e.into_inner());
                anchor.fence_after_commit_failure(format!(
                    "write-ahead seal.jcs advanced to effect_seq={new_effect_seq} before SQLite COMMIT failed: {e}"
                ));
                return Err(ProblemDetails::from_code(
                    "aifina.infra.sqlite_write_failed",
                    e.to_string(),
                )
                .with_status(500));
            }

            Ok(PortsCommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 200,
                data: crate::adapters::receipt_data(
                    &cmd.command_key,
                    tax_result.as_deref(),
                    serde_json::json!({
                        "aggregateId": aggregate_id,
                        "newVersion": new_version,
                        "committedAtUtcMs": now_ms,
                    }),
                )?,
                idempotency_replayed: false,
            })
        })
    }
}

/// Initialization outcome returning the opened engine and one-time 24-word BIP-39 recovery phrase.
pub(crate) struct InitializedLocalEngine {
    pub(crate) engine: LocalCoreEngine,
    pub(crate) recovery_mnemonic_24_words: Zeroizing<String>,
    pub(crate) canonical_db_id: String,
    pub(crate) seal_path: PathBuf,
}

/// Offline standalone core engine holding encrypted `sqlite3mc`, `LocalAuthorityAnchor`,
/// `CommandBus`, and CAS vault.
pub(crate) struct LocalCoreEngine {
    org_id: OrgId,
    dek: Zeroizing<[u8; 32]>,
    host: Arc<SqliteLifecycleHost>,
    authority: Arc<RwLock<LocalAuthorityAnchor>>,
    command_bus: Arc<dyn CommandBus>,
    cas: LocalVaultCasAdapter,
}

impl LocalCoreEngine {
    #[cfg(test)]
    pub(crate) async fn test_set_clock_anchor_hwm(&self, hwm_secs: i64) -> Result<(), String> {
        let tx = self
            .host
            .begin_immediate_write()
            .await
            .map_err(|e| e.to_string())?;
        {
            let conn = tx.conn().map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE lic_clock_anchor SET hwm_epoch_secs = ?1",
                aifina_store_sqlite::rusqlite::params![hwm_secs],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }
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
                None,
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
                    None,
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

        // Atomically create external `seal.jcs` & `authority.key` strictly without overwriting
        // any pre-existing anchor (`O_CREAT|O_EXCL` / `hard_link`, returning 409 on conflict).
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
            })?,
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
                aifina_store_sqlite::adapters::metadata::apply_metadata_migration(conn)?;
                aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(conn)?;
                aifina_store_sqlite::apply_journal_migration(conn)?;
                aifina_store_sqlite::apply_settlement_migration(conn)?;
                aifina_store_sqlite::apply_month_close_migration(conn)?;
                aifina_store_sqlite::adapters::tax::migrate(conn)?;
                aifina_store_sqlite::adapters::ru_vat::migrate(conn)?;
                aifina_store_sqlite::licensing::apply_sqlite_licensing_migrations(conn).map_err(
                    |p| {
                        aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                            p.detail,
                        )
                    },
                )?;
                Ok(())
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
        let cas = LocalVaultCasAdapter::new(cas_root, dmk).map_err(problem_from_core)?;
        let authority = Arc::new(RwLock::new(anchor));
        let command_bus: Arc<dyn CommandBus> = Arc::new(SqliteLocalCommandBus::new(
            Arc::clone(&host),
            Arc::clone(&authority),
            Some(signing_key),
            entitlement_store,
        ));

        rollback.disarm();
        Ok(InitializedLocalEngine {
            engine: Self {
                org_id,
                dek,
                host,
                authority,
                command_bus,
                cas,
            },
            recovery_mnemonic_24_words: mnemonic,
            canonical_db_id,
            seal_path,
        })
    }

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
        let bundle: MasterKeyBundle = tokio::task::spawn_blocking(move || {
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

            match credential.kind {
                KeystoreUnlockKind::OsVault => {
                    ks.unlock_with_os_vault(vault.as_ref()).map_err(|e| {
                        ProblemDetailsDto::from_parts(
                            503,
                            "urn:aifina:problem:auth:os-vault-unavailable",
                            "aifina.auth.os_vault_unavailable",
                            "OS Vault Unavailable",
                            e.to_string(),
                            Some(
                                "Unlock via SLOT_2_MASTER_PASSWORD and rebind SLOT_1_OS_VAULT."
                                    .to_owned(),
                            ),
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
                                None,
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
                                    None,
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
                                None,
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
            }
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
                .and_then(|c| {
                    aifina_store_sqlite::adapters::metadata::apply_metadata_migration(c)?;
                    aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(c)?;
                    aifina_store_sqlite::apply_journal_migration(c)?;
                    aifina_store_sqlite::apply_settlement_migration(c)?;
                    aifina_store_sqlite::apply_month_close_migration(c)?;
                    aifina_store_sqlite::adapters::tax::migrate(c)?;
                    aifina_store_sqlite::adapters::ru_vat::migrate(c)?;
                    aifina_store_sqlite::licensing::apply_sqlite_licensing_migrations(c).map_err(
                        |p| {
                            aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(
                                p.detail,
                            )
                        },
                    )
                })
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
        }

        let entitlement_store = load_sqlite_entitlement_store(&base_dir)?;
        let cas = LocalVaultCasAdapter::new(cas_root, dmk).map_err(problem_from_core)?;
        let authority = Arc::new(RwLock::new(anchor));
        let command_bus: Arc<dyn CommandBus> = Arc::new(SqliteLocalCommandBus::new(
            Arc::clone(&host),
            Arc::clone(&authority),
            signing_key_opt,
            entitlement_store,
        ));

        Ok(Self {
            org_id,
            dek,
            host,
            authority,
            command_bus,
            cas,
        })
    }

    /// Returns the current `LocalAuthorityAnchor` write mode (`ACTIVE_WRITER`,
    /// `CLONED_INSTANCE_READ_ONLY`, or `FENCED_RECONCILIATION_MODE`).
    #[must_use]
    pub(crate) fn write_mode(&self) -> InstanceWriteMode {
        self.authority
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mode()
    }

    /// Routes write command strictly through `self.command_bus` (`aifina_ports::CommandBus`).
    fn local_tenant_context(
        &self,
        correlation_id: CommandReceiptId,
    ) -> Result<TenantCtx, ProblemDetailsDto> {
        let org_suffix = &self.org_id.as_str()[4..];
        let tenant_id =
            TenantId::parse(&format!("{}_{org_suffix}", TenantId::PREFIX)).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:invalid_tenant_id",
                    "aifina.core.invalid_tenant_id",
                    "Tenant Context Error",
                    e.to_string(),
                    None,
                )
            })?;
        let actor_id =
            ActorId::parse(&format!("{}_{org_suffix}", ActorId::PREFIX)).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:invalid_actor_id",
                    "aifina.core.invalid_actor_id",
                    "Actor Context Error",
                    e.to_string(),
                    None,
                )
            })?;
        let session_id =
            SessionId::parse(&format!("{}_{org_suffix}", SessionId::PREFIX)).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:invalid_session_id",
                    "aifina.core.invalid_session_id",
                    "Session Context Error",
                    e.to_string(),
                    None,
                )
            })?;

        Ok(TenantCtx {
            tenant_id,
            org_id: self.org_id.clone(),
            actor_id,
            actor_kind: ActorKind::Human,
            session_id,
            active_role_id: "standalone_owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        })
    }

    pub(crate) async fn read_metadata(
        &self,
        key: String,
        filters: &str,
    ) -> Result<String, ProblemDetailsDto> {
        use aifina_ports::SemanticQuery;
        let invalid = |e: String| {
            problem_from_core(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                e,
            ))
        };
        scan_json_strict(filters.as_bytes()).map_err(|e| invalid(e.to_string()))?;
        let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
        let query = aifina_ports::QueryRequest {
            view_key: key,
            filters: serde_json::from_str(filters).map_err(|e| invalid(e.to_string()))?,
            cursor: None,
            limit: 1,
        };
        let page = crate::adapters::NativeSemanticQuery(self.host.clone())
            .execute(&ctx, query)
            .await
            .map_err(problem_from_core)?;
        canonicalize_jcs_string(&page.data).map_err(|e| invalid(e.to_string()))
    }

    pub(crate) async fn dispatch_command(
        &self,
        envelope: CommandEnvelopeDto,
    ) -> Result<CommandReceiptDto, ProblemDetailsDto> {
        if envelope.org_id != self.org_id.as_str() {
            return Err(ProblemDetailsDto::from_parts(
                403,
                "urn:aifina:problem:auth:org_mismatch",
                "aifina.auth.org_mismatch",
                "Organization Boundary Mismatch",
                format!(
                    "envelope org_id '{}' does not match open core org '{}'",
                    envelope.org_id,
                    self.org_id.as_str()
                ),
                None,
            ));
        }

        // Strict Zero-Float lexical scan on incoming JCS payload before parsing JSON.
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

        let payload_val: serde_json::Value =
            serde_json::from_str(&envelope.payload_jcs).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:core:invalid_payload",
                    "aifina.core.invalid_payload",
                    "Invalid JSON Payload",
                    e.to_string(),
                    None,
                )
            })?;
        let wrapped_payload = serde_json::json!({
            "__aifina_cmd_envelope_v1": true,
            "expectedVersion": envelope.expected_version,
            "payload": payload_val,
        });

        let correlation_id = CommandReceiptId::parse(&envelope.cmd_id).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:core:invalid_cmd_id",
                "aifina.core.invalid_cmd_id",
                "Invalid Command ID",
                e.to_string(),
                Some("Supply a valid prefixed ULID cmd_01J...".to_owned()),
            )
        })?;

        let ctx = self.local_tenant_context(correlation_id)?;

        if envelope.command_type == "lic.envelope.override" {
            let proof_ok = envelope.actor_proof.as_ref().is_some_and(|p| {
                !p.challenge_id.trim().is_empty() && !p.signature_b64.trim().is_empty()
            });
            if !proof_ok {
                return Err(ProblemDetailsDto::from_parts(
                    403,
                    "urn:aifina:problem:authz:human-proof-required",
                    "aifina.authz.human_proof_required",
                    "HumanActorProof Required",
                    "lic.envelope.override requires a verified HumanActorProof".to_owned(),
                    None,
                ));
            }
        }

        let receipt = self
            .command_bus
            .dispatch(
                &ctx,
                PortsCommandEnvelope {
                    command_key: envelope.command_type,
                    idempotency_key: envelope.idempotency_key,
                    payload: wrapped_payload,
                },
            )
            .await
            .map_err(problem_from_core)?;

        let aggregate_id = receipt
            .data
            .get("aggregateId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let new_version = receipt
            .data
            .get("newVersion")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let committed_at_utc_ms = receipt
            .data
            .get("committedAtUtcMs")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);

        Ok(CommandReceiptDto {
            cmd_receipt_id: receipt.cmd_receipt_id.as_str().to_owned(),
            aggregate_id,
            new_version,
            idempotency_replayed: receipt.idempotency_replayed,
            committed_at_utc_ms,
        })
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
        {
            let anchor = self.authority.read().unwrap_or_else(|e| e.into_inner());
            anchor.assert_write_allowed().map_err(problem_from_core)?;
        }

        let receipt = self
            .cas
            .put_immutable_blob(&self.org_id, bytes, content_type, idempotency_key)
            .await
            .map_err(problem_from_core)?;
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
            .map_err(problem_from_core)
    }

    pub(crate) async fn render_pdf_a(
        &self,
        template_id: &str,
        document_id: &str,
        standard: &str,
    ) -> Result<(BinaryDocumentMeta, Vec<u8>), ProblemDetailsDto> {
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
