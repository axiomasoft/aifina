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
    pub(crate) revocation_state: Arc<SharedRevocationState>,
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
            revocation_state: Arc::new(SharedRevocationState::default()),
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

    /// Enables or disables the F1 delegated-read profile (`false` by default for safe rollback).
    pub fn set_f1_delegated_read_enabled(&self, enabled: bool) {
        self.sibling
            .f1_read_enabled
            .store(enabled, Ordering::Release);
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
    }

    /// Immediately revokes an active C14 [`DelegatedReadGrant`] without deleting company links.
    pub fn revoke_delegated_read_grant(
        &self,
        account_id: &str,
        company_id: &str,
        actor_id: &ActorId,
        active_role_id: &str,
    ) {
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
    ) -> Result<(), ProblemDetails> {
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
            return Ok(());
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
            .check_grant_allowed(&scope_key, &version_state)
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
        if launch.request_binding().is_some() {
            if !self.sibling.f1_read_enabled.load(Ordering::Acquire) {
                return Err(unavailable("delegated read profile is disabled"));
            }
            if !self.sibling.resolver_available.load(Ordering::Acquire) {
                return Err(unavailable("sibling resolver unavailable"));
            }
        } else if self.sibling.f1_require_binding.load(Ordering::Acquire) {
            return Err(denied());
        }
        let router = self.placement_router.as_deref();
        let local = self.sibling.sqlite.as_deref();
        let actor = if let Some(router) = router {
            pg::resolve(router, scope, &launch, now_ms).await?
        } else if let Some(host) = local {
            sqlite::resolve(host, scope, &launch, now_ms).await?
        } else {
            return Err(unavailable("missing sibling store"));
        };
        let mut principals = scope.principals.iter().filter(|p| {
            p.actor_id == actor && p.actor_kind == launch.actor_kind() && p.role == c.active_role_id
        });
        let grant = principals.next().ok_or_else(denied)?;
        let cp = router.and_then(|r| r.cp_pool());
        let (staff_gen, staff_epoch) = self.resolve_live_staff_epoch(&actor, cp).await?;
        if principals.next().is_some() || staff_gen > 1 || staff_epoch != grant.staff_epoch {
            return Err(denied());
        }
        let session_id = SessionId::generate();
        let now_secs = now_ms.div_euclid(1000);
        let (persona, read_sensitive) = self.authz.resolve_session_persona_rights(
            &scope.org_id,
            actor.as_str(),
            launch.actor_kind(),
            session_id.as_str(),
            &grant.persona,
            now_secs,
        )?;
        let is_f1 = launch.request_binding().is_some();
        self.check_live_delegated_read_state(scope, &actor, &launch, now_secs)?;
        let (policy_gen, policy_epoch) = self
            .resolve_live_policy_epoch(&scope.org_id, cp, is_f1)
            .await?;
        if policy_gen > 1 {
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "policy epoch generation changed",
            )
            .with_status(409));
        }
        launch.check_epoch(policy_epoch)?;
        let claim = Claim {
            jti: &c.jti,
            sibling_policy_epoch: c.sibling_policy_epoch,
            correlation_id: &correlation_id,
        };
        if let Some(cp) = cp {
            pg::claim(cp, &claim, now_ms).await?;
        } else if let Some(host) = local {
            sqlite::claim(host, &claim, now_ms).await?;
        } else {
            return Err(unavailable("missing sibling replay store"));
        }
        // Re-verify live staff, policy, and delegated-read grant state after async replay claim so no stale TenantCtx escapes.
        let (post_staff_gen, post_staff_epoch) = self.resolve_live_staff_epoch(&actor, cp).await?;
        if post_staff_gen != staff_gen || post_staff_epoch != staff_epoch {
            return Err(denied());
        }
        let post_now_secs = self
            .clock_override_epoch_secs()
            .unwrap_or_else(|| jiff::Timestamp::now().as_second());
        self.check_live_delegated_read_state(scope, &actor, &launch, post_now_secs)?;
        let (post_policy_gen, post_policy_epoch) = self
            .resolve_live_policy_epoch(&scope.org_id, cp, is_f1)
            .await?;
        if post_policy_gen != policy_gen || post_policy_epoch != policy_epoch {
            return Err(ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "policy epoch changed during sibling admission",
            )
            .with_status(409));
        }
        launch.check_epoch(post_policy_epoch)?;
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
