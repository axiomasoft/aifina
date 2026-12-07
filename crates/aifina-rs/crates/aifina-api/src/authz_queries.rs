//! `SemanticQuery` decorator enforcing P2.4 persona descriptors, tenant-scoped decision traces,
//! dual-leg `is_sensitive` FLS, `OverlaySandbox` parity, server-derived `AuditReadObligation` (`Δ1`),
//! and authorized persistent `payroll.summary` aggregation.

use std::collections::BTreeSet;
use std::sync::Arc;

use aifina_authz::{
    AbacContext, BoundaryFreePayloadValidator, MandatorySecurityRewriter, QuerySecurityMode,
    ReadAuditEntry, SensitivityLevel, execute_fail_closed_audited_read, guard_mcp_payroll_sample,
    requires_audit_read,
};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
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
            }

            if let Some(key) = crate::adapters::metadata::query_ability(&query.view_key) {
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

    async fn execute_fls_or_export_query(
        &self,
        ctx: &TenantCtx,
        query: &QueryRequest,
        now_secs: i64,
    ) -> Result<QueryPage, ProblemDetails> {
        let is_export = query.view_key == "reports.export_stream"
            || query.filters.get("isExport").and_then(Value::as_bool) == Some(true);
        let is_sandbox = query.filters.get("isSandbox").and_then(Value::as_bool) == Some(true)
            || aifina_store_pg::current_pg_sandbox_mode();
        let drilldown_sensitive = query
            .filters
            .get("drilldownSensitive")
            .and_then(Value::as_bool)
            == Some(true);
        let drilldown_executive = query
            .filters
            .get("drilldownExecutive")
            .and_then(Value::as_bool)
            == Some(true);
        if (drilldown_sensitive || drilldown_executive)
            && let Some(pctx) = current_active_partner_ctx()
                .or_else(|| self.authz.lookup_partner_session(ctx.session_id.as_str()))
            && let Some(lane) = pctx.lane_role
        {
            lane.authorize_action(ConveyorAction::ReadSensitivePayroll)
                .map_err(|e| e.to_problem_details())?;
        }
        let drilldown_resource_id = query
            .filters
            .get("executiveResourceId")
            .and_then(Value::as_str);
        let channel = query
            .filters
            .get("channel")
            .and_then(Value::as_str)
            .unwrap_or(if is_export { "rest_export" } else { "web_ui" });
        let res_type = query
            .filters
            .get("resourceType")
            .and_then(Value::as_str)
            .unwrap_or("rpt_definition_line");
        let res_id = query
            .filters
            .get("resourceId")
            .and_then(Value::as_str)
            .unwrap_or("rpt_ledger");

        let (snap, fail_ins, fail_cmt) = self.authz.with_lock(|st| {
            let mut snap = compile_snapshot_locked(st, ctx, now_secs)?;
            if !ctx.read_sensitive {
                snap.read_sensitive = false;
            }
            if drilldown_sensitive || drilldown_executive {
                MandatorySecurityRewriter::guard_drill_down(
                    &snap,
                    drilldown_sensitive || drilldown_executive,
                    drilldown_executive,
                    drilldown_resource_id,
                )
                .map_err(|e| e.to_problem_details())?;
            }
            Ok((
                snap,
                st.inject_read_audit_insert_failure,
                st.inject_read_audit_commit_failure,
            ))
        })?;

        let drill_floor = if drilldown_executive {
            SensitivityLevel::ExecutivePayroll
        } else if drilldown_sensitive {
            SensitivityLevel::PiiSubject
        } else {
            SensitivityLevel::Commercial
        };

        if let Some(router) = &self.router {
            let route = router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let mut tx_ctx = ctx.clone();
            tx_ctx.read_sensitive = snap.read_sensitive;
            let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
                &tx_ctx,
                route.placement_epoch,
                is_sandbox,
            )
            .map_err(|e| e.to_problem_details())?;
            let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                .await
                .map_err(|e| e.to_problem_details())?;
            let fls = query_journal_lines_fls_at_in_tx(
                &mut tx,
                &snap,
                QuerySecurityMode {
                    is_sandbox,
                    is_export,
                },
                Some(now_secs.saturating_mul(1000)),
            )
            .await
            .map_err(|e| e.to_problem_details())?;

            // B6: Derive effective sensitivity strictly server-side from ACTUAL visible rows +
            // drilldown classification (client request filters have ZERO control over audit).
            let row_sens = MandatorySecurityRewriter::derive_ledger_sensitivity(&fls.visible_lines);
            let effective_sensitivity = max_sensitivity(row_sens, drill_floor);

            if requires_audit_read(snap.active_persona, effective_sensitivity) {
                if fail_ins {
                    return Err(ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "injected authz_read_audit PG insert failure (Δ1)",
                    ));
                }
                let row_count = i64::try_from(fls.visible_lines.len()).unwrap_or(i64::MAX);
                let aud_id = PrefixedUlid::generate("ara")
                    .map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.infra.upstream_unavailable",
                            e.to_string(),
                        )
                    })?
                    .to_string();
                let entry = ReadAuditEntry {
                    id: aud_id,
                    org_id: ctx.org_id.clone(),
                    user_id: ctx.actor_id.to_string(),
                    actor_kind: ctx.actor_kind,
                    initiator_user_id: None,
                    resource_type: res_type.to_owned(),
                    resource_id: res_id.to_owned(),
                    sensitivity: effective_sensitivity,
                    occurred_at_ms: now_secs.saturating_mul(1000),
                    channel: channel.to_owned(),
                    row_count,
                };
                insert_authz_read_audit_in_tx(&mut tx, &entry)
                    .await
                    .map_err(|e| e.to_problem_details())?;
                if fail_cmt {
                    return Err(ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "injected authz_read_audit PG commit failure (Δ1)",
                    ));
                }
            }
            tx.commit().await.map_err(|e| e.to_problem_details())?;
            return Ok(QueryPage {
                data: json!({
                    "visibleLines": fls.visible_lines,
                    "totalDebitMinor": fls.total_debit_minor.to_string(),
                    "totalCreditMinor": fls.total_credit_minor.to_string(),
                    "maskedSensitiveRows": fls.obligations.masked_sensitive_rows,
                    "isSandbox": is_sandbox,
                }),
                next_cursor: None,
            });
        }

        let fls = self.authz.with_lock(|st| {
            let lines = st
                .journal_lines
                .get(ctx.org_id.as_str())
                .cloned()
                .unwrap_or_default();
            let result = MandatorySecurityRewriter::filter_journal_lines(
                &snap,
                QuerySecurityMode {
                    is_sandbox,
                    is_export,
                },
                &lines,
            );
            let row_sens =
                MandatorySecurityRewriter::derive_ledger_sensitivity(&result.visible_lines);
            let effective_sensitivity = max_sensitivity(row_sens, drill_floor);
            let tx = RuntimeAuditReadTx {
                log: &mut st.read_audit_log,
                staged: Vec::new(),
                fail_insert: st.inject_read_audit_insert_failure,
                fail_commit: st.inject_read_audit_commit_failure,
            };
            let count = i64::try_from(result.visible_lines.len()).unwrap_or(i64::MAX);
            execute_fail_closed_audited_read(
                tx,
                &snap,
                None,
                res_type,
                res_id,
                effective_sensitivity,
                channel,
                now_secs.saturating_mul(1000),
                |_| Ok((result, count)),
            )
        })?;

        Ok(QueryPage {
            data: json!({
                "visibleLines": fls.visible_lines,
                "totalDebitMinor": fls.total_debit_minor.to_string(),
                "totalCreditMinor": fls.total_credit_minor.to_string(),
                "maskedSensitiveRows": fls.obligations.masked_sensitive_rows,
                "isSandbox": is_sandbox,
            }),
            next_cursor: None,
        })
    }

    /// B7 + M4: Enforces `payroll.summary.read` PDP authorization, `k >= 3` disclosure guard,
    /// persistent fiscal-year `StickyPayrollRouter`, and fail-closed `AuditRead` (`Δ1`, mandatory
    /// for `external_auditor` and sensitive accesses).
    async fn execute_payroll_summary_query(
        &self,
        ctx: &TenantCtx,
        query: &QueryRequest,
        now_secs: i64,
    ) -> Result<QueryPage, ProblemDetails> {
        let dir_filter = query
            .filters
            .get("directionId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(pctx) = current_active_partner_ctx()
            .or_else(|| self.authz.lookup_partner_session(ctx.session_id.as_str()))
            && let Some(lane) = pctx.lane_role
        {
            lane.authorize_action(ConveyorAction::ReadSensitivePayroll)
                .map_err(|e| e.to_problem_details())?;
        }
        let channel = query
            .filters
            .get("channel")
            .and_then(Value::as_str)
            .unwrap_or("web_ui")
            .to_owned();

        let abac = AbacContext {
            resource_direction_id: dir_filter.clone(),
            ..AbacContext::default()
        };
        let (_trace, denial) =
            self.authz
                .evaluate_and_record_trace(ctx, "payroll.summary.read", &abac, now_secs)?;
        if let Some(prob) = denial {
            return Err(prob);
        }

        let (snap, buckets, row_count, fail_ins, fail_cmt) = self.authz.with_lock(|st| {
            let snap = compile_snapshot_locked(st, ctx, now_secs)?;
            let rows = st
                .payroll_rows
                .get(ctx.org_id.as_str())
                .cloned()
                .unwrap_or_default();
            let filtered: Vec<_> = rows
                .into_iter()
                .filter(|r| {
                    dir_filter
                        .as_deref()
                        .is_none_or(|d| r.direction_id.as_deref() == Some(d))
                })
                .collect();
            let people: BTreeSet<_> = filtered.iter().map(|r| r.person_id.clone()).collect();
            // M4: Record fiscal-year direction suppression in persistent `StickyPayrollRouter`
            // BEFORE returning at the sample-size guard so a suppressed direction cannot reappear
            // later in the same fiscal year once headcount reaches k >= 3!
            let buckets = st.sticky_payroll_router.aggregate_summary(&filtered);
            guard_mcp_payroll_sample(people.len())?;
            let count = i64::try_from(buckets.len()).unwrap_or(i64::MAX);
            Ok((
                snap,
                buckets,
                count,
                st.inject_read_audit_insert_failure,
                st.inject_read_audit_commit_failure,
            ))
        })?;

        let summary_sens = SensitivityLevel::Commercial;
        let res_id = dir_filter.as_deref().unwrap_or("org_payroll_summary");

        if let Some(router) = &self.router {
            if requires_audit_read(snap.active_persona, summary_sens) {
                let route = router
                    .resolve(ctx.org_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
                    ctx,
                    route.placement_epoch,
                    aifina_store_pg::current_pg_sandbox_mode(),
                )
                .map_err(|e| e.to_problem_details())?;
                let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                    .await
                    .map_err(|e| e.to_problem_details())?;
                if fail_ins {
                    return Err(ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "injected authz_read_audit PG insert failure (Δ1)",
                    ));
                }
                let aud_id = PrefixedUlid::generate("ara")
                    .map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.infra.upstream_unavailable",
                            e.to_string(),
                        )
                    })?
                    .to_string();
                let entry = ReadAuditEntry {
                    id: aud_id,
                    org_id: ctx.org_id.clone(),
                    user_id: ctx.actor_id.to_string(),
                    actor_kind: ctx.actor_kind,
                    initiator_user_id: None,
                    resource_type: "payroll_summary".to_owned(),
                    resource_id: res_id.to_owned(),
                    sensitivity: summary_sens,
                    occurred_at_ms: now_secs.saturating_mul(1000),
                    channel,
                    row_count,
                };
                insert_authz_read_audit_in_tx(&mut tx, &entry)
                    .await
                    .map_err(|e| e.to_problem_details())?;
                if fail_cmt {
                    return Err(ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "injected authz_read_audit PG commit failure (Δ1)",
                    ));
                }
                tx.commit().await.map_err(|e| e.to_problem_details())?;
            }
        } else {
            self.authz.with_lock(|st| {
                let tx = RuntimeAuditReadTx {
                    log: &mut st.read_audit_log,
                    staged: Vec::new(),
                    fail_insert: st.inject_read_audit_insert_failure,
                    fail_commit: st.inject_read_audit_commit_failure,
                };
                execute_fail_closed_audited_read(
                    tx,
                    &snap,
                    None,
                    "payroll_summary",
                    res_id,
                    summary_sens,
                    &channel,
                    now_secs.saturating_mul(1000),
                    |_| Ok(((), row_count)),
                )
            })?;
        }

        Ok(QueryPage {
            data: serde_json::to_value(&buckets).unwrap_or_else(|_| json!([])),
            next_cursor: None,
        })
    }
}
