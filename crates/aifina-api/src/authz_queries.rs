//! `SemanticQuery` decorator enforcing P2.4 persona descriptors, tenant-scoped decision traces,
//! dual-leg `is_sensitive` FLS, `OverlaySandbox` parity, server-derived `AuditReadObligation` (`Δ1`),
//! and authorized persistent `payroll.summary` aggregation.

mod field_security;
mod payroll;

use std::collections::BTreeSet;
use std::sync::Arc;

use aifina_authz::{
    AbacContext, BoundaryFreePayloadValidator, MandatorySecurityRewriter, QuerySecurityMode,
    ReadAuditEntry, SensitivityLevel, execute_fail_closed_audited_read, guard_mcp_payroll_sample,
    requires_audit_read,
};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, ulid::generate_id};
use aifina_partners::conveyor::ConveyorAction;
use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgPartnerEpochRepository, PlacementRouter, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    insert_authz_read_audit_in_tx, query_journal_lines_fls_at_in_tx,
};
use serde_json::{Value, json};

use crate::authz_runtime::{AuthzRuntime, RuntimeAuditReadTx, compile_snapshot_locked};
use crate::partner_runtime::current_active_partner_ctx;

/// `SemanticQuery` decorator enforcing P2.4 persona descriptors, tenant-scoped decision traces,
/// dual-leg `is_sensitive` FLS, `OverlaySandbox` parity, `payroll.summary`, and fail-closed
/// `AuditReadObligation` (`Δ1`).
pub struct AuthzSemanticQuery {
    inner: Arc<dyn SemanticQuery>,
    authz: AuthzRuntime,
    router: Option<Arc<PlacementRouter>>,
    clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl AuthzSemanticQuery {
    /// Creates an [`AuthzSemanticQuery`] wrapping `inner`.
    pub fn new(
        inner: Arc<dyn SemanticQuery>,
        authz: AuthzRuntime,
        router: Option<Arc<PlacementRouter>>,
        clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            inner,
            authz,
            router,
            clock_fn,
        }
    }
}

fn sensitivity_rank(level: SensitivityLevel) -> u8 {
    match level {
        SensitivityLevel::Public => 0,
        SensitivityLevel::Internal => 1,
        SensitivityLevel::Commercial => 2,
        SensitivityLevel::SensitiveArticle => 3,
        SensitivityLevel::PiiSubject => 4,
        SensitivityLevel::ExecutivePayroll => 5,
    }
}

fn max_sensitivity(a: SensitivityLevel, b: SensitivityLevel) -> SensitivityLevel {
    if sensitivity_rank(a) >= sensitivity_rank(b) {
        a
    } else {
        b
    }
}

/// Re-evaluate the active report grant and intersect live and session disclosure scopes.
pub(crate) fn report_context(
    authz: &AuthzRuntime,
    ctx: &TenantCtx,
    now: i64,
) -> Result<TenantCtx, ProblemDetails> {
    let (_, denial) =
        authz.evaluate_and_record_trace(ctx, "ledger.entry.read", &AbacContext::default(), now)?;
    if let Some(problem) = denial {
        return Err(problem);
    }
    authz.with_lock(|st| {
        let snap = compile_snapshot_locked(st, ctx, now)?;
        let mut verified = ctx.clone();
        verified.read_sensitive &= snap.read_sensitive;
        if !snap.direction_scope.iter().any(|d| d == "*") {
            verified.visible_direction_ids = snap
                .direction_scope
                .iter()
                .filter(|d| {
                    ctx.visible_direction_ids == "*"
                        || ctx
                            .visible_direction_ids
                            .split(',')
                            .any(|allowed| allowed == d.as_str())
                })
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(",");
        }
        Ok(verified)
    })
}

impl SemanticQuery for AuthzSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            BoundaryFreePayloadValidator::validate_json(&query.filters, "")?;
            let now_secs = (self.clock_fn)();

            // Enforce live CP partner epochs & transitive delegations even on direct SemanticQuery calls.
            if let Some(cp_pool) = self.router.as_deref().and_then(|r| r.cp_pool()) {
                let repo = PgPartnerEpochRepository::new(cp_pool.clone());
                repo.validate_cp_delegations_for_actor(ctx.org_id.as_str(), ctx.actor_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                if let Some(pctx) = current_active_partner_ctx()
                    .or_else(|| self.authz.lookup_partner_session(ctx.session_id.as_str()))
                {
                    let live = repo
                        .get_live_epochs(
                            &pctx.partner_firm_id,
                            &pctx.staff_identity_id,
                            &pctx.org_id,
                        )
                        .await
                        .map_err(|e| e.to_problem_details())?
                        .ok_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.auth.partner_staff_revoked",
                                "no active partner binding for query",
                            )
                        })?;
                    live.validate_against(
                        pctx.staff_epoch,
                        pctx.assignment_epoch,
                        pctx.engagement_epoch,
                        pctx.lane_role,
                    )
                    .map_err(|e| e.to_problem_details())?;
                }
            } else if current_active_partner_ctx()
                .or_else(|| self.authz.lookup_partner_session(ctx.session_id.as_str()))
                .is_some()
            {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "fail-closed: Control Plane unavailable to verify partner engagement epoch for query",
                )
                .with_status(503));
            }

            if let Some(ability) =
                aifina_analytics::adapters::reports::copilot::ability(&query.view_key)
            {
                let (_, denial) = self.authz.evaluate_and_record_trace(
                    ctx,
                    ability,
                    &AbacContext::default(),
                    now_secs,
                )?;
                if let Some(e) = denial {
                    return Err(e);
                }
            }
            if query.view_key == "studio.report"
                || aifina_store_pg::adapters::reports::registered(&query.view_key)
            {
                let scoped = report_context(&self.authz, ctx, now_secs)?;
                return self.inner.execute(&scoped, query).await;
            } else if let Some(key) = crate::adapters::metadata::query_ability(&query.view_key) {
                self.authz.with_lock(|st| {
                    let snap = compile_snapshot_locked(st, ctx, now_secs)?;
                    if aifina_authz::lookup_ability(key)
                        .is_some_and(|s| snap.effective_mask.contains_bit(s.bit_index))
                    {
                        Ok(())
                    } else {
                        Err(ProblemDetails::from_code(
                            "aifina.authz.access_denied",
                            "Metadata view outside active persona",
                        )
                        .with_status(403))
                    }
                })?;
            }
            match query.view_key.as_str() {
                "personas.available" => self.query_available_personas(ctx, now_secs),
                "personas.effective_abilities" => self.query_effective_abilities(ctx, now_secs),
                "personas.approvals" => self.query_approvals(ctx, now_secs),
                "personas.decisions.explain" => self.query_decision_explain(ctx, &query, now_secs),
                "reports.fls_ledger" | "reports.export_stream" => {
                    self.execute_fls_or_export_query(ctx, &query, now_secs)
                        .await
                }
                "payroll.summary" => {
                    self.execute_payroll_summary_query(ctx, &query, now_secs)
                        .await
                }
                _ => self.inner.execute(ctx, query).await,
            }
        })
    }
}

impl AuthzSemanticQuery {
    fn query_available_personas(
        &self,
        ctx: &TenantCtx,
        now_secs: i64,
    ) -> Result<QueryPage, ProblemDetails> {
        let data = self.authz.with_lock(|st| {
            let allowed =
                st.registry
                    .allowed_personas(&ctx.org_id, ctx.actor_id.as_str(), now_secs);
            let descriptors: Vec<_> = allowed
                .iter()
                .map(|p| {
                    let spec = p.spec();
                    let rs = spec.ability_mask.contains_bit(66);
                    spec.to_descriptor(rs)
                })
                .collect();
            Ok(json!({
                "activePersona": ctx.active_role_id,
                "personas": descriptors,
            }))
        })?;
        Ok(QueryPage {
            data,
            next_cursor: None,
        })
    }

    fn query_effective_abilities(
        &self,
        ctx: &TenantCtx,
        now_secs: i64,
    ) -> Result<QueryPage, ProblemDetails> {
        let data = self.authz.with_lock(|st| {
            let snap = compile_snapshot_locked(st, ctx, now_secs)?;
            let keys = snap.effective_mask.to_sorted_keys();
            Ok(json!({
                "activePersona": snap.active_persona.as_str(),
                "readSensitive": snap.read_sensitive,
                "authzRulesVersion": snap.rules_version,
                "catalogMerkleRoot": snap.catalog_merkle_root,
                "effectiveAbilities": keys,
                "descriptor": snap.active_persona.spec().to_descriptor(snap.read_sensitive),
            }))
        })?;
        Ok(QueryPage {
            data,
            next_cursor: None,
        })
    }

    fn query_approvals(&self, ctx: &TenantCtx, now_secs: i64) -> Result<QueryPage, ProblemDetails> {
        let data = self.authz.with_lock(|st| {
            let _snap = compile_snapshot_locked(st, ctx, now_secs)?;
            let list = st.sod.approvals.list_for_org(&ctx.org_id);
            Ok(json!({ "approvals": list }))
        })?;
        Ok(QueryPage {
            data,
            next_cursor: None,
        })
    }

    fn query_decision_explain(
        &self,
        ctx: &TenantCtx,
        query: &QueryRequest,
        now_secs: i64,
    ) -> Result<QueryPage, ProblemDetails> {
        let dref = query
            .filters
            .get("decisionRef")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "missing `decisionRef`",
                )
            })?;
        // B8: Enforce strict tenant scoping — only look up `(ctx.org_id, dref)`.
        let trace = self.authz.with_lock(|st| {
            let _snap = compile_snapshot_locked(st, ctx, now_secs)?;
            st.decisions
                .get(&(ctx.org_id.as_str().to_owned(), dref.to_owned()))
                .cloned()
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.resource.not_found",
                        format!("decisionRef `{dref}` not found"),
                    )
                })
        })?;
        let jcs_str = canonicalize_jcs_string(&trace).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
        let val: Value = serde_json::from_str(&jcs_str).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
        Ok(QueryPage {
            data: val,
            next_cursor: None,
        })
    }
}
