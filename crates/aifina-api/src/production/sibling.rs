//! Sibling trust configuration and admission shared by REST and MCP.
use crate::ApiState;
use aifina_bridges::sibling::{
    Claim, DelegatedReadBinding, Identity, Placement, SiblingAdmission, VerifiedLaunch, denied,
    revocation::{
        GrantScopeKey, GrantVersionState, RevocationVerifierPolicy, SharedRevocationState,
    },
    unavailable, uuid_v7,
};
use aifina_core::{
    ActorId, CommandReceiptId, ProblemDetails, SessionId, TenantCtx, scan_json_strict,
};
use aifina_store_pg::adapters::sibling as pg;
use aifina_store_sqlite::{adapters::sibling as sqlite, standalone_db_opener::SqliteLifecycleHost};
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

/// Active C14 delegated-read grant verified on every F1 read-only sibling request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegatedReadGrant {
    /// External tenant/account identifier (UUIDv7 or local `ten_`).
    pub account_id: String,
    /// External company/org identifier (UUIDv7 or local `org_`).
    pub company_id: String,
    /// Resolved internal actor identifier in Aifina.
    pub actor_id: ActorId,
    /// Active role identifier bound to the delegated read.
    pub active_role_id: String,
    /// Confirmed company link mapping version (`m`).
    pub mapping_version: u64,
    /// Confirmed resource placement assignment epoch (`7 -> 8`).
    pub assignment_epoch: u64,
    /// Active personal seat allocation identifier (`s6`).
    pub seat_allocation_id: String,
    /// Active personal seat allocation epoch (`s6`).
    pub seat_epoch: u64,
    /// Live external policy epoch (`c4`).
    pub sibling_policy_epoch: u64,
    /// Upper access validity limit `T` (Unix epoch seconds, exclusive).
    pub expires_at_secs: i64,
    /// Explicit revocation flag (closes access immediately even before `expires_at_secs`).
    pub revoked: bool,
}

/// Optional installation and epoch metadata attached to a [`DelegatedReadGrant`]
/// for cross-replica revocation matching (`C36d`, `Z281`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantVersionMeta {
    /// Trusted external installation ID (`installed_app_id`).
    pub installed_app_id: String,
    /// Optional external user UUIDv7 mapped to the internal [`ActorId`].
    pub external_actor_user_id: Option<String>,
    /// Active role assignment epoch.
    pub role_epoch: u64,
    /// Current account/app grant epoch.
    pub app_grant_epoch: u64,
    /// Current revocation contour epoch.
    pub rev_epoch: u64,
    /// Optional local policy epoch observed when the grant was registered (never copied from external epoch).
    pub aifina_policy_epoch: Option<u64>,
}

type GrantKey = (String, String, String, String);

/// Tracks an admitted F1 delegated-read session so any unknown state, version drift,
/// expiry, or revocation closes the disputed session immediately without touching other accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveSiblingSession {
    pub session_id: SessionId,
    pub account_id: String,
    pub company_id: String,
    pub actor_id: ActorId,
    pub active_role_id: String,
    pub sibling_policy_epoch: u64,
    pub aifina_policy_epoch: u64,
    pub admitted_grant: GrantVersionState,
    pub expires_at_secs: i64,
}

pub(crate) struct SiblingHost {
    pub(crate) policy: aifina_bridges::sibling::SiblingPolicy,
    pub(crate) procurement: crate::routes::procurement::Host,
    pub(crate) attendance: crate::routes::attendance::Host,
    pub(crate) catering: super::catering::Host,
    placements: Vec<Placement>,
    pub(crate) sqlite: Option<Arc<SqliteLifecycleHost>>,
    f1_read_enabled: AtomicBool,
    f1_require_binding: AtomicBool,
    resolver_available: AtomicBool,
    sibling_policy_epochs: Mutex<HashMap<(String, String), u64>>,
    delegated_read_grants: Mutex<HashMap<GrantKey, DelegatedReadGrant>>,
    grant_metas: Mutex<HashMap<GrantKey, GrantVersionMeta>>,
    active_sessions: Mutex<HashMap<String, ActiveSiblingSession>>,
    pub(crate) revocation_state: Arc<SharedRevocationState>,
    pub(crate) write_guard: Arc<super::sibling_write_guard::SiblingWriteGuardState>,
    dynamic_verifying_keys: Mutex<HashMap<String, VerifyingKey>>,
    revoked_key_ids: Mutex<HashSet<String>>,
}

impl Default for SiblingHost {
    fn default() -> Self {
        Self {
            policy: aifina_bridges::sibling::SiblingPolicy::default(),
            procurement: crate::routes::procurement::Host::default(),
            attendance: crate::routes::attendance::Host::default(),
            catering: super::catering::Host::default(),
            placements: Vec::new(),
            sqlite: None,
            f1_read_enabled: AtomicBool::new(false),
            f1_require_binding: AtomicBool::new(false),
            resolver_available: AtomicBool::new(true),
            sibling_policy_epochs: Mutex::new(HashMap::new()),
            delegated_read_grants: Mutex::new(HashMap::new()),
            grant_metas: Mutex::new(HashMap::new()),
            active_sessions: Mutex::new(HashMap::new()),
            revocation_state: Arc::new(SharedRevocationState::default()),
            write_guard: Arc::new(super::sibling_write_guard::SiblingWriteGuardState::default()),
            dynamic_verifying_keys: Mutex::new(HashMap::new()),
            revoked_key_ids: Mutex::new(HashSet::new()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default = "default_issuers")]
    allowed_issuers: Vec<String>,
    keys: HashMap<String, String>,
    placements: Vec<Placement>,
}

fn default_issuers() -> Vec<String> {
    aifina_bridges::sibling::SiblingPolicy::default().allowed_issuers
}

impl ApiState {
    /// Attach the standalone host writer and its trusted placements before serving sibling requests.
    pub async fn configure_sibling_sqlite(
        &mut self,
        host: Arc<SqliteLifecycleHost>,
        placements: Vec<Placement>,
    ) -> Result<(), ProblemDetails> {
        if self.placement_router.is_some() || host.is_read_only() {
            return Err(unavailable("sibling requires a standalone writer"));
        }
        validate(&placements)?;
        sqlite::check_registry(&host).await?;
        self.sibling.placements = placements;
        self.reghub_capabilities.get_or_insert_with(|| {
            crate::routes::reghub::CapabilityTokenStore::sqlite(host.clone())
        });
        self.sibling.sqlite = Some(host.clone());
        let inner = self.semantic_query.clone();
        let clock = self.clock_override_handle();
        self.semantic_query = Arc::new(SiblingSqliteSemanticQuery { host, clock, inner });
        Ok(())
    }

    pub(super) async fn configure_sibling_pg(
        &mut self,
        cp: &aifina_store_pg::PgPool,
    ) -> Result<(), ProblemDetails> {
        if let Some(path) = std::env::var_os("AIFINA_PROCUREMENT_CONFIG") {
            self.sibling
                .procurement
                .configure(&std::fs::read(path).map_err(unavailable)?)?;
        }
        if let Some(path) = std::env::var_os("AIFINA_CATERING_CONFIG") {
            self.sibling
                .catering
                .configure(&std::fs::read(path).map_err(unavailable)?)?;
        }
        if let Some(path) = std::env::var_os("AIFINA_ATTENDANCE_CONFIG") {
            self.sibling
                .attendance
                .configure(&std::fs::read(path).map_err(unavailable)?)?;
        }
        let Some(path) = std::env::var_os("AIFINA_SIBLING_CONFIG") else {
            return Ok(());
        };
        let raw = std::fs::read(path).map_err(unavailable)?;
        scan_json_strict(&raw).map_err(unavailable)?;
        let config: Config = serde_json::from_slice(&raw).map_err(unavailable)?;
        if config.keys.is_empty() || config.keys.keys().any(|kid| kid.trim().is_empty()) {
            return Err(unavailable("missing sibling key"));
        }
        validate(&config.placements)?;
        pg::check_registry(cp).await?;
        for (kid, b64) in config.keys {
            let key =
                aifina_licensing::decode_ed25519_verifying_key_b64(&b64).map_err(unavailable)?;
            self.sibling_verifying_keys.insert(kid, key);
        }
        self.sibling.policy.allowed_issuers = config.allowed_issuers;
        self.sibling.placements = config.placements;
        Ok(())
    }

    /// Access the sibling write-admission guard (`C47b`) backing entry and pre-commit checks.
    pub fn sibling_write_guard(&self) -> &Arc<super::sibling_write_guard::SiblingWriteGuardState> {
        &self.sibling.write_guard
    }

    /// Enables or disables the F1 delegated-read profile (`false` by default for safe rollback).
    pub fn set_f1_delegated_read_enabled(&self, enabled: bool) {
        self.sibling
            .f1_read_enabled
            .store(enabled, Ordering::Release);
        if !enabled {
            self.close_all_sibling_sessions();
        }
    }

    /// Requires every sibling launch on this host to carry a verified F1 [`DelegatedReadBinding`].
    pub fn set_f1_require_request_binding(&self, required: bool) {
        self.sibling
            .f1_require_binding
            .store(required, Ordering::Release);
    }

    /// Toggles external sibling resolver availability (when `false`, F1 admission fails closed with `503`).
    pub fn set_sibling_resolver_available(&self, available: bool) {
        self.sibling
            .resolver_available
            .store(available, Ordering::Release);
    }

    /// Sets the live external sibling policy epoch (`c4`) for `(account_id, company_id)`.
    pub fn set_sibling_policy_epoch(&self, account_id: &str, company_id: &str, epoch: u64) {
        if let Ok(mut map) = self.sibling.sibling_policy_epochs.lock() {
            map.insert((account_id.to_owned(), company_id.to_owned()), epoch);
        }
    }

    /// Clears the live external sibling policy epoch for `(account_id, company_id)`.
    pub fn clear_sibling_policy_epoch(&self, account_id: &str, company_id: &str) {
        if let Ok(mut map) = self.sibling.sibling_policy_epochs.lock() {
            map.remove(&(account_id.to_owned(), company_id.to_owned()));
        }
    }

    /// Registers or updates an active C14 [`DelegatedReadGrant`].
    pub fn upsert_delegated_read_grant(&self, grant: DelegatedReadGrant) {
        let key = (
            grant.account_id.clone(),
            grant.company_id.clone(),
            grant.actor_id.as_str().to_owned(),
            grant.active_role_id.clone(),
        );
        let existing_meta = self
            .sibling
            .grant_metas
            .lock()
            .ok()
            .and_then(|m| m.get(&key).cloned());
        let version_state = build_grant_version_state(&grant, existing_meta.as_ref());
        let scope_key = GrantScopeKey {
            account_id: grant.account_id.clone(),
            company_id: grant.company_id.clone(),
            actor_id: grant.actor_id.as_str().to_owned(),
            active_role_id: grant.active_role_id.clone(),
        };
        if let Ok(mut map) = self.sibling.delegated_read_grants.lock() {
            map.insert(key, grant);
        }
        self.sibling
            .revocation_state
            .upsert_grant(scope_key, version_state);
    }

    /// Registers or updates a C14 [`DelegatedReadGrant`] together with explicit installation and epoch metadata.
    pub fn upsert_delegated_read_grant_with_meta(
        &self,
        grant: DelegatedReadGrant,
        meta: GrantVersionMeta,
    ) {
        let key = (
            grant.account_id.clone(),
            grant.company_id.clone(),
            grant.actor_id.as_str().to_owned(),
            grant.active_role_id.clone(),
        );
        let version_state = build_grant_version_state(&grant, Some(&meta));
        let scope_key = GrantScopeKey {
            account_id: grant.account_id.clone(),
            company_id: grant.company_id.clone(),
            actor_id: grant.actor_id.as_str().to_owned(),
            active_role_id: grant.active_role_id.clone(),
        };
        if let Ok(mut metas) = self.sibling.grant_metas.lock() {
            metas.insert(key.clone(), meta);
        }
        if let Ok(mut map) = self.sibling.delegated_read_grants.lock() {
            map.insert(key, grant);
        }
        self.sibling
            .revocation_state
            .upsert_grant(scope_key, version_state);
    }

    /// Configures the verifier policy for incoming sibling revocation webhooks.
    pub fn configure_sibling_revocation(
        &self,
        policy: RevocationVerifierPolicy,
    ) -> Result<(), ProblemDetails> {
        self.sibling.revocation_state.configure_policy(policy)
    }

    /// Returns a handle to the shared revocation state so multiple replicas share receipts and watermarks.
    #[must_use]
    pub fn share_sibling_revocation_state(&self) -> Arc<SharedRevocationState> {
        Arc::clone(&self.sibling.revocation_state)
    }

    /// Replaces this replica's revocation state handle with a shared cross-replica instance.
    pub fn attach_sibling_revocation_state(&mut self, state: Arc<SharedRevocationState>) {
        self.sibling.revocation_state = state;
    }

    /// Marks or clears revocation delivery uncertainty for an `(account_id, installed_app_id)` scope.
    pub fn set_sibling_revocation_uncertain(
        &self,
        account_id: &str,
        installed_app_id: &str,
        uncertain: bool,
    ) {
        self.sibling
            .revocation_state
            .set_uncertain(account_id, installed_app_id, uncertain);
        if uncertain {
            self.close_sibling_sessions_for_account(account_id);
        }
    }

    /// Returns the number of currently open F1 sibling sessions tracked for `(account_id, company_id, actor_id)`.
    #[must_use]
    pub fn active_sibling_session_count_for(
        &self,
        account_id: &str,
        company_id: &str,
        actor_id: &ActorId,
    ) -> usize {
        self.sibling.active_sessions.lock().map_or(0, |sessions| {
            sessions
                .values()
                .filter(|s| {
                    s.account_id == account_id
                        && s.company_id == company_id
                        && &s.actor_id == actor_id
                })
                .count()
        })
    }

    /// Returns the total number of currently open F1 sibling sessions across all scopes.
    #[must_use]
    pub fn active_sibling_session_count(&self) -> usize {
        self.sibling
            .active_sessions
            .lock()
            .map_or(0, |sessions| sessions.len())
    }

    fn record_active_sibling_session(&self, session: ActiveSiblingSession) {
        if let Ok(mut sessions) = self.sibling.active_sessions.lock() {
            sessions.insert(session.session_id.as_str().to_owned(), session);
        }
    }

    pub(crate) fn close_sibling_sessions_for_scope(
        &self,
        account_id: &str,
        company_id: &str,
        actor_id: Option<&ActorId>,
        session_id: Option<&SessionId>,
    ) -> usize {
        let mut closed_ids = Vec::new();
        if let Ok(mut sessions) = self.sibling.active_sessions.lock() {
            sessions.retain(|sid, sess| {
                let matches_sid = session_id.is_some_and(|target| target.as_str() == sid);
                let matches_scope = sess.account_id == account_id
                    && sess.company_id == company_id
                    && actor_id.is_none_or(|a| &sess.actor_id == a);
                if matches_sid || matches_scope {
                    closed_ids.push(sid.clone());
                    false
                } else {
                    true
                }
            });
        }
        if let Some(sid) = session_id {
            closed_ids.push(sid.as_str().to_owned());
        }
        if !closed_ids.is_empty() {
            self.clear_session_active_personas(&closed_ids);
        }
        closed_ids.len()
    }

    fn close_sibling_sessions_for_account(&self, account_id: &str) {
        let mut closed_ids = Vec::new();
        if let Ok(mut sessions) = self.sibling.active_sessions.lock() {
            sessions.retain(|sid, sess| {
                if sess.account_id == account_id {
                    closed_ids.push(sid.clone());
                    false
                } else {
                    true
                }
            });
        }
        if !closed_ids.is_empty() {
            self.clear_session_active_personas(&closed_ids);
        }
    }

    fn close_all_sibling_sessions(&self) {
        let mut closed_ids = Vec::new();
        if let Ok(mut sessions) = self.sibling.active_sessions.lock() {
            closed_ids.extend(sessions.keys().cloned());
            sessions.clear();
        }
        if !closed_ids.is_empty() {
            self.clear_session_active_personas(&closed_ids);
        }
    }

    /// Closes open F1 sessions for `account_id` whose admitted grant snapshot is covered
    /// by an applied revocation watermark, leaving unrelated accounts and newer-grant sessions open.
    pub(crate) fn close_revoked_sibling_sessions(&self, account_id: &str) -> usize {
        let mut closed_ids = Vec::new();
        if let Ok(mut sessions) = self.sibling.active_sessions.lock() {
            sessions.retain(|sid, sess| {
                if sess.account_id != account_id {
                    return true;
                }
                let scope_key = GrantScopeKey {
                    account_id: sess.account_id.clone(),
                    company_id: sess.company_id.clone(),
                    actor_id: sess.actor_id.as_str().to_owned(),
                    active_role_id: sess.active_role_id.clone(),
                };
                if self
                    .sibling
                    .revocation_state
                    .check_grant_allowed(&scope_key, &sess.admitted_grant)
                    .is_err()
                {
                    closed_ids.push(sid.clone());
                    false
                } else {
                    true
                }
            });
        }
        if !closed_ids.is_empty() {
            self.clear_session_active_personas(&closed_ids);
        }
        closed_ids.len()
    }

    /// Immediately revokes an active C14 [`DelegatedReadGrant`] without deleting company links.
    pub fn revoke_delegated_read_grant(
        &self,
        account_id: &str,
        company_id: &str,
        actor_id: &ActorId,
        active_role_id: &str,
    ) {
        self.close_sibling_sessions_for_scope(account_id, company_id, Some(actor_id), None);
        let key = (
            account_id.to_owned(),
            company_id.to_owned(),
            actor_id.as_str().to_owned(),
            active_role_id.to_owned(),
        );
        let updated = if let Ok(mut map) = self.sibling.delegated_read_grants.lock() {
            if let Some(grant) = map.get_mut(&key) {
                grant.revoked = true;
                Some(grant.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(grant) = updated {
            let existing_meta = self
                .sibling
                .grant_metas
                .lock()
                .ok()
                .and_then(|m| m.get(&key).cloned());
            let version_state = build_grant_version_state(&grant, existing_meta.as_ref());
            self.sibling.revocation_state.upsert_grant(
                GrantScopeKey {
                    account_id: grant.account_id,
                    company_id: grant.company_id,
                    actor_id: grant.actor_id.as_str().to_owned(),
                    active_role_id: grant.active_role_id,
                },
                version_state,
            );
        }
    }

    /// Adds or replaces a verifying key in the live sibling key ring (and clears any prior revocation for `kid`).
    pub fn rotate_sibling_verifying_key(&self, kid: impl Into<String>, key: VerifyingKey) {
        let kid = kid.into();
        if let Ok(mut revoked) = self.sibling.revoked_key_ids.lock() {
            revoked.remove(&kid);
        }
        if let Ok(mut keys) = self.sibling.dynamic_verifying_keys.lock() {
            keys.insert(kid, key);
        }
    }

    /// Revokes a sibling verifying key ID (`kid`) so tokens signed by it fail closed with `401`.
    pub fn revoke_sibling_verifying_key(&self, kid: &str) {
        if let Ok(mut revoked) = self.sibling.revoked_key_ids.lock() {
            revoked.insert(kid.to_owned());
        }
    }

    pub(crate) fn effective_sibling_verifying_keys(&self) -> HashMap<String, VerifyingKey> {
        let mut keys = self.sibling_verifying_keys.clone();
        if let Ok(dynamic) = self.sibling.dynamic_verifying_keys.lock() {
            for (kid, key) in dynamic.iter() {
                keys.insert(kid.clone(), *key);
            }
        }
        if let Ok(revoked) = self.sibling.revoked_key_ids.lock() {
            for kid in revoked.iter() {
                keys.remove(kid);
            }
        }
        keys
    }

    fn check_live_delegated_read_state(
        &self,
        scope: &Placement,
        actor: &ActorId,
        launch: &VerifiedLaunch,
        now_secs: i64,
    ) -> Result<Option<(GrantVersionState, i64)>, ProblemDetails> {
        let c = launch.claims();
        let expected_c = self
            .sibling
            .sibling_policy_epochs
            .lock()
            .map_err(|_| unavailable("sibling policy epoch lock poisoned"))?
            .get(&(scope.account_id.clone(), scope.company_id.clone()))
            .copied();
        let Some(binding) = launch.request_binding() else {
            if self.sibling.f1_require_binding.load(Ordering::Acquire) {
                return Err(denied());
            }
            if let Some(expected_c) = expected_c {
                if expected_c == 0 {
                    return Err(unavailable("unknown sibling policy epoch"));
                }
                launch.check_sibling_epoch(expected_c)?;
            }
            return Ok(None);
        };
        if !self.sibling.f1_read_enabled.load(Ordering::Acquire) {
            return Err(unavailable("delegated read profile is disabled"));
        }
        if !self.sibling.resolver_available.load(Ordering::Acquire) {
            return Err(unavailable("sibling resolver unavailable"));
        }
        let Some(expected_c) = expected_c.filter(|&e| e > 0) else {
            return Err(unavailable("unknown sibling policy epoch"));
        };
        launch.check_sibling_epoch(expected_c)?;
        let key = (
            scope.account_id.clone(),
            scope.company_id.clone(),
            actor.as_str().to_owned(),
            c.active_role_id.clone(),
        );
        let grant = self
            .sibling
            .delegated_read_grants
            .lock()
            .map_err(|_| unavailable("delegated read grant lock poisoned"))?
            .get(&key)
            .cloned()
            .ok_or_else(denied)?;
        let meta = self
            .sibling
            .grant_metas
            .lock()
            .map_err(|_| unavailable("delegated read grant meta lock poisoned"))?
            .get(&key)
            .cloned();
        validate_grant_against_binding(binding, &grant, launch, now_secs)?;
        let scope_key = GrantScopeKey {
            account_id: scope.account_id.clone(),
            company_id: scope.company_id.clone(),
            actor_id: actor.as_str().to_owned(),
            active_role_id: c.active_role_id.clone(),
        };
        let version_state = build_grant_version_state(&grant, meta.as_ref());
        self.sibling
            .revocation_state
            .check_grant_allowed(&scope_key, &version_state)?;
        Ok(Some((version_state, grant.expires_at_secs)))
    }

    /// Re-verifies live `c4`, `p7`, `staff`, `grant`, C15 binding, `T`, role/ability, revocation ledger,
    /// and optional existing seat lease right before delivering a C16 F1 response (`C36c`, `Z281`, `Z282`).
    ///
    /// On any drift, expiry, revocation, or unknown state, closes the disputed sibling session(s)
    /// for this scope while leaving unrelated accounts untouched.
    pub(crate) async fn reverify_f1_delivery(
        &self,
        ctx: &TenantCtx,
        f1: &crate::middleware::authentication::wire::VerifiedF1Read,
        seat_grant: Option<&aifina_ports::licensing::seat_lease::SeatLeaseGrant>,
    ) -> Result<(), ProblemDetails> {
        let now_secs = self
            .clock_override_epoch_secs()
            .unwrap_or_else(|| jiff::Timestamp::now().as_second());
        let outcome = self
            .reverify_f1_delivery_inner(ctx, f1, seat_grant, now_secs)
            .await;
        if let Err(ref prob) = outcome {
            let scope_ids = self.sibling.placements.iter().find_map(|p| {
                (p.tenant_id == ctx.tenant_id
                    && p.org_id == ctx.org_id
                    && p.account_id == f1.account_id
                    && p.company_id == f1.company_id)
                    .then(|| (p.account_id.clone(), p.company_id.clone()))
            });
            let (acc, comp) =
                scope_ids.unwrap_or_else(|| (f1.account_id.clone(), f1.company_id.clone()));
            self.close_sibling_sessions_for_scope(
                &acc,
                &comp,
                Some(&ctx.actor_id),
                Some(&ctx.session_id),
            );
            tracing::warn!(
                correlation_id = %ctx.correlation_id,
                org_id = %ctx.org_id,
                actor_id = %ctx.actor_id,
                operation = f1.operation,
                status = prob.status,
                code = %prob.code,
                "F1 delegated read delivery re-verification refused; disputed session closed"
            );
        }
        outcome
    }

    async fn reverify_f1_delivery_inner(
        &self,
        ctx: &TenantCtx,
        f1: &crate::middleware::authentication::wire::VerifiedF1Read,
        seat_grant: Option<&aifina_ports::licensing::seat_lease::SeatLeaseGrant>,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        if !self.sibling.f1_read_enabled.load(Ordering::Acquire) {
            return Err(unavailable("delegated read profile is disabled"));
        }
        if !self.sibling.resolver_available.load(Ordering::Acquire) {
            return Err(unavailable("sibling resolver unavailable"));
        }
        if let Some(sg) = seat_grant
            && now_secs >= sg.expires_at_secs
        {
            return Err(denied().with_hint("Existing seat lease expired before F1 delivery."));
        }
        let active_session = self
            .sibling
            .active_sessions
            .lock()
            .map_err(|_| unavailable("active sibling sessions lock poisoned"))?
            .get(ctx.session_id.as_str())
            .cloned();
        let Some(active_session) = active_session else {
            let key = (
                f1.account_id.clone(),
                f1.company_id.clone(),
                ctx.actor_id.as_str().to_owned(),
                f1.active_role_id.clone(),
            );
            let meta = self
                .sibling
                .grant_metas
                .lock()
                .ok()
                .and_then(|m| m.get(&key).cloned());
            let scope_key = GrantScopeKey {
                account_id: f1.account_id.clone(),
                company_id: f1.company_id.clone(),
                actor_id: ctx.actor_id.as_str().to_owned(),
                active_role_id: f1.active_role_id.clone(),
            };
            let probe = GrantVersionState {
                installed_app_id: meta.map(|m| m.installed_app_id).unwrap_or_default(),
                external_actor_user_id: None,
                mapping_version: f1.binding.mapping_version,
                assignment_epoch: f1.binding.assignment_epoch,
                seat_allocation_id: f1.binding.seat_allocation_id.clone(),
                seat_epoch: f1.binding.seat_epoch,
                role_epoch: 1,
                app_grant_epoch: 1,
                rev_epoch: 1,
                sibling_policy_epoch: f1.sibling_policy_epoch,
                aifina_policy_epoch: Some(f1.aifina_policy_epoch),
                revoked: false,
            };
            if let Err(prob) = self
                .sibling
                .revocation_state
                .check_grant_allowed(&scope_key, &probe)
                && prob.status == 503
            {
                return Err(prob);
            }
            return Err(denied());
        };
        if active_session.actor_id != ctx.actor_id
            || active_session.active_role_id != f1.active_role_id
            || now_secs >= active_session.expires_at_secs
        {
            return Err(denied());
        }
        let mut scopes = self.sibling.placements.iter().filter(|p| {
            p.tenant_id == ctx.tenant_id
                && p.org_id == ctx.org_id
                && p.account_id == active_session.account_id
                && p.company_id == active_session.company_id
        });
        let scope = scopes.next().ok_or_else(denied)?;
        if scopes.next().is_some() {
            return Err(denied());
        }
        let mut principals = scope.principals.iter().filter(|p| {
            p.actor_id == ctx.actor_id
                && p.actor_kind == ctx.actor_kind
                && p.role == f1.active_role_id
        });
        let principal = principals.next().ok_or_else(denied)?;
        if principals.next().is_some() {
            return Err(denied());
        }
        let cp = self.placement_router.as_deref().and_then(|r| r.cp_pool());
        let (staff_gen, staff_epoch) = self.resolve_live_staff_epoch(&ctx.actor_id, cp).await?;
        if staff_gen > 1
            || staff_epoch != f1.admitted_staff_epoch
            || staff_epoch != principal.staff_epoch
        {
            return Err(denied());
        }
        let (persona, live_read_sensitive) = self.authz.resolve_session_persona_rights(
            &scope.org_id,
            ctx.actor_id.as_str(),
            ctx.actor_kind,
            ctx.session_id.as_str(),
            &principal.persona,
            now_secs,
        )?;
        if persona.as_str() != ctx.active_role_id || (ctx.read_sensitive && !live_read_sensitive) {
            return Err(denied());
        }
        let mut scope_probe_ctx = ctx.clone();
        scope_probe_ctx.visible_direction_ids = String::new();
        let live_direction_scope = self
            .authz
            .compile_snapshot_for_ctx(&scope_probe_ctx, now_secs)?
            .direction_scope
            .join(",");
        if live_direction_scope != ctx.visible_direction_ids {
            return Err(denied());
        }
        if self
            .authz
            .evaluate_and_record_trace(ctx, "doc.primary.read", &Default::default(), now_secs)?
            .1
            .is_some()
        {
            return Err(denied());
        }
        if f1.operation == "deals.settlement.history_v2"
            && !crate::routes::sibling_deals::settlement_v2::has_history_read_ability(
                self, ctx, now_secs,
            )?
        {
            return Err(crate::routes::sibling_deals::settlement_v2::forbidden_history_access());
        }
        let expected_c = self
            .sibling
            .sibling_policy_epochs
            .lock()
            .map_err(|_| unavailable("sibling policy epoch lock poisoned"))?
            .get(&(scope.account_id.clone(), scope.company_id.clone()))
            .copied()
            .filter(|&e| e > 0)
            .ok_or_else(|| unavailable("unknown sibling policy epoch"))?;
        if f1.sibling_policy_epoch != expected_c {
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "sibling_policy_epoch changed before response delivery",
            )
            .with_status(409));
        }
        let key = (
            scope.account_id.clone(),
            scope.company_id.clone(),
            ctx.actor_id.as_str().to_owned(),
            f1.active_role_id.clone(),
        );
        let grant = self
            .sibling
            .delegated_read_grants
            .lock()
            .map_err(|_| unavailable("delegated read grant lock poisoned"))?
            .get(&key)
            .cloned()
            .ok_or_else(denied)?;
        if grant.sibling_policy_epoch == 0 {
            return Err(unavailable("unknown sibling policy epoch"));
        }
        if grant.revoked || now_secs >= grant.expires_at_secs {
            return Err(denied());
        }
        if f1.sibling_policy_epoch != grant.sibling_policy_epoch {
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "grant sibling_policy_epoch changed before response delivery",
            )
            .with_status(409));
        }
        if f1.binding.mapping_version != grant.mapping_version
            || f1.binding.assignment_epoch != grant.assignment_epoch
            || f1.binding.seat_allocation_id != grant.seat_allocation_id
            || f1.binding.seat_epoch != grant.seat_epoch
        {
            return Err(denied());
        }
        let meta = self
            .sibling
            .grant_metas
            .lock()
            .map_err(|_| unavailable("delegated read grant meta lock poisoned"))?
            .get(&key)
            .cloned();
        let scope_key = GrantScopeKey {
            account_id: scope.account_id.clone(),
            company_id: scope.company_id.clone(),
            actor_id: ctx.actor_id.as_str().to_owned(),
            active_role_id: f1.active_role_id.clone(),
        };
        let current_version_state = build_grant_version_state(&grant, meta.as_ref());
        if active_session.admitted_grant.installed_app_id != current_version_state.installed_app_id
            || active_session.admitted_grant.role_epoch != current_version_state.role_epoch
            || active_session.admitted_grant.app_grant_epoch
                != current_version_state.app_grant_epoch
            || active_session.admitted_grant.rev_epoch != current_version_state.rev_epoch
        {
            return Err(denied());
        }
        self.sibling
            .revocation_state
            .check_grant_allowed(&scope_key, &active_session.admitted_grant)?;
        self.sibling
            .revocation_state
            .check_grant_allowed(&scope_key, &current_version_state)?;
        let (policy_gen, policy_epoch) = self
            .resolve_live_policy_epoch(&scope.org_id, cp, true)
            .await?;
        if policy_gen > 1 || policy_epoch != f1.aifina_policy_epoch {
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "aifina_policy_epoch changed before response delivery",
            )
            .with_status(409));
        }
        Ok(())
    }

    async fn resolve_live_policy_epoch(
        &self,
        org_id: &aifina_core::OrgId,
        cp: Option<&aifina_store_pg::PgPool>,
        require_known: bool,
    ) -> Result<(u64, u64), ProblemDetails> {
        let local = self.explicit_policy_epoch(org_id);
        if require_known && local == Some(0) {
            return Err(unavailable("unknown local policy epoch"));
        }
        if let Some(cp) = cp {
            let cp_pair = aifina_store_pg::cp_get_auth_epoch(cp, "policy", org_id.as_str())
                .await
                .map_err(unavailable)?;
            self.auth_epochs
                .observe_epoch("policy", org_id.as_str(), cp_pair);
            if require_known && local.is_none() && cp_pair == aifina_store_pg::EpochPair::default()
            {
                return Err(unavailable("unknown local policy epoch"));
            }
            let effective = local.unwrap_or(1).max(cp_pair.counter);
            return Ok((cp_pair.generation, effective));
        }
        match local {
            Some(v) if v > 0 => Ok((1, v)),
            None if !require_known => Ok((1, 1)),
            _ => Err(unavailable("unknown local policy epoch")),
        }
    }

    async fn resolve_live_staff_epoch(
        &self,
        actor_id: &ActorId,
        cp: Option<&aifina_store_pg::PgPool>,
    ) -> Result<(u64, u64), ProblemDetails> {
        let local = self.current_staff_epoch(actor_id);
        if let Some(cp) = cp {
            let cp_pair = aifina_store_pg::cp_get_auth_epoch(cp, "staff", actor_id.as_str())
                .await
                .map_err(unavailable)?;
            self.auth_epochs
                .observe_epoch("staff", actor_id.as_str(), cp_pair);
            return Ok((cp_pair.generation, local.max(cp_pair.counter)));
        }
        Ok((1, local))
    }
}

fn build_grant_version_state(
    grant: &DelegatedReadGrant,
    meta: Option<&GrantVersionMeta>,
) -> GrantVersionState {
    GrantVersionState {
        installed_app_id: meta.map(|m| m.installed_app_id.clone()).unwrap_or_default(),
        external_actor_user_id: meta.and_then(|m| m.external_actor_user_id.clone()),
        mapping_version: grant.mapping_version,
        assignment_epoch: grant.assignment_epoch,
        seat_allocation_id: grant.seat_allocation_id.clone(),
        seat_epoch: grant.seat_epoch,
        role_epoch: meta.map_or(1, |m| m.role_epoch),
        app_grant_epoch: meta.map_or(1, |m| m.app_grant_epoch),
        rev_epoch: meta.map_or(1, |m| m.rev_epoch),
        sibling_policy_epoch: grant.sibling_policy_epoch,
        aifina_policy_epoch: meta.and_then(|m| m.aifina_policy_epoch),
        revoked: grant.revoked,
    }
}

fn validate_grant_against_binding(
    binding: &DelegatedReadBinding,
    grant: &DelegatedReadGrant,
    launch: &VerifiedLaunch,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    if grant.sibling_policy_epoch == 0 {
        return Err(unavailable("unknown sibling policy epoch"));
    }
    if grant.revoked || now_secs >= grant.expires_at_secs {
        return Err(denied());
    }
    launch.check_sibling_epoch(grant.sibling_policy_epoch)?;
    if binding.mapping_version != grant.mapping_version
        || binding.assignment_epoch != grant.assignment_epoch
        || binding.seat_allocation_id != grant.seat_allocation_id
        || binding.seat_epoch != grant.seat_epoch
    {
        return Err(denied());
    }
    Ok(())
}

fn validate(placements: &[Placement]) -> Result<(), ProblemDetails> {
    let mut pairs = HashSet::new();
    if placements.is_empty() {
        return Err(unavailable("missing sibling placement"));
    }
    for scope in placements {
        aifina_org::ExternalSystemCode::parse(&scope.external_system).map_err(unavailable)?;
        uuid_v7(&scope.account_id).map_err(unavailable)?;
        uuid_v7(&scope.company_id).map_err(unavailable)?;
        if !pairs.insert((&scope.account_id, &scope.company_id)) {
            return Err(unavailable("ambiguous sibling placement"));
        }
    }
    Ok(())
}

impl SiblingAdmission for ApiState {
    async fn admit(
        &self,
        launch: VerifiedLaunch,
        now_ms: i64,
        correlation_id: CommandReceiptId,
    ) -> Result<(TenantCtx, aifina_bridges::sibling::saga::Subject), ProblemDetails> {
        let c = launch.claims();
        let mut scopes = self
            .sibling
            .placements
            .iter()
            .filter(|p| match launch.identity() {
                Identity::External => p.account_id == c.account_id && p.company_id == c.company_id,
                Identity::Local(tenant, org, _) => &p.tenant_id == tenant && &p.org_id == org,
            });
        let scope = scopes.next().ok_or_else(denied)?;
        if scopes.next().is_some() {
            return Err(denied());
        }
        let is_f1 = launch.request_binding().is_some();
        if is_f1 {
            if !self.sibling.f1_read_enabled.load(Ordering::Acquire) {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    None,
                    None,
                );
                return Err(unavailable("delegated read profile is disabled"));
            }
            if !self.sibling.resolver_available.load(Ordering::Acquire) {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    None,
                    None,
                );
                return Err(unavailable("sibling resolver unavailable"));
            }
        } else if self.sibling.f1_require_binding.load(Ordering::Acquire) {
            return Err(denied());
        }
        let router = self.placement_router.as_deref();
        let local = self.sibling.sqlite.as_deref();
        let actor_res = if let Some(router) = router {
            pg::resolve(router, scope, &launch, now_ms).await
        } else if let Some(host) = local {
            sqlite::resolve(host, scope, &launch, now_ms).await
        } else {
            Err(unavailable("missing sibling store"))
        };
        let actor = match actor_res {
            Ok(actor) => actor,
            Err(prob) => {
                if is_f1 {
                    self.close_sibling_sessions_for_scope(
                        &scope.account_id,
                        &scope.company_id,
                        None,
                        None,
                    );
                }
                return Err(prob);
            }
        };
        let mut principals = scope.principals.iter().filter(|p| {
            p.actor_id == actor && p.actor_kind == launch.actor_kind() && p.role == c.active_role_id
        });
        let Some(grant) = principals.next() else {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    None,
                );
            }
            return Err(denied());
        };
        let cp = router.and_then(|r| r.cp_pool());
        let (staff_gen, staff_epoch) = match self.resolve_live_staff_epoch(&actor, cp).await {
            Ok(pair) => pair,
            Err(prob) => {
                if is_f1 {
                    self.close_sibling_sessions_for_scope(
                        &scope.account_id,
                        &scope.company_id,
                        Some(&actor),
                        None,
                    );
                }
                return Err(prob);
            }
        };
        if principals.next().is_some() || staff_gen > 1 || staff_epoch != grant.staff_epoch {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    None,
                );
            }
            return Err(denied());
        }
        let session_id = SessionId::generate();
        let now_secs = now_ms.div_euclid(1000);
        let (persona, read_sensitive) = match self.authz.resolve_session_persona_rights(
            &scope.org_id,
            actor.as_str(),
            launch.actor_kind(),
            session_id.as_str(),
            &grant.persona,
            now_secs,
        ) {
            Ok(res) => res,
            Err(prob) => {
                if is_f1 {
                    self.close_sibling_sessions_for_scope(
                        &scope.account_id,
                        &scope.company_id,
                        Some(&actor),
                        Some(&session_id),
                    );
                }
                return Err(prob);
            }
        };
        if let Err(prob) = self.check_live_delegated_read_state(scope, &actor, &launch, now_secs) {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    Some(&session_id),
                );
            }
            return Err(prob);
        }
        let (policy_gen, policy_epoch) = match self
            .resolve_live_policy_epoch(&scope.org_id, cp, is_f1)
            .await
        {
            Ok(pair) => pair,
            Err(prob) => {
                if is_f1 {
                    self.close_sibling_sessions_for_scope(
                        &scope.account_id,
                        &scope.company_id,
                        Some(&actor),
                        Some(&session_id),
                    );
                }
                return Err(prob);
            }
        };
        if policy_gen > 1 {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    Some(&session_id),
                );
            }
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "policy epoch generation changed",
            )
            .with_status(409));
        }
        if let Err(prob) = launch.check_epoch(policy_epoch) {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    Some(&session_id),
                );
            }
            return Err(prob);
        }
        let claim = Claim {
            jti: &c.jti,
            sibling_policy_epoch: c.sibling_policy_epoch,
            correlation_id: &correlation_id,
        };
        let claim_res = if let Some(cp) = cp {
            pg::claim(cp, &claim, now_ms).await
        } else if let Some(host) = local {
            sqlite::claim(host, &claim, now_ms).await
        } else {
            Err(unavailable("missing sibling replay store"))
        };
        if let Err(prob) = claim_res {
            if is_f1 && prob.status == 503 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    Some(&session_id),
                );
            }
            return Err(prob);
        }
        // Re-verify live staff, policy, and delegated-read grant state after async replay claim so no stale TenantCtx escapes.
        let (post_staff_gen, post_staff_epoch) =
            match self.resolve_live_staff_epoch(&actor, cp).await {
                Ok(pair) => pair,
                Err(prob) => {
                    if is_f1 {
                        self.close_sibling_sessions_for_scope(
                            &scope.account_id,
                            &scope.company_id,
                            Some(&actor),
                            Some(&session_id),
                        );
                    }
                    return Err(prob);
                }
            };
        if post_staff_gen != staff_gen || post_staff_epoch != staff_epoch {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    Some(&session_id),
                );
            }
            return Err(denied());
        }
        let post_now_secs = self
            .clock_override_epoch_secs()
            .unwrap_or_else(|| jiff::Timestamp::now().as_second());
        let admitted_snapshot =
            match self.check_live_delegated_read_state(scope, &actor, &launch, post_now_secs) {
                Ok(snap) => snap,
                Err(prob) => {
                    if is_f1 {
                        self.close_sibling_sessions_for_scope(
                            &scope.account_id,
                            &scope.company_id,
                            Some(&actor),
                            Some(&session_id),
                        );
                    }
                    return Err(prob);
                }
            };
        let (post_policy_gen, post_policy_epoch) = match self
            .resolve_live_policy_epoch(&scope.org_id, cp, is_f1)
            .await
        {
            Ok(pair) => pair,
            Err(prob) => {
                if is_f1 {
                    self.close_sibling_sessions_for_scope(
                        &scope.account_id,
                        &scope.company_id,
                        Some(&actor),
                        Some(&session_id),
                    );
                }
                return Err(prob);
            }
        };
        if post_policy_gen != policy_gen || post_policy_epoch != policy_epoch {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    Some(&session_id),
                );
            }
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "policy epoch changed during sibling admission",
            )
            .with_status(409));
        }
        if let Err(prob) = launch.check_epoch(post_policy_epoch) {
            if is_f1 {
                self.close_sibling_sessions_for_scope(
                    &scope.account_id,
                    &scope.company_id,
                    Some(&actor),
                    Some(&session_id),
                );
            }
            return Err(prob);
        }
        if let Some((admitted_grant, expires_at_secs)) = admitted_snapshot {
            self.record_active_sibling_session(ActiveSiblingSession {
                session_id: session_id.clone(),
                account_id: scope.account_id.clone(),
                company_id: scope.company_id.clone(),
                actor_id: actor.clone(),
                active_role_id: c.active_role_id.clone(),
                sibling_policy_epoch: c.sibling_policy_epoch,
                aifina_policy_epoch: post_policy_epoch,
                admitted_grant,
                expires_at_secs,
            });
        }
        tracing::info!(%correlation_id, sibling_policy_epoch=c.sibling_policy_epoch, policy_epoch, org_id=%scope.org_id, actor_id=%actor,"Sibling launch admitted");
        Ok((
            TenantCtx {
                tenant_id: scope.tenant_id.clone(),
                org_id: scope.org_id.clone(),
                actor_id: actor,
                actor_kind: launch.actor_kind(),
                session_id,
                active_role_id: persona.as_str().into(),
                policy_epoch,
                staff_epoch,
                correlation_id,
                visible_direction_ids: String::new(),
                read_sensitive,
                operational_unit_id: None,
                scope_attrs: Default::default(),
            },
            aifina_bridges::sibling::saga::Subject::admitted(&launch, scope),
        ))
    }
}

/// Adapts standalone `LocalDeals` SQLite F1 read projections into the `SemanticQuery` port.
struct SiblingSqliteSemanticQuery {
    host: Arc<SqliteLifecycleHost>,
    clock: Arc<std::sync::atomic::AtomicI64>,
    inner: Arc<dyn aifina_ports::SemanticQuery>,
}

impl aifina_ports::SemanticQuery for SiblingSqliteSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: aifina_ports::QueryRequest,
    ) -> aifina_ports::BoxFuture<'a, Result<aifina_ports::QueryPage, ProblemDetails>> {
        if query.view_key == crate::routes::sibling_deals::attempt::ATTEMPT_STATUS_VIEW {
            let host = self.host.clone();
            return Box::pin(async move {
                crate::routes::sibling_deals::attempt::read_sqlite_attempt(
                    host.as_ref(),
                    ctx,
                    &query.filters,
                )
                .await
            });
        }
        if matches!(
            query.view_key.as_str(),
            aifina_bridges::sibling::deal::GRID_WINDOW_VIEW
                | aifina_bridges::sibling::deal::FORM_PREVIEW_VIEW
        ) {
            let now_secs = {
                let v = self.clock.load(Ordering::Acquire);
                if v >= 0 {
                    v
                } else {
                    jiff::Timestamp::now().as_second()
                }
            };
            let host = self.host.clone();
            return Box::pin(async move {
                aifina_ports::SemanticQuery::execute(
                    &aifina_store_sqlite::adapters::sibling::deals::LocalDeals(
                        host.as_ref(),
                        now_secs.saturating_mul(1000),
                    ),
                    ctx,
                    query,
                )
                .await
            });
        }
        self.inner.execute(ctx, query)
    }
}
