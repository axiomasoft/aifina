use super::*;

impl AuthzSemanticQuery {
    pub(super) async fn execute_fls_or_export_query(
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
}
