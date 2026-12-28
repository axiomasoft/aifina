//! Internal offline local core engine backing `RustOpaque<AifinaLocalCore>` in `aifina-client-bridge`.
//!
//! Security & durability invariants:
//! - Zero hardcoded/compiled-in passwords: [`LocalCoreEngine::initialize`] requires a caller-provided
//!   user master password (`>= 12` bytes), creates a CSPRNG 3-slot keystore, and returns the
//!   24-word BIP-39 recovery mnemonic to the caller (never discarded).
//! - [`LocalCoreEngine::open`] opens ONLY existing keystores via explicit [`crate::api::KeystoreUnlockCredential`]
//!   (`OsVault` | `MasterPassword` | `RecoveryMnemonic`), verifies external Ed25519 `seal.jcs`
//!   STRICTLY via a read-only SQLite inspection BEFORE any write connection or transaction, and
//!   transitions stale/cloned databases into `CLONED_INSTANCE_READ_ONLY` (HTTP `423` on all writes).
//! - 100% of offline writes route through [`SqliteLocalCommandBus`] implementing `aifina_ports::CommandBus`
//!   with persistent SQLite idempotency replay across restarts and HTTP `409` on payload conflict.

#![forbid(unsafe_code)]

pub(crate) mod action_recovery;
mod authority_files;
mod bank_import;
mod bfo;
mod command;
mod command_envelope;
mod documents;
mod finbridge_archive;
pub(crate) mod holding_snapshot;
mod initialize;
mod intake;
mod licensing;
mod lifecycle;
#[path = "mcp_loopback.rs"]
mod mcp_loopback;
pub(crate) mod onboarding;
mod open;
mod palette_search;
mod persona;
mod preflight;
mod receipts;
mod tks_approval;
mod ukep;
mod views;
#[cfg(test)]
#[macro_use]
#[path = "../tests/support/journal_host.rs"]
mod journal_host;
#[cfg(test)]
mod analytics_smoke;
#[cfg(test)]
mod asset_smoke;
#[cfg(test)]
mod bank_refresh;
#[cfg(test)]
mod bfo_smoke;
#[cfg(test)]
mod copilot_smoke;
#[cfg(test)]
mod finbridge_smoke;
#[cfg(test)]
mod lease_smoke;
#[cfg(test)]
mod legal_evidence_smoke;
#[cfg(test)]
mod payment_order_smoke;
#[cfg(test)]
mod scenario_smoke;
#[cfg(test)]
mod statement_smoke;
#[cfg(test)]
mod stock_smoke;
#[cfg(test)]
mod tks_smoke;
#[cfg(test)]
mod treasury_smoke;

use crate::api::ProblemDetailsDto;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::CommandBus;
use aifina_store_sqlite::local_authority_anchor::LocalAuthorityAnchor;
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_store_sqlite::os_secret_store::{
    InMemoryOsSecretStore, NativeOsSecretStore, OsSecretStorePort,
};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use ed25519_dalek::SigningKey;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use zeroize::Zeroizing;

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

pub(crate) fn problem_from_core(mut p: ProblemDetails) -> ProblemDetailsDto {
    if p.status == 500 {
        aifina_api::wire::redact_internal_detail(&mut p);
    }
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

/// Offline `CommandBus` implementation backed by encrypted `sqlite3mc` + `LocalAuthorityAnchor`.
///
/// Enforces:
/// - Write admission via `LocalAuthorityAnchor::assert_write_allowed()` (`423` on cloned/stale DB).
/// - Strict RFC 8785 JCS zero-float canonicalization.
/// - Persistent SQLite idempotency replay across restarts (returning the exact original receipt with
///   `idempotency_replayed: true`, or HTTP `409` on payload/command conflict).
/// - Atomic monotonic `effect_seq` advancement in SQLite + Ed25519 re-signing of external `seal.jcs`.
pub(crate) struct SqliteLocalCommandBus {
    migration_keyring: Arc<aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring>,
    cas: Arc<LocalVaultCasAdapter>,
    host: Arc<SqliteLifecycleHost>,
    authority: Arc<RwLock<LocalAuthorityAnchor>>,
    authority_signing_key: Option<SigningKey>,
    entitlement_store: Option<Arc<aifina_store_sqlite::licensing::SqliteEntitlementStore>>,
}

impl SqliteLocalCommandBus {
    pub(crate) fn new(
        migration_keyring: aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring,
        cas: Arc<LocalVaultCasAdapter>,
        host: Arc<SqliteLifecycleHost>,
        authority: Arc<RwLock<LocalAuthorityAnchor>>,
        authority_signing_key: Option<SigningKey>,
        entitlement_store: Option<Arc<aifina_store_sqlite::licensing::SqliteEntitlementStore>>,
    ) -> Self {
        Self {
            migration_keyring: Arc::new(migration_keyring),
            cas,
            host,
            authority,
            authority_signing_key,
            entitlement_store,
        }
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
    bank_worker: std::sync::OnceLock<tokio::task::JoinHandle<()>>,
    mcp_host: std::sync::OnceLock<Result<mcp_loopback::EmbeddedLoopbackMcpHost, ProblemDetails>>,
    org_id: OrgId,
    dek: Zeroizing<[u8; 32]>,
    host: Arc<SqliteLifecycleHost>,
    authority: Arc<RwLock<LocalAuthorityAnchor>>,
    command_bus: Arc<dyn CommandBus>,
    session_keys: Arc<dyn aifina_ports::ExternalRetentionKeyringPort>,
    cas: Arc<LocalVaultCasAdapter>,
    palette_db_guard: palette_search::LocalDbSearchGuard,
    basis_authority: Arc<RwLock<persona::LocalBasisAuthority>>,
}

impl LocalCoreEngine {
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
            operational_unit_id: None,
            scope_attrs: Default::default(),
        })
    }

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
}

fn write_problem(error: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", error.to_string())
        .with_status(500)
}

fn apply_local_schema(
    conn: &aifina_store_sqlite::rusqlite::Connection,
) -> Result<(), aifina_store_sqlite::standalone_db_opener::SqliteOpenError> {
    use aifina_store_sqlite::{adapters, licensing, standalone_db_opener::SqliteOpenError};
    adapters::apply_data_plane_migrations(conn)?;
    conn.execute_batch(&aifina_schema_gen::onboarding_tables::ddl(false))
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    conn.execute_batch(aifina_store_sqlite::pii_vault_sqlite::SQLITE_PII_AUDIT_DDL)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    licensing::apply_sqlite_licensing_migrations(conn)
        .map_err(|p| SqliteOpenError::Backend(p.detail))
}

#[cfg(test)]
mod law_watch;

impl LocalCoreEngine {
    async fn deliver_edo(
        &self,
        ctx: &aifina_core::TenantCtx,
        key: &str,
    ) -> Result<(), aifina_core::ProblemDetails> {
        use aifina_core::ProblemDetails;
        use aifina_store_sqlite::edo_repo::SqliteEdoStore;
        let relay = crate::EDO_CONNECTOR.try_with(Arc::clone).map_err(|_| {
            ProblemDetails::from_code("aifina.edo.unavailable", "native EDO unavailable")
                .with_status(503)
        })?;
        let store = SqliteEdoStore(self.host.clone(), self.authority.clone());
        relay
            .deliver(ctx, key, &store, self.cas.as_ref(), jiff::Timestamp::now())
            .await
    }
}

#[cfg(test)]
mod ukep_smoke;

impl LocalCoreEngine {
    pub(crate) async fn grid_window(
        &self,
        session: &aifina_studio::adapters::WindowSession,
        request: aifina_studio::adapters::grid_window::WindowRequest,
    ) -> Result<aifina_studio::domain::grid_window::GridWindowDto, ProblemDetailsDto> {
        let ctx = self.local_tenant_context(aifina_core::CommandReceiptId::generate())?;
        session
            .fetch(
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                &ctx,
                request,
            )
            .await
            .map_err(problem_from_core)
    }
}

#[cfg(test)]
mod studio_publish;

#[cfg(test)]
mod migration_ingest;

#[cfg(test)]
mod onec_import;

/// Summary of a local SQLite outbox resume pass (distinct from inbound [`AifinaLocalCore::poll_tks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TksLocalResumeReport {
    /// Whether an outbound operator gateway was attached.
    pub outbound_enabled: bool,
    /// Number of keyset pages fetched from `ru.tks.outbox.page`.
    pub pages_read: usize,
    /// Unique queued/historical rows inspected across all pages.
    pub items_inspected: usize,
    /// Number of `QUEUED`/`SENT` rows handed to `deliver`.
    pub attempted_count: usize,
    /// Number of items that failed delivery and remain pending for reconciliation.
    pub pending_count: usize,
    /// Whether the final page tail was reached cleanly.
    pub complete: bool,
}

impl crate::api::AifinaLocalCore {
    /// Rust host only. Read-only lookup of TKS submission exchange history (`ru.tks.history`)
    /// with freshness metadata and strict organization binding check before returning.
    /// Never triggers outbound sends or requires re-signing.
    pub async fn read_tks_history(
        &self,
        filters_jcs: &str,
        expected_org_id: Option<&str>,
        online: bool,
    ) -> Result<String, ProblemDetailsDto> {
        let ctx = self
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;
        if let Some(expected) = expected_org_id
            && expected != ctx.org_id.as_str()
        {
            return Err(problem_from_core(
                aifina_core::ProblemDetails::from_code(
                    "aifina.authz.tenant_mismatch",
                    "opened local database does not match expected organization",
                )
                .with_status(403),
            ));
        }
        let filters: serde_json::Value = serde_json::from_str(filters_jcs).map_err(|e| {
            problem_from_core(
                aifina_core::ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    e.to_string(),
                )
                .with_status(422),
            )
        })?;
        let reads = crate::adapters::NativeSemanticQuery(self.engine.host.clone());
        let page = aifina_ports::SemanticQuery::execute(
            &reads,
            &ctx,
            aifina_ports::QueryRequest {
                view_key: "ru.tks.history".into(),
                filters,
                limit: 100,
                cursor: None,
            },
        )
        .await
        .map_err(problem_from_core)?;

        let mut data = page.data;
        let last_confirmed_at_ms = data
            .get("items")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|item| {
                let ev_max = item
                    .get("events")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|e| {
                        e.get("evidenceStatus").and_then(serde_json::Value::as_str)
                            == Some("CONFIRMED_EVIDENCE")
                    })
                    .filter_map(|e| e.get("recordedAtMs").and_then(serde_json::Value::as_i64));
                ev_max.chain(item.get("updatedAtMs").and_then(serde_json::Value::as_i64))
            })
            .max();
        let has_unverified_or_sent = data
            .get("items")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.get("needsReconciliation")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                        || item
                            .get("evidenceStatus")
                            .and_then(serde_json::Value::as_str)
                            == Some("UNVERIFIED_LEGACY")
                })
            });
        if let Some(obj) = data.as_object_mut() {
            obj.insert("orgId".into(), serde_json::json!(ctx.org_id.as_str()));
            obj.insert("source".into(), serde_json::json!("LOCAL_SQLITE"));
            obj.insert("offline".into(), serde_json::json!(!online));
            obj.insert(
                "stale".into(),
                serde_json::json!(!online || has_unverified_or_sent),
            );
            obj.insert(
                "lastConfirmedAtMs".into(),
                serde_json::json!(last_confirmed_at_ms),
            );
        }
        aifina_core::canonicalize_jcs_string(&data).map_err(|e| {
            problem_from_core(aifina_core::ProblemDetails::from_code(
                "aifina.tax.invalid_input",
                e.to_string(),
            ))
        })
    }

    /// Rust host only. Inbound polling only — never sends queued outbound declarations.
    pub async fn poll_tks(
        &self,
        operators: &aifina_store_sqlite::engines::tks::delivery::Operators,
        egress: &dyn aifina_ports::EgressPort,
    ) -> Result<aifina_ports::TksDocflowDelta, ProblemDetailsDto> {
        let ctx = self
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;
        let reads = crate::adapters::NativeSemanticQuery(self.engine.host.clone());
        operators
            .poll(&ctx, self.engine.command_bus.as_ref(), &reads, egress, None)
            .await
            .map_err(problem_from_core)
    }

    /// Rust host only. Drains all pages of `ru.tks.outbox.page` under the active local writer
    /// fence. When `operators` is `None`, returns `aifina.tks.operator_unconfigured` with zero
    /// outbound calls so callers can guide the user to operator settings without losing the queue.
    pub async fn resume_tks_outbox(
        &self,
        operators: Option<&aifina_store_sqlite::engines::tks::delivery::Operators>,
        egress: &dyn aifina_ports::EgressPort,
        custody: &dyn aifina_ports::FileCustodyPort,
        page_size: u32,
        now_ms: i64,
    ) -> Result<TksLocalResumeReport, ProblemDetailsDto> {
        let Some(operators) = operators else {
            return Err(problem_from_core(
                aifina_core::ProblemDetails::from_code(
                    "aifina.tks.operator_unconfigured",
                    "operator gateway is not configured; open Settings -> TKS Operator to enable outbound delivery",
                )
                .with_status(503),
            ));
        };
        let ctx = self
            .engine
            .local_tenant_context(CommandReceiptId::generate())?;
        let reads = crate::adapters::NativeSemanticQuery(self.engine.host.clone());
        let store = aifina_store_sqlite::adapters::ru_tks::SqliteDeliveryStore(
            self.engine.host.as_ref(),
            self.engine.authority.as_ref(),
        );
        let mut after_id: Option<String> = None;
        let mut seen = std::collections::BTreeSet::new();
        let mut pages_read = 0usize;
        let mut items_inspected = 0usize;
        let mut attempted_count = 0usize;
        let mut pending_count = 0usize;

        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            items: Vec<Row>,
            next_cursor: Option<String>,
            has_more: bool,
        }
        #[derive(serde::Deserialize)]
        struct Row {
            id: aifina_core::TaxId,
            state: String,
        }

        loop {
            let mut filters = serde_json::json!({ "limit": page_size });
            if let Some(cur) = &after_id {
                filters["afterId"] = serde_json::Value::String(cur.clone());
            }
            let res = aifina_ports::SemanticQuery::execute(
                &reads,
                &ctx,
                aifina_ports::QueryRequest {
                    view_key: "ru.tks.outbox.page".into(),
                    filters,
                    limit: page_size,
                    cursor: after_id.clone(),
                },
            )
            .await
            .map_err(problem_from_core)?;
            let page: Page = serde_json::from_value(res.data).map_err(|_| {
                problem_from_core(aifina_core::ProblemDetails::from_code(
                    "aifina.tks.store",
                    "invalid outbox page projection",
                ))
            })?;
            pages_read += 1;

            for row in page.items {
                if !seen.insert(row.id.clone()) {
                    continue;
                }
                items_inspected += 1;
                if matches!(row.state.as_str(), "QUEUED" | "SENT") {
                    attempted_count += 1;
                    if aifina_store_sqlite::engines::tks::delivery::deliver(
                        &store, &ctx, &row.id, operators, egress, custody, now_ms,
                    )
                    .await
                    .is_err()
                    {
                        pending_count += 1;
                    }
                }
            }

            if !page.has_more {
                return Ok(TksLocalResumeReport {
                    outbound_enabled: true,
                    pages_read,
                    items_inspected,
                    attempted_count,
                    pending_count,
                    complete: true,
                });
            }
            let Some(next) = page.next_cursor else {
                return Err(problem_from_core(aifina_core::ProblemDetails::from_code(
                    "aifina.tks.incomplete_page",
                    "outbox reported hasMore without nextCursor",
                )));
            };
            if after_id.as_deref() == Some(next.as_str()) || next.trim().is_empty() {
                return Err(problem_from_core(aifina_core::ProblemDetails::from_code(
                    "aifina.tks.cursor_stalled",
                    "outbox pagination cursor did not advance",
                )));
            }
            after_id = Some(next);
        }
    }
}

#[cfg(feature = "test-hooks")]
impl crate::api::AifinaLocalCore {
    /// Resume a pending mailbox command with the actual native writer and verified seal.
    #[doc(hidden)]
    pub fn edo_store(&self) -> aifina_store_sqlite::edo_repo::SqliteEdoStore {
        aifina_store_sqlite::edo_repo::SqliteEdoStore(
            self.engine.host.clone(),
            self.engine.authority.clone(),
        )
    }
    /// Borrow the encrypted host and the exact application ports for native integration tests.
    #[doc(hidden)]
    pub fn settlement_ports(
        &self,
    ) -> (
        &SqliteLifecycleHost,
        &dyn CommandBus,
        impl aifina_ports::SemanticQuery + use<>,
        Result<TenantCtx, ProblemDetailsDto>,
    ) {
        let engine = &self.engine;
        (
            engine.host.as_ref(),
            engine.command_bus.as_ref(),
            crate::adapters::NativeSemanticQuery(engine.host.clone()),
            engine.local_tenant_context(CommandReceiptId::generate()),
        )
    }

    /// Reads a B38 `core.action_result.read` envelope using an explicit `TenantCtx` for authz tests.
    #[doc(hidden)]
    pub async fn query_action_result_for_ctx(
        &self,
        ctx: &TenantCtx,
        filters_jcs: &str,
    ) -> Result<String, ProblemDetailsDto> {
        let has_bank = crate::BANK_CONNECTOR.try_with(|_| ()).is_ok();
        let has_ukep = crate::UKEP_CONNECTOR.try_with(|_| ()).is_ok();
        action_recovery::read_action_result(
            self.engine.host.as_ref(),
            ctx,
            filters_jcs,
            has_bank,
            has_ukep,
        )
        .await
        .map_err(problem_from_core)
    }
}

#[cfg(test)]
mod migration_suspense;
