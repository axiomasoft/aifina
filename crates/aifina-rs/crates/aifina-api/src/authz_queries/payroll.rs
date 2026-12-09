use super::*;

impl AuthzSemanticQuery {
    /// B7 + M4: Enforces `payroll.summary.read` PDP authorization, `k >= 3` disclosure guard,
    /// persistent fiscal-year `StickyPayrollRouter`, and fail-closed `AuditRead` (`Δ1`, mandatory
    /// for `external_auditor` and sensitive accesses).
    pub(super) async fn execute_payroll_summary_query(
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
            let (buckets, disclosable) = st.sticky_payroll_router.summary_for_egress(&filtered);
            guard_mcp_payroll_sample(people.len())?;
            if channel == "mcp_tool" && !disclosable {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "Payroll bucket fails the disclosure threshold",
                )
                .with_status(403));
            }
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
