use super::*;

impl AuthzRuntime {
    /// Assigns a built-in/custom role to `user_id` in `org_id`.
    pub fn grant_role(
        &self,
        assignment: UserRoleAssignment,
        mode: SodGovernanceMode,
    ) -> Result<u64, ProblemDetails> {
        self.with_lock(|st| {
            st.registry.grant_role_to_user(assignment, |union_keys| {
                AdaptiveSodEngine::check_static_role_union(mode, union_keys).map(|_| ())
            })
        })
    }

    /// Grants an explicit `executive_payroll` resource secret (`authz_resource_grant`) in runtime.
    pub fn grant_executive_secret(&self, org_id: &OrgId, user_id: &str, resource_id: &str) {
        let _ = self.with_lock(|st| {
            st.executive_grants
                .entry((org_id.as_str().to_owned(), user_id.to_owned()))
                .or_default()
                .insert(resource_id.to_owned());
            Ok(())
        });
    }

    /// Registers a verified [`HumanActorProof`] + [`TrustedMfaEvidence`] pair.
    pub fn register_verified_mfa(&self, token: &str, evidence: TrustedMfaEvidence) {
        let _ = self.with_lock(|st| {
            st.trusted_mfa.insert(token.to_owned(), evidence);
            Ok(())
        });
    }

    /// Registers a default trusted evidence record for legacy `register_human_actor_proof`.
    pub fn register_legacy_mfa_evidence(&self, proof: &HumanActorProof) {
        let ev = TrustedMfaEvidence {
            actor_user_id: proof.actor_user_id.clone(),
            session_id: proof.session_id.clone(),
            factor_kind: "webauthn_passkey".to_owned(),
            verified: true,
            issued_at_epoch_seconds: proof.issued_at_epoch_seconds,
            payment_scope: None,
            bound_operation: None,
            bound_amount_minor: None,
            bound_account: None,
        };
        self.register_verified_mfa(&proof.proof_token, ev);
    }

    /// Marks `session_id` as AI-delegated (`delegated_by_ai = true`).
    pub fn set_session_ai_delegated(&self, session_id: &str, delegated: bool) {
        let _ = self.with_lock(|st| {
            if delegated {
                st.ai_delegated_sessions.insert(session_id.to_owned());
            } else {
                st.ai_delegated_sessions.remove(session_id);
            }
            Ok(())
        });
    }

    /// Registers server-verified principal attribution for a delegated/background session.
    pub fn set_session_principal_attribution(
        &self,
        session_id: &SessionId,
        on_behalf_of: Option<String>,
        initiator_user_id: Option<String>,
    ) {
        let _ = self.with_lock(|st| {
            st.session_principal_attribution.insert(
                session_id.as_str().to_owned(),
                (on_behalf_of, initiator_user_id),
            );
            Ok(())
        });
    }

    /// Sets `SodGovernanceMode` for `org_id`.
    pub fn set_governance_mode(&self, org_id: &OrgId, mode: SodGovernanceMode) {
        let _ = self.with_lock(|st| {
            st.governance_modes.insert(org_id.as_str().to_owned(), mode);
            Ok(())
        });
    }

    /// Configures an additional ability requiring dual control in `CONTROLLED_MATRIX` for `org_id`.
    pub fn add_dual_control_ability(&self, org_id: &OrgId, ability_key: &str) {
        let _ = self.with_lock(|st| {
            st.dual_control_abilities
                .entry(org_id.as_str().to_owned())
                .or_default()
                .insert(ability_key.to_owned());
            Ok(())
        });
    }

    /// Configures a monetary threshold (minor units) above which commands in `CONTROLLED_MATRIX`
    /// require dual control for `org_id`.
    pub fn set_dual_control_threshold(&self, org_id: &OrgId, threshold_minor: i64) {
        let _ = self.with_lock(|st| {
            st.dual_control_thresholds
                .insert(org_id.as_str().to_owned(), threshold_minor);
            Ok(())
        });
    }

    /// Seeds per-org personal names (FIO) for session-local MCP PII scrubbing.
    pub fn seed_known_pii_names(&self, org_id: &OrgId, names: Vec<String>) {
        let _ = self.with_lock(|st| {
            st.known_pii_names.insert(org_id.as_str().to_owned(), names);
            st.pii_scrubbers.clear();
            Ok(())
        });
    }
}
