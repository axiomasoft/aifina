//! Server-side P2.4 authorization runtime (`PersonaRoleRegistry`, `AdaptiveSodEngine`,
//! `ZeroTtlSnapshotCache`, `McpToolRegistry`, `TrustedMfaEvidence`, `DecisionTrace` store,
//! and fail-closed `AuditRead` `Δ1` fault injection).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aifina_authz::{
    AbacContext, AdaptiveSodEngine, AuditReadTx, CanonicalDecisionTrace, DecisionEffect,
    JournalLineRow, McpToolDescriptor, McpToolRegistry, PayrollAccrualInput, Pdp, PersonaId,
    PersonaRoleRegistry, ReadAuditEntry, SodAuditRecord, SodAuditSink, SodGovernanceMode,
    SubjectSnapshot, TrustedMfaEvidence, UserRoleAssignment, ZeroTtlSnapshotCache,
};
use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, TenantCtx};
use aifina_ports::HumanActorProof;
use serde_json::json;

/// Transactional audit sink recording into [`AuthzRuntime`] inside the active lock/tx.
pub(crate) struct RuntimeSodAuditSink<'a> {
    pub log: &'a mut Vec<SodAuditRecord>,
    pub inject_failure: bool,
}

impl SodAuditSink for RuntimeSodAuditSink<'_> {
    fn record_in_tx(&mut self, entry: SodAuditRecord) -> Result<(), ProblemDetails> {
        if self.inject_failure {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "injected sys_audit_record insert failure",
            ));
        }
        self.log.push(entry);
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
    /// Stored `CanonicalDecisionTrace` records keyed by `decision_ref`.
    pub decisions: BTreeMap<String, CanonicalDecisionTrace>,
    /// Per-org SoD governance mode (`SOLO_FASTTRACK` or `CONTROLLED_MATRIX`).
    pub governance_modes: BTreeMap<String, SodGovernanceMode>,
    /// Per-org journal lines for FLS / `OverlaySandbox` queries in standalone mode.
    pub journal_lines: BTreeMap<String, Vec<JournalLineRow>>,
    /// Per-org payroll accrual inputs for `aifina.payroll.summary` `k >= 3` aggregation.
    pub payroll_rows: BTreeMap<String, Vec<PayrollAccrualInput>>,
    /// Persisted `authz_read_audit` rows.
    pub read_audit_log: Vec<ReadAuditEntry>,
    /// Persisted `sys_audit_record` rows for SoD advisory bypass / Break-Glass.
    pub sod_audit_log: Vec<SodAuditRecord>,
    /// Users explicitly enrolled in `PersonaRoleRegistry` (`(org_id, user_id)`).
    pub enrolled_users: BTreeSet<(String, String)>,
    /// Per-user direction visibility scopes (`(org_id, user_id)` -> `["*"]` or `dir_...`).
    pub direction_scopes: BTreeMap<(String, String), Vec<String>>,
    /// Per-user executive secret grants (`(org_id, user_id)` -> set of `pay_...`).
    pub executive_grants: BTreeMap<(String, String), BTreeSet<String>>,
    /// Sessions flagged as `delegated_by_ai = true`.
    pub ai_delegated_sessions: BTreeSet<String>,
    /// Live `staff_epoch` overrides per `principal_id`.
    pub staff_epochs: BTreeMap<String, u64>,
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
                journal_lines: BTreeMap::new(),
                payroll_rows: BTreeMap::new(),
                read_audit_log: Vec::new(),
                sod_audit_log: Vec::new(),
                enrolled_users: BTreeSet::new(),
                direction_scopes: BTreeMap::new(),
                executive_grants: BTreeMap::new(),
                ai_delegated_sessions: BTreeSet::new(),
                staff_epochs: BTreeMap::new(),
                three_way_match_limits: BTreeMap::new(),
                lifecycle_steps: BTreeMap::new(),
                inject_read_audit_insert_failure: false,
                inject_read_audit_commit_failure: false,
                inject_sod_audit_failure: false,
            })),
        }
    }
}

impl AuthzRuntime {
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

    /// Assigns a built-in/custom role to `user_id` in `org_id` and marks user as enrolled.
    pub fn grant_role(
        &self,
        assignment: UserRoleAssignment,
        mode: SodGovernanceMode,
    ) -> Result<u64, ProblemDetails> {
        self.with_lock(|st| {
            let org_id = assignment.org_id.clone();
            let user_id = assignment.user_id.clone();
            let ver = st.registry.grant_role_to_user(assignment, |union_keys| {
                AdaptiveSodEngine::check_static_role_union(mode, union_keys).map(|_| ())
            })?;
            st.enrolled_users
                .insert((org_id.as_str().to_owned(), user_id));
            Ok(ver)
        })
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

    /// Sets `SodGovernanceMode` for `org_id`.
    pub fn set_governance_mode(&self, org_id: &OrgId, mode: SodGovernanceMode) {
        let _ = self.with_lock(|st| {
            st.governance_modes.insert(org_id.as_str().to_owned(), mode);
            Ok(())
        });
    }

    /// Resolves whether `(org_id, user_id)` is enrolled and derives `read_sensitive` from live
    /// effective rights (`0 TTL`).
    pub fn resolve_session_persona_rights(
        &self,
        org_id: &OrgId,
        user_id: &str,
        actor_kind: ActorKind,
        session_id: &str,
        raw_persona: &str,
        now_secs: i64,
    ) -> Result<Option<(PersonaId, bool)>, ProblemDetails> {
        self.with_lock(|st| {
            if !st
                .enrolled_users
                .contains(&(org_id.as_str().to_owned(), user_id.to_owned()))
            {
                return Ok(None);
            }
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
            Ok(Some((snap.active_persona, snap.read_sensitive)))
        })
    }

    /// Compiles/fetches a `0 TTL` [`SubjectSnapshot`] for `ctx` and optionally records a
    /// [`CanonicalDecisionTrace`] for `ability_key`.
    pub fn compile_snapshot_for_ctx(
        &self,
        ctx: &TenantCtx,
        now_secs: i64,
    ) -> Result<SubjectSnapshot, ProblemDetails> {
        self.with_lock(|st| compile_snapshot_locked(st, ctx, now_secs))
    }

    /// Evaluates an ability and persists a [`CanonicalDecisionTrace`] for `/decisions/{ref}/explain`.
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
            st.decisions
                .insert(trace.decision_ref.clone(), trace.clone());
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
