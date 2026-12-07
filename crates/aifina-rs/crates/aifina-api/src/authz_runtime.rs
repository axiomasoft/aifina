//! Server-side P2.4 authorization runtime (`PersonaRoleRegistry`, `AdaptiveSodEngine`,
//! `ZeroTtlSnapshotCache`, `McpToolRegistry`, `TrustedMfaEvidence`, `DecisionTrace` store,
//! persistent `StickyPayrollRouter`, session-local `PiiScrubber`, and fail-closed `AuditRead` `Δ1`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aifina_authz::{
    AbacContext, AdaptiveSodEngine, AuditReadTx, CanonicalDecisionTrace, DecisionEffect,
    JournalLineRow, McpToolDescriptor, McpToolRegistry, PayrollAccrualInput, Pdp, PersonaId,
    PersonaRoleRegistry, PiiScrubber, ReadAuditEntry, SodAuditRecord, SodAuditSink,
    SodGovernanceMode, StickyPayrollRouter, SubjectSnapshot, TrustedMfaEvidence,
    UserRoleAssignment, ZeroTtlSnapshotCache, resolve_effective_principal,
};
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantCtx};
use aifina_ports::HumanActorProof;
use serde_json::{Value, json};

/// Transactional audit sink recording into a local staging buffer before commit.
pub(crate) struct StagedSodAuditSink {
    pub staged: Vec<SodAuditRecord>,
    pub inject_failure: bool,
}

impl SodAuditSink for StagedSodAuditSink {
    fn record_in_tx(&mut self, entry: SodAuditRecord) -> Result<(), ProblemDetails> {
        if self.inject_failure {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "injected sys_audit_record insert failure",
            ));
        }
        self.staged.push(entry);
        Ok(())
    }
}

/// Fail-closed in-memory `AuditReadTx` (`Δ1`) used when no PG pool is attached or in unit tests.
pub(crate) struct RuntimeAuditReadTx<'a> {
    pub log: &'a mut Vec<ReadAuditEntry>,
    pub staged: Vec<ReadAuditEntry>,
    pub fail_insert: bool,
    pub fail_commit: bool,
}

impl AuditReadTx for RuntimeAuditReadTx<'_> {
    fn insert_read_audit(&mut self, entry: &ReadAuditEntry) -> Result<(), ProblemDetails> {
        if self.fail_insert {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "injected authz_read_audit insert failure",
            ));
        }
        self.staged.push(entry.clone());
        Ok(())
    }

    fn commit(self) -> Result<(), ProblemDetails> {
        if self.fail_commit {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "injected authz_read_audit commit failure",
            ));
        }
        self.log.extend(self.staged);
        Ok(())
    }

    fn rollback(self) {}
}

/// Mutable inner authorization state protected by [`AuthzRuntime`].
pub struct AuthzInner {
    /// Role catalog, user assignments, `last_active_persona`, and `authz_rules_version`.
    pub registry: PersonaRoleRegistry,
    /// Adaptive SoD engine (`SOD-01..SOD-10` + `DualControlStore`).
    pub sod: AdaptiveSodEngine,
    /// `0 TTL` compiled snapshot cache.
    pub cache: ZeroTtlSnapshotCache,
    /// Startup-validated MCP tool catalog (0 `ai_forbidden` tools).
    pub mcp_registry: McpToolRegistry,
    /// Verified server-side MFA evidence keyed by `proof_token`.
    pub trusted_mfa: BTreeMap<String, TrustedMfaEvidence>,
    /// Stored `CanonicalDecisionTrace` records strictly scoped by `(org_id, decision_ref)`.
    pub decisions: BTreeMap<(String, String), CanonicalDecisionTrace>,
    /// Per-org SoD governance mode (`SOLO_FASTTRACK` or `CONTROLLED_MATRIX`).
    pub governance_modes: BTreeMap<String, SodGovernanceMode>,
    /// Per-org server-configured dual-control abilities (in addition to default Tier 3 critical ops).
    pub dual_control_abilities: BTreeMap<String, BTreeSet<String>>,
    /// Per-org server-configured monetary threshold (minor units) requiring dual control in `CONTROLLED_MATRIX`.
    pub dual_control_thresholds: BTreeMap<String, i64>,
    /// Per-org journal lines for FLS / `OverlaySandbox` queries in standalone mode.
    pub journal_lines: BTreeMap<String, Vec<JournalLineRow>>,
    /// Per-org payroll accrual inputs for `aifina.payroll.summary` `k >= 3` aggregation.
    pub payroll_rows: BTreeMap<String, Vec<PayrollAccrualInput>>,
    /// Persistent fiscal-year sticky payroll router (`k >= 3`, `2*max <= total`, sticky through Dec 31).
    pub sticky_payroll_router: StickyPayrollRouter,
    /// Session-local PII scrubbers keyed by `session_id` (NEVER shared across sessions).
    pub pii_scrubbers: BTreeMap<String, PiiScrubber>,
    /// Per-org known personal names (FIO dictionary) for Aho-Corasick PII scrubbing.
    pub known_pii_names: BTreeMap<String, Vec<String>>,
    /// Persisted `authz_read_audit` rows.
    pub read_audit_log: Vec<ReadAuditEntry>,
    /// Persisted `sys_audit_record` rows for SoD advisory bypass / Break-Glass.
    pub sod_audit_log: Vec<SodAuditRecord>,
    /// Server-verified session attribution `(on_behalf_of, initiator_user_id)` keyed by `session_id`.
    /// NEVER populated from client request payloads.
    pub session_principal_attribution: BTreeMap<String, (Option<String>, Option<String>)>,
    /// Per-user direction visibility scopes (`(org_id, user_id)` -> `["*"]` or `dir_...`).
    pub direction_scopes: BTreeMap<(String, String), Vec<String>>,
    /// Per-user executive secret grants (`(org_id, user_id)` -> set of `pay_...`).
    pub executive_grants: BTreeMap<(String, String), BTreeSet<String>>,
    /// Sessions flagged as `delegated_by_ai = true`.
    pub ai_delegated_sessions: BTreeSet<String>,
    /// Live `staff_epoch` overrides per `principal_id`.
    pub staff_epochs: BTreeMap<String, u64>,
    /// Server-verified partner session contexts keyed by `session_id` (for direct `CommandBus` / `SemanticQuery`).
    pub partner_sessions: BTreeMap<String, crate::partner_runtime::ActivePartnerContext>,
    /// Per-org `SOD-06` `three_way_match_limit` in minor units.
    pub three_way_match_limits: BTreeMap<String, i64>,
    /// Prior step lifecycle state `(org_id, resource_id)` -> `(principal_id, ability_key)`.
    pub lifecycle_steps: BTreeMap<(String, String), (String, String)>,
    /// Fault injection: fail `authz_read_audit` insert (`Δ1`).
    pub inject_read_audit_insert_failure: bool,
    /// Fault injection: fail transaction commit (`Δ1`).
    pub inject_read_audit_commit_failure: bool,
    /// Fault injection: fail `sys_audit_record` insert.
    pub inject_sod_audit_failure: bool,
    /// Fault injection: fail control-plane PostgreSQL persistence (`authz_rules_version` / persona).
    pub inject_control_plane_pg_failure: bool,
}

impl AuthzInner {
    /// Resolves the server-authoritative SoD principal strictly from authenticated `TenantCtx`
    /// and server-verified session attribution (NEVER from client request payloads).
    #[must_use]
    pub fn resolve_verified_principal(&self, ctx: &TenantCtx) -> String {
        let (on_behalf_of, initiator) = self
            .session_principal_attribution
            .get(ctx.session_id.as_str())
            .map_or((None, None), |(obo, init)| {
                (obo.as_deref(), init.as_deref())
            });
        resolve_effective_principal(on_behalf_of, initiator, ctx.actor_id.as_str()).to_owned()
    }

    /// Server-authoritative dual-control policy predicate (NEVER controlled by client payload flags).
    #[must_use]
    pub fn requires_dual_control(
        &self,
        org_id: &OrgId,
        mode: SodGovernanceMode,
        ability_key: &str,
        amount_minor: Option<i64>,
    ) -> bool {
        if mode != SodGovernanceMode::ControlledMatrix {
            return false;
        }
        if matches!(
            ability_key,
            "bank.payment.sign_send" | "bank.draft.push_signed" | "studio.package.publish_prod"
        ) {
            return true;
        }
        if self
            .dual_control_abilities
            .get(org_id.as_str())
            .is_some_and(|set| set.contains(ability_key))
        {
            return true;
        }
        if let Some(limit) = self.dual_control_thresholds.get(org_id.as_str())
            && let Some(amt) = amount_minor
            && amt > *limit
        {
            return true;
        }
        false
    }

    /// Scrubs all JSON string values recursively using a strictly session-local [`PiiScrubber`].
    pub fn scrub_json_for_session(
        &mut self,
        org_id: &OrgId,
        session_id: &SessionId,
        value: &Value,
    ) -> Result<Value, ProblemDetails> {
        let ses_key = session_id.as_str().to_owned();
        if !self.pii_scrubbers.contains_key(&ses_key) {
            let names: Vec<String> = self
                .known_pii_names
                .get(org_id.as_str())
                .cloned()
                .unwrap_or_default();
            let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
            let scrubber = PiiScrubber::new(session_id.clone(), &name_refs)?;
            self.pii_scrubbers.insert(ses_key.clone(), scrubber);
        }
        let scrubber = self.pii_scrubbers.get_mut(&ses_key).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "session PII scrubber unavailable",
            )
        })?;
        Ok(scrub_json_value(scrubber, value))
    }
}

fn scrub_json_value(scrubber: &mut PiiScrubber, value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(scrubber.scrub_str(s).text),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrub_json_value(scrubber, item))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), scrub_json_value(scrubber, v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Builds the startup-validated [`McpToolRegistry`] (fails if any `ai_forbidden` tool is registered).
pub fn build_default_mcp_registry() -> Result<McpToolRegistry, ProblemDetails> {
    let mut reg = McpToolRegistry::default();
    reg.register_tool(McpToolDescriptor {
        name: "aifina.query".to_owned(),
        ability_key: "report.statutory.read".to_owned(),
        description: "Execute read-only SemanticQuery within server-derived org context".to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "viewKey": { "type": "string" }
            },
            "required": ["viewKey"]
        }),
    })?;
    reg.register_tool(McpToolDescriptor {
        name: "aifina.payroll.summary".to_owned(),
        ability_key: "payroll.summary.read".to_owned(),
        description: "Read anonymized payroll summary (k >= 3 distinct individuals)".to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "directionId": { "type": "string" }
            }
        }),
    })?;
    Ok(reg)
}

/// Thread-safe P2.4 authorization runtime attached to `ApiState`.
#[derive(Clone)]
pub struct AuthzRuntime {
    inner: Arc<Mutex<AuthzInner>>,
    /// Serializes control-plane mutations (`stage -> PG commit -> live publish`) so concurrent
    /// grants/clones never race on `authz_rules_version` or static SoD validation.
    control_plane_write_gate: Arc<tokio::sync::Mutex<()>>,
}

impl Default for AuthzRuntime {
    fn default() -> Self {
        let mcp_registry = build_default_mcp_registry().unwrap_or_default();
        Self {
            inner: Arc::new(Mutex::new(AuthzInner {
                registry: PersonaRoleRegistry::with_seeded_builtins(),
                sod: AdaptiveSodEngine::default(),
                cache: ZeroTtlSnapshotCache::default(),
                mcp_registry,
                trusted_mfa: BTreeMap::new(),
                decisions: BTreeMap::new(),
                governance_modes: BTreeMap::new(),
                dual_control_abilities: BTreeMap::new(),
                dual_control_thresholds: BTreeMap::new(),
                journal_lines: BTreeMap::new(),
                payroll_rows: BTreeMap::new(),
                sticky_payroll_router: StickyPayrollRouter::default(),
                pii_scrubbers: BTreeMap::new(),
                known_pii_names: BTreeMap::new(),
                read_audit_log: Vec::new(),
                sod_audit_log: Vec::new(),
                session_principal_attribution: BTreeMap::new(),
                direction_scopes: BTreeMap::new(),
                executive_grants: BTreeMap::new(),
                ai_delegated_sessions: BTreeSet::new(),
                staff_epochs: BTreeMap::new(),
                partner_sessions: BTreeMap::new(),
                three_way_match_limits: BTreeMap::new(),
                lifecycle_steps: BTreeMap::new(),
                inject_read_audit_insert_failure: false,
                inject_read_audit_commit_failure: false,
                inject_sod_audit_failure: false,
                inject_control_plane_pg_failure: false,
            })),
            control_plane_write_gate: Arc::new(tokio::sync::Mutex::new(())),
        }
    }
}

impl AuthzRuntime {
    /// Acquires the async control-plane write serialization lock (`stage -> PG commit -> publish`).
    pub async fn lock_control_plane_write(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.control_plane_write_gate)
            .lock_owned()
            .await
    }

    /// Executes closure with locked [`AuthzInner`].
    pub fn with_lock<R>(
        &self,
        f: impl FnOnce(&mut AuthzInner) -> Result<R, ProblemDetails>,
    ) -> Result<R, ProblemDetails> {
        let mut guard = self.inner.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "authz runtime poisoned",
            )
        })?;
        f(&mut guard)
    }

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

    /// Sets `inject_read_audit_insert_failure` and `inject_read_audit_commit_failure` for `Δ1` tests.
    pub fn set_read_audit_faults(&self, fail_insert: bool, fail_commit: bool) {
        let _ = self.with_lock(|st| {
            st.inject_read_audit_insert_failure = fail_insert;
            st.inject_read_audit_commit_failure = fail_commit;
            Ok(())
        });
    }

    /// Sets `inject_control_plane_pg_failure` for control-plane atomicity tests.
    pub fn set_control_plane_pg_failure(&self, fail: bool) {
        let _ = self.with_lock(|st| {
            st.inject_control_plane_pg_failure = fail;
            Ok(())
        });
    }

    /// Seeds journal lines for FLS testing.
    pub fn seed_journal_lines(&self, org_id: &OrgId, lines: Vec<JournalLineRow>) {
        let _ = self.with_lock(|st| {
            st.journal_lines.insert(org_id.as_str().to_owned(), lines);
            Ok(())
        });
    }

    /// Seeds payroll accrual rows for `aifina.payroll.summary` MCP `k >= 3` tests.
    pub fn seed_payroll_accruals(&self, org_id: &OrgId, rows: Vec<PayrollAccrualInput>) {
        let _ = self.with_lock(|st| {
            st.payroll_rows.insert(org_id.as_str().to_owned(), rows);
            Ok(())
        });
    }

    /// Sets `staff_epoch` for a principal inside `AuthzRuntime`.
    pub fn set_principal_staff_epoch(&self, principal_id: &ActorId, epoch: u64) {
        let _ = self.with_lock(|st| {
            st.staff_epochs.insert(principal_id.to_string(), epoch);
            Ok(())
        });
    }

    /// Registers a server-verified [`crate::partner_runtime::ActivePartnerContext`] for `session_id`.
    pub fn register_partner_session(
        &self,
        session_id: &str,
        ctx: crate::partner_runtime::ActivePartnerContext,
    ) {
        let _ = self.with_lock(|st| {
            st.partner_sessions.insert(session_id.to_owned(), ctx);
            Ok(())
        });
    }

    /// Looks up the server-verified partner context for `session_id`, if any.
    #[must_use]
    pub fn lookup_partner_session(
        &self,
        session_id: &str,
    ) -> Option<crate::partner_runtime::ActivePartnerContext> {
        self.with_lock(|st| Ok(st.partner_sessions.get(session_id).cloned()))
            .ok()
            .flatten()
    }
}

pub(crate) fn compile_snapshot_locked(
    st: &mut AuthzInner,
    ctx: &TenantCtx,
    now_secs: i64,
) -> Result<SubjectSnapshot, ProblemDetails> {
    let persona = PersonaId::parse(&ctx.active_role_id).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!("invalid active_role_id `{}`", ctx.active_role_id),
        )
    })?;
    let delegated_by_ai = st.ai_delegated_sessions.contains(ctx.session_id.as_str());
    let dir_scope = st
        .direction_scopes
        .get(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()))
        .cloned()
        .unwrap_or_else(|| {
            if ctx.visible_direction_ids.trim() == "*" {
                vec!["*".to_owned()]
            } else if ctx.visible_direction_ids.trim().is_empty() {
                Vec::new()
            } else {
                ctx.visible_direction_ids
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
        });
    let exec_grants = st
        .executive_grants
        .get(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()))
        .cloned()
        .unwrap_or_default();
    let snap = st.cache.get_or_refresh(
        &st.registry,
        &ctx.org_id,
        ctx.actor_id.as_str(),
        ctx.actor_kind,
        delegated_by_ai,
        persona,
        &dir_scope,
        &exec_grants,
        now_secs,
    )?;
    Ok(snap.clone())
}
