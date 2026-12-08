use super::{ApiState, AuthorityDrDepsTuple};
use crate::pii_vault_runtime::ResolvedPiiVaultStore;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_store_pg::{
    AuthorityDrContext, ExternalAuthorityAnchor, ExternalEffectGatewayPort, ResumableCasStore,
    RuntimeAuthorityGuard, RuntimeAuthorityTokenV1,
};
use ed25519_dalek::VerifyingKey;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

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
        if let Ok(mut g) = self.boot_verified_orgs.lock() {
            g.insert((org_id.to_owned(), pod_id.to_owned(), placement_epoch));
        }
    }

    /// Returns whether `(org_id, pod_id, placement_epoch)` has passed boot authority admission.
    #[must_use]
    pub fn is_org_boot_verified(&self, org_id: &str, pod_id: &str, placement_epoch: i64) -> bool {
        self.boot_verified_orgs
            .lock()
            .ok()
            .is_some_and(|g| g.contains(&(org_id.to_owned(), pod_id.to_owned(), placement_epoch)))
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
        if let Ok(mut g) = self.boot_verified_orgs.lock() {
            g.retain(|(o, _, _)| o != org_id);
        }
        if let Ok(mut g) = self.authority_fenced_orgs.lock() {
            g.insert(org_id.to_owned(), reason.to_owned());
        }
    }

    /// Clears authority fence on `org_id` after `ClaimDisasterRecoveryWriterCommand` succeeds.
    pub fn clear_org_authority_fence(&self, org_id: &str) {
        if let Ok(mut g) = self.authority_fenced_orgs.lock() {
            g.remove(org_id);
        }
    }

    /// Returns whether `org_id` is fenced for authority reconciliation (`423`).
    pub async fn is_org_authority_fenced(&self, org_id: &str) -> bool {
        self.authority_fenced_orgs
            .lock()
            .ok()
            .is_some_and(|g| g.contains_key(org_id))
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
        let Some(anchor) = self.authority_anchor() else {
            let reason = "external authority anchor not configured; fail-closed boot fence";
            self.mark_org_authority_fenced(ctx.org_id.as_str(), reason);
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                reason,
            ));
        };
        let Some(router) = &self.placement_router else {
            let reason = "placement router not configured for boot authority verification";
            self.mark_org_authority_fenced(ctx.org_id.as_str(), reason);
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                reason,
            ));
        };
        let route = router.resolve(ctx.org_id.as_str()).await.map_err(|e| {
            self.mark_org_authority_fenced(ctx.org_id.as_str(), &e.to_string());
            e.to_problem_details()
        })?;
        let Some(pool) = router.rw_pool_for_pod(&route.pod_id) else {
            let reason = "pod rw pool unavailable during boot admission check";
            self.mark_org_authority_fenced(ctx.org_id.as_str(), reason);
            return Err(ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                reason,
            ));
        };
        let keys = self
            .authority_trusted_keys
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let effective_epoch = route.placement_epoch.max(placement_epoch);
        match RuntimeAuthorityGuard::verify_boot_admission(
            &pool,
            ctx,
            effective_epoch,
            anchor.as_ref(),
            token_opt,
            &keys,
            now_utc_ms,
        )
        .await
        {
            Ok(_) => {
                // Blocker 6 root invariant: Before opening PG traffic / after PITR, verify
                // surviving external WORM destruction history against the DB's last committed
                // destruction timestamp (NOT future wall-clock boot time, so ordinary restarts
                // pass with intact pre-restart WORM history!) and replay ALL surviving acts for
                // every org whose database hosts `public.pii_vault_subject` (fail-closed!).
                if let Ok(ResolvedPiiVaultStore::Pg(pg_store)) = self.pii_vault.store_for_ctx(ctx)
                    && pg_store
                        .has_pii_vault_schema(ctx.org_id.as_str())
                        .await
                        .map_err(|e| e.to_problem_details())?
                    && let Err(err) = self
                        .pii_vault
                        .verify_and_replay_worm_history_for_org(ctx, 0)
                        .await
                {
                    let reason =
                        format!("pre-traffic PII WORM destruction replay failed closed: {err}");
                    self.mark_org_authority_fenced(ctx.org_id.as_str(), &reason);
                    return Err(ProblemDetails::from_code(
                        "aifina.sys.fenced_reconciliation",
                        reason,
                    ));
                }
                self.clear_org_authority_fence(ctx.org_id.as_str());
                self.mark_org_boot_verified(
                    ctx.org_id.as_str(),
                    &route.pod_id,
                    route.placement_epoch,
                );
                Ok(())
            }
            Err(err) => {
                self.mark_org_authority_fenced(ctx.org_id.as_str(), &err.to_string());
                Err(err.to_problem_details())
            }
        }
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
            let boot_ctx = TenantCtx {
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
            };
            self.verify_authority_boot_admission(&boot_ctx, *epoch, None, now_utc_ms)
                .await?;
        }
        Ok(orgs.len())
    }
}
