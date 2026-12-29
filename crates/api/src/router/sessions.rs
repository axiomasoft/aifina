use super::{ApiState, BearerSession, PartnerSessionBinding, WireKeyBinding};
use crate::middleware::KillSwitchSnapshot;
use crate::tenancy::{
    PartnerClientGrantRecord, TaxHygieneAdvisorySignal, TreasurerSessionObservation,
};
use aifina_core::{ActorId, OrgId, ProblemDetails, SessionId, TenantId};
use aifina_ports::{EntitlementMode, HumanActorProof};
use aifina_store_pg::EpochPair as Ep;
use ed25519_dalek::VerifyingKey;
use std::sync::Arc;
use std::sync::atomic::Ordering;
/// Upper bound on retained tax hygiene advisories (oldest are dropped first).
const MAX_RETAINED_TAX_HYGIENE_ADVISORIES: usize = 1_024;

impl ApiState {
    /// Registers an Ed25519 wire key and the single organization it may authenticate as.
    ///
    /// The generic `X-Axioma-Wire-Signature` seam reads this binding and never falls back to
    /// [`ApiState::default_org_id`]. A key present only in `wire_verifying_keys` still verifies
    /// and is rejected.
    pub fn bind_wire_key(
        &mut self,
        kid: impl Into<String>,
        verifying_key: VerifyingKey,
        tenant_id: TenantId,
        org_id: OrgId,
    ) {
        let kid = kid.into();
        self.wire_verifying_keys.insert(kid.clone(), verifying_key);
        self.wire_key_bindings
            .insert(kid, WireKeyBinding { tenant_id, org_id });
    }

    /// Registers an authenticated OAuth 2.1 Bearer token session (unit-test only; prod uses OIDC Ed25519 JWKS).
    #[cfg(test)]
    pub fn register_bearer_session(&self, token: impl Into<String>, session: BearerSession) {
        if let Ok(mut guard) = self.policy_epochs.lock() {
            guard
                .entry(session.org_id.to_string())
                .or_insert(session.policy_epoch);
        }
        if let Ok(mut guard) = self.staff_epochs.lock() {
            guard
                .entry(session.actor_id.to_string())
                .or_insert(session.staff_epoch);
        }
        let _ = self.authz.with_lock(|st| {
            st.staff_epochs
                .entry(session.actor_id.to_string())
                .or_insert(session.staff_epoch);
            Ok(())
        });
        if let Ok(mut guard) = self.bearer_sessions.lock() {
            guard.insert(token.into(), session);
        }
    }

    /// Looks up a Bearer session by raw token string (unit-test only).
    #[cfg(test)]
    #[must_use]
    pub fn lookup_bearer_session(&self, token: &str) -> Option<BearerSession> {
        self.bearer_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(token).cloned())
    }

    /// Updates `active_role_id` and `read_sensitive` on matching active bearer sessions after
    /// `POST /api/v1/personas/activate`.
    pub fn update_session_active_persona(
        &self,
        session_id: &SessionId,
        active_persona: &str,
        read_sensitive: bool,
    ) {
        let v = (active_persona.to_owned(), read_sensitive);
        let m = &self.active_session_personas;
        let _ = m.lock().map(|mut g| g.insert(session_id.to_string(), v));
        #[cfg(test)]
        if let Ok(mut guard) = self.bearer_sessions.lock() {
            for sess in guard.values_mut() {
                if &sess.session_id == session_id {
                    sess.active_role_id = active_persona.to_owned();
                    sess.read_sensitive = read_sensitive;
                }
            }
        }
    }

    /// Returns server-side active persona override for `session_id`, if switched.
    #[must_use]
    pub fn session_active_persona(&self, id: &SessionId) -> Option<(String, bool)> {
        let g = self.active_session_personas.lock().ok()?;
        g.get(id.as_str()).cloned()
    }

    pub(crate) fn clear_session_active_personas(&self, session_ids: &[String]) {
        if !session_ids.is_empty()
            && let Ok(mut personas) = self.active_session_personas.lock()
        {
            for sid in session_ids {
                personas.remove(sid);
            }
        }
    }
    pub(crate) fn apply_session_persona_override(&self, s: &mut BearerSession) {
        if let Some((r, rs)) = self.session_active_persona(&s.session_id) {
            (s.active_role_id, s.read_sensitive) = (r, rs);
        }
    }

    /// Binds a Bearer token to an L0 partner firm/assignment/engagement epoch triple checked live
    /// against Control Plane `aifina_cp` in Barrier 4 (and synced to `AuthzRuntime` for direct `CommandBus`).
    pub fn register_partner_session_binding(
        &self,
        token: impl Into<String>,
        binding: PartnerSessionBinding,
    ) {
        let tok = token.into();
        #[cfg(test)]
        if let Some(sess) = self.lookup_bearer_session(&tok) {
            self.authz.register_partner_session(
                sess.session_id.as_str(),
                crate::partner_runtime::ActivePartnerContext {
                    partner_firm_id: binding.partner_firm_id.clone(),
                    staff_id: None,
                    staff_identity_id: sess.actor_id.to_string(),
                    org_id: sess.org_id.to_string(),
                    staff_epoch: i64::try_from(sess.staff_epoch).unwrap_or(i64::MAX),
                    assignment_epoch: binding.assignment_epoch,
                    engagement_epoch: binding.engagement_epoch,
                    lane_role: binding.lane_role,
                    assertion_expires_at_secs: None,
                },
            );
        }
        if let Ok(mut guard) = self.partner_session_bindings.lock() {
            guard.insert(tok, binding);
        }
    }

    /// Pauses or resumes cross-replica PG `NOTIFY` partner invalidation delivery (for §4.5 signal-loss deadline testing).
    pub fn set_partner_signal_delivery_paused(&self, paused: bool) {
        self.partner_signal_delivery_paused
            .store(paused, Ordering::Release);
        self.partner_epoch_cache.set_subscription_healthy(!paused);
        if paused {
            self.ws_hub.notify_partner_invalidation();
        }
    }

    /// Returns the partner epoch binding attached to `token`, if any.
    #[must_use]
    pub fn lookup_partner_session_binding(&self, token: &str) -> Option<PartnerSessionBinding> {
        self.partner_session_bindings
            .lock()
            .ok()
            .and_then(|g| g.get(token).cloned())
    }

    /// Registers a server-verified interactive [`HumanActorProof`] for `ai_forbidden` actions.
    pub fn register_human_actor_proof(&self, proof: HumanActorProof) {
        self.authz.register_legacy_mfa_evidence(&proof);
        if let Ok(mut guard) = self.human_actor_proofs.lock() {
            guard.insert(proof.proof_token.clone(), proof);
        }
    }

    /// Register the order scope supplied by a trusted MFA issuer at verification time.
    pub(crate) fn register_payment_proof(
        &self,
        proof: HumanActorProof,
        evidence: aifina_authz::TrustedMfaEvidence,
    ) -> Result<(), ProblemDetails> {
        let mut proofs = self.human_actor_proofs.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "proof registry unavailable",
            )
        })?;
        self.authz.with_lock(|s| {
            let now = crate::middleware::current_epoch_secs(self);
            proofs.retain(|token, prior| {
                if prior.issued_at_epoch_seconds <= now && !prior.is_valid_at(now) {
                    s.trusted_mfa.remove(token);
                    false
                } else {
                    true
                }
            });
            s.trusted_mfa.insert(proof.proof_token.clone(), evidence);
            Ok(())
        })?;
        proofs.insert(proof.proof_token.clone(), proof);
        Ok(())
    }

    /// Looks up a registered [`HumanActorProof`] by its proof token.
    #[must_use]
    pub fn lookup_human_actor_proof(&self, token: &str) -> Option<HumanActorProof> {
        self.human_actor_proofs
            .lock()
            .ok()
            .and_then(|g| g.get(token).cloned())
    }

    /// Sets the 5-state `.axlic` [`EntitlementMode`] for `org_id`.
    pub fn set_entitlement_mode(&self, org_id: &OrgId, mode: EntitlementMode) {
        if let Ok(mut g) = self.entitlement_modes.lock() {
            g.insert(org_id.to_string(), mode);
        }
    }

    /// Returns the active [`EntitlementMode`] for `org_id`.
    /// Fails closed to `ReadOnlyDeterministic` on production PG nodes when unverified.
    #[must_use]
    pub fn entitlement_mode_for(&self, org_id: &OrgId) -> EntitlementMode {
        if let Some(mode) = self
            .entitlement_modes
            .lock()
            .ok()
            .and_then(|g| g.get(org_id.as_str()).copied())
        {
            return mode;
        }
        if self.production_fail_closed.load(Ordering::Acquire) {
            EntitlementMode::ReadOnlyDeterministic
        } else {
            EntitlementMode::Active
        }
    }

    /// Atomically updates the lock-free Kill-Switch snapshot (`< 5 ms` Barrier 7).
    pub fn set_kill_switch(&self, snapshot: KillSwitchSnapshot) {
        self.kill_switch.store(Arc::new(snapshot));
    }

    /// Atomically installs a per-module `RegHub` 4-barrier Kill-Switch coordinator.
    pub fn set_reghub_killswitch(
        &self,
        coordinator: Arc<aifina_reghub::FourBarrierKillSwitchCoordinator>,
    ) {
        self.reghub_killswitch.store(coordinator);
    }

    /// Sets the active `policy_epoch` for `org_id`.
    pub fn set_policy_epoch(&self, org_id: &OrgId, epoch: u64) {
        if let Ok(mut g) = self.policy_epochs.lock() {
            g.insert(org_id.to_string(), epoch);
        }
        self.auth_epochs
            .observe_epoch("policy", org_id.as_str(), Ep::new(1, epoch));
        self.ws_hub.notify_partner_invalidation();
        let _ = self.ws_hub.publish_event(
            org_id,
            format!("org.{org_id}.events"),
            aifina_store_sqlite::sdk_adapters::kernel_events::EVT_AUTHZ_POLICY_EPOCH_BUMPED
                .to_owned(),
            serde_json::json!({ "orgId": org_id.as_str(), "policyEpoch": epoch }),
        );
    }

    /// Clears the active in-memory `policy_epoch` for `org_id` (marking local policy version unknown).
    pub fn clear_policy_epoch(&self, org_id: &OrgId) {
        if let Ok(mut g) = self.policy_epochs.lock() {
            g.remove(org_id.as_str());
        }
    }

    pub(crate) fn explicit_policy_epoch(&self, org_id: &OrgId) -> Option<u64> {
        self.policy_epochs
            .lock()
            .ok()
            .and_then(|g| g.get(org_id.as_str()).copied())
    }

    /// Returns the active `policy_epoch` for `org_id` (defaults to `1`).
    #[must_use]
    pub fn current_policy_epoch(&self, org_id: &OrgId) -> u64 {
        self.policy_epochs
            .lock()
            .ok()
            .and_then(|g| g.get(org_id.as_str()).copied())
            .unwrap_or(1)
    }

    /// Increments `staff_epoch` for `actor_id` and instantly disconnects all active WS sessions!
    pub fn bump_staff_epoch(&self, actor_id: &ActorId) -> u64 {
        let new_epoch = if let Ok(mut g) = self.staff_epochs.lock() {
            let entry = g.entry(actor_id.to_string()).or_insert(1);
            *entry = entry.saturating_add(1);
            *entry
        } else {
            2
        };
        self.ws_hub.bump_staff_epoch(actor_id, new_epoch);
        self.auth_epochs
            .observe_epoch("staff", actor_id.as_str(), Ep::new(1, new_epoch));
        let _ = self.authz.with_lock(|st| {
            st.staff_epochs.insert(actor_id.to_string(), new_epoch);
            Ok(())
        });
        new_epoch
    }

    /// Returns active `staff_epoch` for `actor_id` (defaults to `1`).
    #[must_use]
    pub fn current_staff_epoch(&self, actor_id: &ActorId) -> u64 {
        self.staff_epochs
            .lock()
            .ok()
            .and_then(|g| g.get(actor_id.as_str()).copied())
            .unwrap_or(1)
    }

    /// Registers or updates a `cp_partner_client_grant` projection for `L0` gateway MChD 003 checks.
    pub fn register_partner_grant(&self, grant: PartnerClientGrantRecord) {
        if let Ok(mut g) = self.partner_grants.lock() {
            g.insert(
                (grant.partner_firm_id.clone(), grant.org_id.to_string()),
                grant,
            );
        }
    }

    /// Looks up a registered in-memory `cp_partner_client_grant` for `(partner_firm_id, org_id)`.
    #[must_use]
    pub fn lookup_partner_grant(
        &self,
        partner_firm_id: &str,
        org_id: &OrgId,
    ) -> Option<PartnerClientGrantRecord> {
        self.partner_grants.lock().ok().and_then(|g| {
            g.get(&(partner_firm_id.to_owned(), org_id.to_string()))
                .cloned()
        })
    }

    /// Authoritatively resolves an `ACTIVE` `cp_partner_client_grant` for `(partner_firm_id, org_id)`.
    ///
    /// When a live Control Plane `PgPool` is attached to [`PlacementRouter`], reads directly from
    /// `aifina_cp.cp_partner_client_grant` (zero stale process-local cache: fresh servers honor
    /// persisted grants and Control Plane revocations take effect immediately). Falls back to
    /// `partner_grants` ONLY in standalone in-memory mode without a Control Plane pool.
    pub async fn resolve_partner_grant(
        &self,
        partner_firm_id: &str,
        org_id: &OrgId,
    ) -> Result<Option<PartnerClientGrantRecord>, ProblemDetails> {
        if let Some(router) = &self.placement_router
            && router.cp_pool().is_some()
        {
            let row = router
                .lookup_active_partner_client_grant(partner_firm_id, org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            return Ok(row.map(|r| PartnerClientGrantRecord {
                partner_firm_id: r.partner_firm_id,
                org_id: org_id.clone(),
                mchd_registry_guid: r.mchd_registry_guid,
                status: r.status,
                engagement_epoch: r.engagement_epoch,
            }));
        }
        Ok(self.lookup_partner_grant(partner_firm_id, org_id))
    }

    /// Returns `true` iff `org_id` currently has an `ACTIVE` partner grant (checked live against
    /// Control Plane DB when configured, else in-memory map).
    pub async fn has_active_partner_grant_for_org(&self, org_id: &OrgId) -> bool {
        if let Some(router) = &self.placement_router
            && router.cp_pool().is_some()
        {
            return router
                .has_active_partner_grant_for_org(org_id.as_str())
                .await
                .unwrap_or(false);
        }
        self.partner_grants.lock().ok().is_some_and(|g| {
            g.values()
                .any(|r| &r.org_id == org_id && r.status == "ACTIVE")
        })
    }

    /// Marks a server-verified session as running in `OverlaySandbox` mode (`axioma.sandbox`).
    pub fn set_session_sandbox(&self, session_id: &SessionId, sandbox: bool) {
        if let Ok(mut g) = self.sandbox_sessions.lock() {
            g.insert(session_id.to_string(), sandbox);
        }
    }

    /// Returns whether `session_id` is in server-verified `OverlaySandbox` mode (`false` by default).
    #[must_use]
    pub fn is_session_sandbox(&self, session_id: &SessionId) -> bool {
        self.sandbox_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_id.as_str()).copied())
            .unwrap_or(false)
    }

    /// Records a treasurer signing fingerprint and emits + persists a [`TaxHygieneAdvisorySignal`]
    /// when a non-partner IP/fingerprint overlaps across formally independent legal entities.
    #[must_use]
    pub fn record_treasurer_sign_fingerprint(
        &self,
        obs: TreasurerSessionObservation,
    ) -> Option<TaxHygieneAdvisorySignal> {
        let signal = self.session_hygiene.record_observation(obs);
        if let Some(ref sig) = signal
            && let Ok(mut guard) = self.tax_hygiene_advisories.lock()
        {
            guard.push(sig.clone());
            // Nothing drains this list in production, so keep only the most recent signals.
            if guard.len() > MAX_RETAINED_TAX_HYGIENE_ADVISORIES {
                let excess = guard.len() - MAX_RETAINED_TAX_HYGIENE_ADVISORIES;
                guard.drain(..excess);
            }
        }
        signal
    }

    /// Returns all owner-facing [`TaxHygieneAdvisorySignal`]s emitted during live signing.
    #[must_use]
    pub fn tax_hygiene_advisories(&self) -> Vec<TaxHygieneAdvisorySignal> {
        self.tax_hygiene_advisories
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}
