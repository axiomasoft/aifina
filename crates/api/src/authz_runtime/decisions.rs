use super::*;

impl AuthzRuntime {
    /// Resolves active persona & derives `read_sensitive` strictly from live grants in
    /// `PersonaRoleRegistry` (`0 TTL`). Always fails closed if the user has no active assignment
    /// or `raw_persona` is not permitted.
    pub fn resolve_session_persona_rights(
        &self,
        org_id: &OrgId,
        user_id: &str,
        actor_kind: ActorKind,
        session_id: &str,
        raw_persona: &str,
        now_secs: i64,
    ) -> Result<(PersonaId, bool), ProblemDetails> {
        self.with_lock(|st| {
            let persona = PersonaId::parse(raw_persona).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!("unknown active persona `{raw_persona}`"),
                )
            })?;
            let delegated_by_ai = st.ai_delegated_sessions.contains(session_id);
            let dir_scope = st
                .direction_scopes
                .get(&(org_id.as_str().to_owned(), user_id.to_owned()))
                .cloned()
                .unwrap_or_else(|| vec!["*".to_owned()]);
            let exec_grants = st
                .executive_grants
                .get(&(org_id.as_str().to_owned(), user_id.to_owned()))
                .cloned()
                .unwrap_or_default();
            let snap = st.cache.get_or_refresh(
                &st.registry,
                org_id,
                user_id,
                actor_kind,
                delegated_by_ai,
                persona,
                &dir_scope,
                &exec_grants,
                now_secs,
            )?;
            Ok((snap.active_persona, snap.read_sensitive))
        })
    }

    /// Compiles/fetches a `0 TTL` [`SubjectSnapshot`] for `ctx`.
    pub fn compile_snapshot_for_ctx(
        &self,
        ctx: &TenantCtx,
        now_secs: i64,
    ) -> Result<SubjectSnapshot, ProblemDetails> {
        self.with_lock(|st| compile_snapshot_locked(st, ctx, now_secs))
    }

    /// Evaluates an ability and persists a tenant-scoped [`CanonicalDecisionTrace`] for
    /// `/decisions/{ref}/explain`.
    pub fn evaluate_and_record_trace(
        &self,
        ctx: &TenantCtx,
        ability_key: &str,
        abac: &AbacContext,
        now_secs: i64,
    ) -> Result<(CanonicalDecisionTrace, Option<ProblemDetails>), ProblemDetails> {
        self.with_lock(|st| {
            let snap = compile_snapshot_locked(st, ctx, now_secs)?;
            let rv = st.registry.rules_version(&ctx.org_id);
            let decision = Pdp.evaluate(&snap, rv, ability_key, abac);
            let trace = decision.to_canonical_trace(&snap, ability_key);
            st.decisions.insert(
                (ctx.org_id.as_str().to_owned(), trace.decision_ref.clone()),
                trace.clone(),
            );
            let denial = (decision.effect == DecisionEffect::Deny).then(|| {
                let mut p = decision.denial.unwrap_or_else(|| {
                    ProblemDetails::from_code("aifina.auth.permission_denied", "denied")
                });
                p.decision_ref = Some(trace.decision_ref.clone());
                p
            });
            Ok((trace, denial))
        })
    }
}
