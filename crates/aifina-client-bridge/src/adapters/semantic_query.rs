use super::*;

pub(crate) struct NativeSemanticQuery(pub(crate) Arc<SqliteLifecycleHost>);

impl SemanticQuery for NativeSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            if q.view_key == "onboarding.state" {
                use rusqlite::OptionalExtension;
                let failure = |e: SqliteOpenError| {
                    ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                };
                return self.0.with_tenant_reader(ctx,failure,move |conn,ctx|{
                    let data=conn.query_row("SELECT persona_id,branch,tax_confirmed_at,tax_confirmed_by,egrul_enrichment_pending,demo_dirty_ops_cnt FROM sys_onboarding_state WHERE tenant_id=?1 AND org_id=?2 AND actor_id=?3",
                        (ctx.tenant_id.as_str(),ctx.org_id.as_str(),ctx.actor_id.as_str()),
                        |r|Ok(serde_json::json!({"persona":r.get::<_,String>(0)?,"branch":r.get::<_,String>(1)?,
                            "confirmedAt":r.get::<_,Option<i64>>(2)?,"confirmedBy":r.get::<_,Option<String>>(3)?,
                            "pending":r.get::<_,bool>(4)?,"demoOps":r.get::<_,i64>(5)?}))).optional()
                        .map_err(|e|failure(SqliteOpenError::Backend(e.to_string())))?.unwrap_or_else(||serde_json::json!({}));
                    Ok(QueryPage{data,next_cursor:None})
                }).await;
            }
            use aifina_store_sqlite::adapters::finbridge;
            if q.view_key == finbridge::service::LOOKUP {
                return finbridge::read_local(&self.0, ctx, q.filters).await;
            }
            use aifina_store_sqlite::adapters::legal_evidence;
            if legal_evidence::query_ability(&q.view_key).is_some() {
                return self
                    .0
                    .with_tenant_reader(
                        ctx,
                        aifina_store_sqlite::adapters::hitl::invalid,
                        move |tx, ctx| legal_evidence::read(tx, ctx, q),
                    )
                    .await;
            }
            use aifina_store_sqlite::adapters::scenario::sibling;
            if sibling::view(&q.view_key) {
                let raw = aifina_core::canonicalize_jcs_string(&q.filters)
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?;
                return self
                    .0
                    .with_tenant_reader(
                        ctx,
                        aifina_store_sqlite::adapters::hitl::invalid,
                        move |tx, ctx| {
                            let now = jiff::Timestamp::now().as_millisecond();
                            sibling::read(tx, ctx, &q.view_key, &raw, now)
                        },
                    )
                    .await;
            }
            if q.view_key == aifina_store_sqlite::adapters::agent_events::LOOKUP {
                aifina_store_sqlite::adapters::agent_events::authorize_lookup()?;
                return self
                    .0
                    .with_tenant_reader(
                        ctx,
                        |e| ProblemDetails::from_code("aifina.agent.storage_failed", e.to_string()),
                        move |tx, ctx| {
                            aifina_store_sqlite::adapters::agent_events::lookup(
                                tx,
                                ctx,
                                q.filters["event"].as_str().unwrap_or(""),
                            )
                        },
                    )
                    .await;
            }
            if q.view_key == aifina_store_sqlite::adapters::journal::analytics::VIEW
                || aifina_store_sqlite::adapters::reports::registered(&q.view_key)
            {
                return aifina_store_sqlite::adapters::journal::analytics::read(&self.0, ctx, q)
                    .await;
            }
            let read_failure = |e: SqliteOpenError| {
                ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
            };
            let tax = aifina_store_sqlite::adapters::tax::query_ability(&q.view_key).is_some();
            let ru_vat =
                aifina_store_sqlite::adapters::ru_vat::query_ability(&q.view_key).is_some();
            let ru_regimes =
                aifina_store_sqlite::adapters::ru_regimes::query_ability(&q.view_key).is_some();
            let migration = aifina_migration::opening::view(&q.view_key);
            if migration
                || tax
                || ru_vat
                || ru_regimes
                || aifina_store_sqlite::adapters::payroll::reads::query_ability(&q.view_key)
                    .is_some()
            {
                let (key, filters) = (q.view_key, q.filters);
                let now_ms = jiff::Timestamp::now().as_millisecond();
                if matches!(
                    key.as_str(),
                    "hr.pii_vault.reveal" | "payroll.register.read"
                ) {
                    let mut tx = self.0.begin_immediate_write().await.map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                    })?;
                    aifina_ports::DualDbSqlTx::verify_org(&mut tx, ctx).await?;
                    let page = {
                        let conn = tx.conn().map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_write_failed",
                                e.to_string(),
                            )
                        })?;
                        aifina_store_sqlite::adapters::payroll::reads::query(
                            conn, ctx, &key, &filters, now_ms,
                        )?
                    };
                    tx.commit().map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                    })?;
                    return Ok(page);
                }
                return self
                    .0
                    .with_tenant_reader(ctx, read_failure, move |tx, ctx| {
                        if migration {
                            aifina_store_sqlite::adapters::onec_import::query(
                                tx, ctx, &key, &filters,
                            )
                        } else if tax {
                            aifina_store_sqlite::adapters::tax::query(
                                tx, ctx, &key, &filters, now_ms,
                            )
                        } else if ru_vat {
                            aifina_store_sqlite::adapters::ru_vat::query(tx, ctx, &key, &filters)
                        } else if ru_regimes {
                            aifina_store_sqlite::adapters::ru_regimes::query(
                                tx, ctx, &key, &filters,
                            )
                        } else {
                            aifina_store_sqlite::adapters::payroll::reads::query(
                                tx, ctx, &key, &filters, now_ms,
                            )
                        }
                    })
                    .await;
            }
            let filters_json = aifina_core::canonicalize_jcs_string(&q.filters).map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            })?;
            let (view_key, sandbox) =
                aifina_studio::application::overlay_sandbox::local_operation(&q.view_key);
            let view = aifina_ledger::adapters::queries::query(view_key, &filters_json)?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.metadata.unknown_operation",
                        "Unknown metadata view",
                    )
                    .with_status(404)
                })?;
            self.0
                .with_tenant_reader(ctx, read_failure, move |tx, ctx| {
                    aifina_store_sqlite::adapters::metadata::query_metadata(tx, ctx, sandbox, view)
                })
                .await
        })
    }
}
