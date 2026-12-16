use super::{ApiState, AuthorityDrDepsTuple};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_org::pii_vault::PiiVaultError;
use aifina_store_pg::{
    AuthorityDrContext, ExternalAuthorityAnchor, ExternalEffectGatewayPort, PgPiiVaultStore,
    ResumableCasStore, RuntimeAuthorityGuard, RuntimeAuthorityTokenV1,
};
use ed25519_dalek::VerifyingKey;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Default)]
pub(super) struct BootAuthority {
    verified: HashMap<String, HashMap<i64, HashSet<String>>>,
    fences: HashMap<String, String>,
}

impl BootAuthority {
    pub(super) fn is_verified(&self, org_id: &str, pod_id: &str, epoch: i64) -> bool {
        self.verified
            .get(org_id)
            .and_then(|epochs| epochs.get(&epoch))
            .is_some_and(|pods| pods.contains(pod_id))
    }

    fn mark_verified(&mut self, org_id: &str, pod_id: &str, epoch: i64) {
        self.verified
            .entry(org_id.to_owned())
            .or_default()
            .entry(epoch)
            .or_default()
            .insert(pod_id.to_owned());
    }
}

impl ApiState {
    /// Enables or disables mandatory fail-closed authority boot admission on mutating requests.
    pub fn enable_authority_enforcement(&self, enabled: bool) {
        self.authority_enforcement_enabled
            .store(enabled, Ordering::Release);
    }

    /// Returns whether mandatory authority boot admission enforcement is active.
    #[must_use]
    pub fn is_authority_enforcement_enabled(&self) -> bool {
        self.authority_enforcement_enabled.load(Ordering::Acquire)
    }

    /// Marks `(org_id, pod_id, placement_epoch)` as having passed external-anchor boot authority
    /// admission (or signed DR promotion). Scoped strictly to pod and placement epoch so any move
    /// to another pod or epoch requires fresh external-anchor verification.
    pub fn mark_org_boot_verified(&self, org_id: &str, pod_id: &str, placement_epoch: i64) {
        if let Ok(mut g) = self.boot_authority.lock()
            && !g.fences.contains_key(org_id)
        {
            g.mark_verified(org_id, pod_id, placement_epoch);
        }
    }

    /// Returns whether `(org_id, pod_id, placement_epoch)` has passed boot authority admission.
    #[must_use]
    pub fn is_org_boot_verified(&self, org_id: &str, pod_id: &str, placement_epoch: i64) -> bool {
        self.boot_authority
            .lock()
            .is_ok_and(|g| g.is_verified(org_id, pod_id, placement_epoch))
    }

    /// Configures an external authority anchor for boot admission verification.
    pub fn configure_authority_anchor(
        &self,
        anchor: Arc<dyn ExternalAuthorityAnchor>,
        trusted_keys: BTreeMap<String, VerifyingKey>,
    ) {
        if let Ok(mut g) = self.authority_anchor.lock() {
            *g = Some(anchor);
        }
        if let Ok(mut k) = self.authority_trusted_keys.lock() {
            *k = trusted_keys;
        }
        self.enable_authority_enforcement(true);
    }

    /// Overrides `cas_store` root directory for isolated test/server runs.
    pub fn set_cas_store(&mut self, store: Arc<ResumableCasStore>) {
        self.cas_store = store;
    }

    /// Configures external authority anchor, effect gateway, owner recovery pubkey, and privileged
    /// DR authority pool for boot admission & `CommandBus`-routed DR failover.
    pub fn configure_authority_guard(
        &self,
        anchor: Arc<dyn ExternalAuthorityAnchor>,
        gateway: Arc<dyn ExternalEffectGatewayPort>,
        owner_recovery_pubkey: VerifyingKey,
        trusted_keys: BTreeMap<String, VerifyingKey>,
    ) {
        if let Ok(mut g) = self.authority_anchor.lock() {
            *g = Some(Arc::clone(&anchor));
        }
        if let Ok(mut g) = self.authority_dr_deps.lock() {
            *g = Some((
                Arc::clone(&anchor),
                Arc::clone(&gateway),
                owner_recovery_pubkey,
            ));
        }
        if let Ok(mut k) = self.authority_trusted_keys.lock() {
            *k = trusted_keys;
        }
        if let Some(router) = &self.placement_router {
            router.configure_authority_dr(AuthorityDrContext {
                anchor,
                gateway,
                owner_recovery_pubkey,
                authority_pool: None,
            });
        }
        self.enable_authority_enforcement(true);
    }

    #[allow(dead_code)]
    pub(crate) fn authority_dr_deps(&self) -> Option<AuthorityDrDepsTuple> {
        self.authority_dr_deps.lock().ok().and_then(|g| g.clone())
    }

    fn authority_anchor(&self) -> Option<Arc<dyn ExternalAuthorityAnchor>> {
        self.authority_anchor.lock().ok().and_then(|g| g.clone())
    }

    /// Marks `org_id` as authority-fenced so ordinary HTTP mutations return `423 aifina.sys.fenced_reconciliation`.
    pub fn mark_org_authority_fenced(&self, org_id: &str, reason: &str) {
        let mut state = self
            .boot_authority
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.verified.remove(org_id);
        state.fences.insert(org_id.to_owned(), reason.to_owned());
    }

    /// Clears the reconciliation fence for this organization.
    pub fn clear_org_authority_fence(&self, org_id: &str) {
        if let Ok(mut state) = self.boot_authority.lock() {
            state.fences.remove(org_id);
        }
    }

    /// Returns whether `org_id` is fenced for authority reconciliation (`423`).
    pub async fn is_org_authority_fenced(&self, org_id: &str) -> bool {
        self.boot_authority
            .lock()
            .map_or(true, |g| g.fences.contains_key(org_id))
    }

    fn fence_boot_admission(&self, org_id: &str, reason: impl Into<String>) -> ProblemDetails {
        let reason = reason.into();
        self.mark_org_authority_fenced(org_id, &reason);
        ProblemDetails::from_code("aifina.sys.fenced_reconciliation", reason)
    }

    fn admit_verified_placement(
        &self,
        org_id: &str,
        pod_id: &str,
        epoch: i64,
    ) -> Result<(), ProblemDetails> {
        let mut state = self.boot_authority.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                "boot authority cache lock poisoned",
            )
        })?;
        state.fences.remove(org_id);
        state.mark_verified(org_id, pod_id, epoch);
        Ok(())
    }

    async fn admit_after_pii_check(
        &self,
        org_id: &str,
        pod_id: &str,
        epoch: i64,
        vault: Result<Option<PgPiiVaultStore>, PiiVaultError>,
    ) -> Result<(), ProblemDetails> {
        let fence = |err| {
            self.fence_boot_admission(
                org_id,
                format!("pre-traffic PII WORM destruction check failed: {err}"),
            )
        };
        if let Some(store) = vault.map_err(fence)? {
            // Use the DB's last destruction timestamp as the cutoff on an ordinary restart.
            self.pii_vault
                .replay_worm_history(&store, org_id, 0)
                .await
                .map_err(fence)?;
        }
        self.admit_verified_placement(org_id, pod_id, epoch)
    }

    /// Verifies runtime worker boot admission strictly before starting egress workers or serving.
    /// FAILS CLOSED if no external authority anchor or placement router is configured!
    /// Quarantines and fences `ctx.org_id` (`423 aifina.sys.fenced_reconciliation`) on PITR/clone mismatch.
    pub async fn verify_authority_boot_admission(
        &self,
        ctx: &TenantCtx,
        placement_epoch: i64,
        token_opt: Option<&RuntimeAuthorityTokenV1>,
        now_utc_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let org_id = ctx.org_id.as_str();
        let anchor = self.authority_anchor().ok_or_else(|| {
            self.fence_boot_admission(
                org_id,
                "external authority anchor not configured; fail-closed boot fence",
            )
        })?;
        let router = self.placement_router.as_ref().ok_or_else(|| {
            self.fence_boot_admission(
                org_id,
                "placement router not configured for boot authority verification",
            )
        })?;
        let route = router
            .resolve(org_id)
            .await
            .map_err(|e| self.fence_boot_admission(org_id, e.to_string()))?;
        let pool = router.rw_pool_for_pod(&route.pod_id).ok_or_else(|| {
            self.fence_boot_admission(
                org_id,
                "pod rw pool unavailable during boot admission check",
            )
        })?;
        let keys = self
            .authority_trusted_keys
            .lock()
            .map_err(|_| self.fence_boot_admission(org_id, "authority trusted keys lock poisoned"))?
            .clone();
        let effective_epoch = route.placement_epoch.max(placement_epoch);
        RuntimeAuthorityGuard::verify_boot_admission(
            &pool,
            ctx,
            effective_epoch,
            anchor.as_ref(),
            token_opt,
            &keys,
            now_utc_ms,
        )
        .await
        .map_err(|err| {
            self.mark_org_authority_fenced(org_id, &err.to_string());
            err.to_problem_details()
        })?;
        let vault = self
            .pii_vault
            .pg_store_with_vault_schema(ctx, &route.pod_id, route.placement_epoch)
            .await;
        self.admit_after_pii_check(org_id, &route.pod_id, route.placement_epoch, vault)
            .await
    }

    /// Unconditionally verifies boot authority admission for every organization hosted on `pod_id`
    /// (or all Control Plane organizations when `pod_id` is `None`). Fails closed on missing anchor,
    /// unreachable CP, or any organization failing external authority verification.
    pub async fn verify_all_hosted_orgs_on_boot(
        &self,
        pod_id: Option<&str>,
        now_utc_ms: i64,
    ) -> Result<usize, ProblemDetails> {
        if self.authority_anchor().is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                "external authority anchor missing at server boot",
            ));
        }
        let Some(router) = &self.placement_router else {
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                "placement router missing at server boot",
            ));
        };
        let orgs = router
            .list_placed_orgs(pod_id)
            .await
            .map_err(|e| e.to_problem_details())?;
        for (ten_raw, org_raw, epoch) in &orgs {
            let tenant_id = TenantId::parse(ten_raw).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.sys.fenced_reconciliation",
                    format!("invalid CP tenant_id `{ten_raw}` at boot: {e}"),
                )
            })?;
            let org_id = OrgId::parse(org_raw).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.sys.fenced_reconciliation",
                    format!("invalid CP org_id `{org_raw}` at boot: {e}"),
                )
            })?;
            let boot_ctx = worker_context(tenant_id, org_id);
            self.verify_authority_boot_admission(&boot_ctx, *epoch, None, now_utc_ms)
                .await?;
        }
        Ok(orgs.len())
    }
}

fn worker_context(tenant_id: TenantId, org_id: OrgId) -> TenantCtx {
    TenantCtx {
        tenant_id,
        org_id,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
        actor_kind: ActorKind::Service,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: "sys.worker".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApiConfig;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn pii_evidence_errors_fence_previously_verified_placements() {
        let state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        let ctx = worker_context(
            state.default_tenant_id.clone(),
            state.default_org_id.clone(),
        );
        let org = ctx.org_id.as_str();
        let other_org = OrgId::from_parts(1_700_000_000_000, 0, 2);
        state.mark_org_boot_verified(other_org.as_str(), "pod-a", 1);

        let wrong_backend = state
            .pii_vault
            .pg_store_with_vault_schema(&ctx, "pod-a", 1)
            .await;
        let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
        pool.close().await;
        let pg = Arc::new(PgPiiVaultStore::new(
            pool,
            ctx.tenant_id.as_str(),
            ctx.actor_id.as_str(),
            &ctx.active_role_id,
            1,
        ));
        state.pii_vault.configure_pg_store(Arc::clone(&pg));
        let schema_failure = state
            .pii_vault
            .pg_store_with_vault_schema(&ctx, "pod-a", 1)
            .await;
        let wrong_epoch = state
            .pii_vault
            .pg_store_with_vault_schema(&ctx, "pod-a", 2)
            .await;
        assert!(matches!(&wrong_epoch, Err(PiiVaultError::Storage(msg)) if msg.contains("epoch")));
        let replay_store = pg
            .for_boot_placement(org, "pod-a", 1)
            .await
            .expect("static placement");

        for vault in [
            wrong_backend,
            schema_failure,
            wrong_epoch,
            Ok(Some(replay_store)),
        ] {
            // A successful schema probe returning no vault needs no WORM file.
            state
                .admit_after_pii_check(org, "pod-a", 1, Ok(None))
                .await
                .expect("no vault schema");
            assert!(!state.is_org_authority_fenced(org).await);
            state.mark_org_boot_verified(org, "pod-b", 1);
            state.mark_org_boot_verified(org, "pod-b", 2);
            assert!(state.is_org_boot_verified(org, "pod-a", 1));
            assert!(state.is_org_boot_verified(org, "pod-b", 1));
            assert!(state.is_org_boot_verified(org, "pod-b", 2));
            assert!(!state.is_org_boot_verified(org, "pod-a", 2));

            let problem = state
                .admit_after_pii_check(org, "pod-a", 1, vault)
                .await
                .expect_err("PII evidence unavailable");
            assert_eq!(problem.code, "aifina.sys.fenced_reconciliation");
            assert_eq!(problem.status, 423);
            assert!(state.is_org_authority_fenced(org).await);
            assert!(!state.is_org_boot_verified(org, "pod-a", 1));
            assert!(!state.is_org_boot_verified(org, "pod-b", 1));
            assert!(!state.is_org_boot_verified(org, "pod-b", 2));
            assert!(state.is_org_boot_verified(other_org.as_str(), "pod-a", 1));
        }
    }
}
