//! Wake the post-commit relay for this tenant using the configured controlled egress gateway.
use crate::{adapters::payroll_egress::PayrollGateway, router::ApiState};
use aifina_core::{OrgId, ProblemDetails, TaxId, TenantCtx};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse, QueryRequest};
use aifina_store_pg::adapters::ru_tks::PgDeliveryStore;
use aifina_store_sqlite::engines::tks::delivery::{Operators, deliver};
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    gateway_config: PathBuf,
    operators: Operators,
}
/// Only the fixed destinations in the local operator configuration can reach the mTLS gateway.
struct Gateway(PayrollGateway, Operators);
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let endpoint = match r.connector_key.as_str() {
                "KONTUR_EXTERN" => Some(&self.1.kontur),
                "ASTRAL_PLATFORM" => self.1.astral.as_ref(),
                _ => None,
            };
            if !endpoint.is_some_and(|e| {
                e.uri == r.target_uri && Some(e.pin.as_str()) == r.tls_pin_sha256.as_deref()
            }) {
                return Err(ProblemDetails::from_code(
                    "aifina.tks.egress_denied",
                    "unconfigured TKS destination",
                )
                .with_status(403));
            }
            self.0.forward(r).await
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        self.0.lookup_delivery_receipt(org, key)
    }
}
/// Safe operational status emitted after a TKS worker wake attempt (never includes secrets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TksWorkerOutcome {
    /// Operator configuration path is unset; zero egress calls attempted.
    ConfigMissing {
        /// Check timestamp (epoch ms).
        checked_at_ms: i64,
    },
    /// Operator configuration is unreadable, malformed, or points to an unsupported gateway.
    ConfigInvalid {
        /// Safe error code (`aifina.tks.config`).
        code: String,
        /// Check timestamp (epoch ms).
        checked_at_ms: i64,
    },
    /// Transient poll, store, or egress failure; queue remains intact for retry.
    TemporaryFailure {
        /// Safe error code.
        code: String,
        /// Check timestamp (epoch ms).
        checked_at_ms: i64,
    },
    /// All pages traversed cleanly.
    Drained {
        /// Check timestamp (epoch ms).
        checked_at_ms: i64,
        /// Number of pages fetched from `ru.tks.outbox.page`.
        pages_read: usize,
        /// Unique items inspected across all pages.
        items_inspected: usize,
        /// Pending items attempted for outbound delivery (0 when `outbound = false`).
        attempted_count: usize,
        /// Whether every page up to the tail was observed.
        complete: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutboxPage {
    items: Vec<OutboxRow>,
    next_cursor: Option<String>,
    has_more: bool,
}

#[derive(Deserialize)]
struct OutboxRow {
    id: TaxId,
    state: String,
}

fn classify_config_path(
    path: Option<&std::ffi::OsStr>,
    now_ms: i64,
) -> Result<Config, TksWorkerOutcome> {
    let Some(raw) = path else {
        return Err(TksWorkerOutcome::ConfigMissing {
            checked_at_ms: now_ms,
        });
    };
    let bytes = std::fs::read(raw).map_err(|_| TksWorkerOutcome::ConfigInvalid {
        code: "aifina.tks.config_unreadable".into(),
        checked_at_ms: now_ms,
    })?;
    serde_json::from_slice(&bytes).map_err(|_| TksWorkerOutcome::ConfigInvalid {
        code: "aifina.tks.config_invalid".into(),
        checked_at_ms: now_ms,
    })
}

async fn drain_outbox_pages<F, Fut>(
    reads: &dyn aifina_ports::SemanticQuery,
    ctx: &TenantCtx,
    page_size: u32,
    outbound: bool,
    now_ms: i64,
    mut on_pending: F,
) -> Result<TksWorkerOutcome, ProblemDetails>
where
    F: FnMut(TaxId) -> Fut,
    Fut: std::future::Future<Output = Result<(), ProblemDetails>>,
{
    let mut after_id: Option<String> = None;
    let mut seen = std::collections::BTreeSet::new();
    let mut pages_read = 0usize;
    let mut items_inspected = 0usize;
    let mut attempted_count = 0usize;

    loop {
        let mut filters = serde_json::json!({ "limit": page_size });
        if let Some(cur) = &after_id {
            filters["afterId"] = serde_json::Value::String(cur.clone());
        }
        let page_raw = reads
            .execute(
                ctx,
                QueryRequest {
                    view_key: "ru.tks.outbox.page".into(),
                    filters,
                    limit: page_size,
                    cursor: after_id.clone(),
                },
            )
            .await?;
        let page: OutboxPage = serde_json::from_value(page_raw.data).map_err(|_| {
            ProblemDetails::from_code("aifina.tks.store", "invalid outbox page projection")
        })?;
        pages_read += 1;

        for row in page.items {
            if !seen.insert(row.id.clone()) {
                continue;
            }
            items_inspected += 1;
            if outbound && matches!(row.state.as_str(), "SENT" | "QUEUED") {
                attempted_count += 1;
                if let Err(e) = on_pending(row.id.clone()).await {
                    tracing::warn!(submission=%row.id,code=%e.code,"TKS delivery requires reconciliation");
                }
            }
        }

        if !page.has_more {
            return Ok(TksWorkerOutcome::Drained {
                checked_at_ms: now_ms,
                pages_read,
                items_inspected,
                attempted_count,
                complete: true,
            });
        }
        let Some(next) = page.next_cursor else {
            return Err(ProblemDetails::from_code(
                "aifina.tks.incomplete_page",
                "outbox reported hasMore without nextCursor",
            ));
        };
        if after_id.as_deref() == Some(next.as_str()) || next.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.tks.cursor_stalled",
                "outbox pagination cursor did not advance",
            ));
        }
        after_id = Some(next);
    }
}

pub(super) fn wake(state: Arc<ApiState>, ctx: TenantCtx, outbound: bool) {
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let Some(path) = std::env::var_os("AIFINA_TKS_OPERATOR_CONFIG") else {
        tracing::info!(org=%ctx.org_id,checked_at_ms=now_ms,"TKS operator configuration missing");
        return;
    };
    tokio::spawn(async move {
        let outcome = aifina_store_pg::with_pg_custody_context(
            ctx.clone(),
            false,
            aifina_store_sqlite::engines::tks::authority::with_signers(
                state.ukep.clone(),
                drain(&state, &ctx, PathBuf::from(path), outbound, now_ms),
            ),
        )
        .await;
        match outcome {
            TksWorkerOutcome::Drained {
                pages_read,
                items_inspected,
                attempted_count,
                ..
            } => {
                tracing::info!(org=%ctx.org_id,pages_read,items_inspected,attempted_count,"TKS queue drained");
            }
            TksWorkerOutcome::ConfigMissing { checked_at_ms } => {
                tracing::info!(org=%ctx.org_id,checked_at_ms,"TKS operator configuration missing");
            }
            TksWorkerOutcome::ConfigInvalid {
                code,
                checked_at_ms,
            } => {
                tracing::warn!(org=%ctx.org_id,code=%code,checked_at_ms,"TKS operator configuration invalid");
            }
            TksWorkerOutcome::TemporaryFailure {
                code,
                checked_at_ms,
            } => {
                tracing::warn!(org=%ctx.org_id,code=%code,checked_at_ms,"TKS delivery pending");
            }
        }
    });
}
async fn drain(
    state: &ApiState,
    ctx: &TenantCtx,
    path: PathBuf,
    outbound: bool,
    now_ms: i64,
) -> TksWorkerOutcome {
    let config = match classify_config_path(Some(path.as_os_str()), now_ms) {
        Ok(cfg) => cfg,
        Err(outcome) => return outcome,
    };
    let gateway = match PayrollGateway::open(&config.gateway_config) {
        Ok(gw) => Gateway(gw, config.operators),
        Err(e) => {
            return TksWorkerOutcome::ConfigInvalid {
                code: e.code,
                checked_at_ms: now_ms,
            };
        }
    };
    if !gateway.1.verification_keys.is_empty()
        && let Err(e) = gateway
            .1
            .poll(
                ctx,
                state.command_bus.as_ref(),
                state.semantic_query.as_ref(),
                &gateway,
                None,
            )
            .await
    {
        tracing::warn!(org=%ctx.org_id,code=%e.code,"TKS inbox pending");
    }
    if !outbound {
        return TksWorkerOutcome::Drained {
            checked_at_ms: now_ms,
            pages_read: 0,
            items_inspected: 0,
            attempted_count: 0,
            complete: true,
        };
    }
    let Some(router) = state.placement_router.as_ref() else {
        return TksWorkerOutcome::TemporaryFailure {
            code: "aifina.tks.store".into(),
            checked_at_ms: now_ms,
        };
    };
    let store = PgDeliveryStore(router, &state.admission_control);
    match drain_outbox_pages(
        state.semantic_query.as_ref(),
        ctx,
        100,
        true,
        now_ms,
        |id| {
            let store = &store;
            let gateway = &gateway;
            let custody = state.custody.as_ref();
            async move {
                deliver(
                    store,
                    ctx,
                    &id,
                    &gateway.1,
                    gateway,
                    custody,
                    jiff::Timestamp::now().as_millisecond(),
                )
                .await
            }
        },
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(e) => TksWorkerOutcome::TemporaryFailure {
            code: e.code,
            checked_at_ms: now_ms,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantId};
    use aifina_ports::{QueryPage, SemanticQuery};
    use std::sync::Mutex;

    struct PagedQuery {
        pages: Vec<serde_json::Value>,
        calls: Mutex<usize>,
    }
    impl SemanticQuery for PagedQuery {
        fn execute<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            _req: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                let mut idx = self
                    .calls
                    .lock()
                    .map_err(|_| ProblemDetails::from_code("test.lock", "poisoned"))?;
                let data = self.pages.get(*idx).cloned().unwrap_or_else(|| {
                    serde_json::json!({"items":[],"nextCursor":null,"hasMore":false,"complete":true})
                });
                *idx += 1;
                Ok(QueryPage {
                    data,
                    next_cursor: None,
                })
            })
        }
    }

    fn test_ctx() -> TenantCtx {
        TenantCtx {
            org_id: OrgId::from_parts(26, 0, 1),
            tenant_id: TenantId::from_parts(26, 0, 1),
            actor_id: ActorId::from_parts(26, 0, 1),
            actor_kind: ActorKind::Human,
            session_id: SessionId::from_parts(1, 0, 1),
            active_role_id: "standalone_owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    #[test]
    fn distinguishes_missing_and_invalid_operator_config() {
        assert_eq!(
            classify_config_path(None, 42).err(),
            Some(TksWorkerOutcome::ConfigMissing { checked_at_ms: 42 })
        );
        let dir = tempfile::tempdir().ok();
        let path = dir.as_ref().map(|d| d.path().join("bad.json"));
        if let Some(p) = &path {
            let _ = std::fs::write(p, b"{not-json");
            assert_eq!(
                classify_config_path(Some(p.as_os_str()), 99).err(),
                Some(TksWorkerOutcome::ConfigInvalid {
                    code: "aifina.tks.config_invalid".into(),
                    checked_at_ms: 99,
                })
            );
        }
    }

    #[tokio::test]
    async fn drains_101_items_across_pages_and_rejects_incomplete_cursor()
    -> Result<(), Box<dyn std::error::Error>> {
        let ids: Vec<String> = (1..=101u64)
            .map(|i| Ok(aifina_core::PrefixedUlid::from_parts("tax", 26, 1, i)?.to_string()))
            .collect::<Result<_, Box<dyn std::error::Error>>>()?;
        let p1_items: Vec<_> = ids[..100]
            .iter()
            .map(|id| serde_json::json!({"id": id, "state": "QUEUED"}))
            .collect();
        // Repeat item #1 as SENT on page 2 to verify deduplication alongside item #101.
        let p2_items = vec![
            serde_json::json!({"id": ids[0], "state": "SENT"}),
            serde_json::json!({"id": ids[100], "state": "QUEUED"}),
        ];
        let reads = PagedQuery {
            pages: vec![
                serde_json::json!({"items": p1_items, "nextCursor": ids[99], "hasMore": true, "complete": false}),
                serde_json::json!({"items": p2_items, "nextCursor": null, "hasMore": false, "complete": true}),
            ],
            calls: Mutex::new(0),
        };
        let delivered = Arc::new(Mutex::new(Vec::<String>::new()));
        let d_ref = delivered.clone();
        let outcome = drain_outbox_pages(&reads, &test_ctx(), 100, true, 500, move |id| {
            let d = d_ref.clone();
            async move {
                if let Ok(mut list) = d.lock() {
                    list.push(id.to_string());
                }
                Ok(())
            }
        })
        .await?;
        assert_eq!(
            outcome,
            TksWorkerOutcome::Drained {
                checked_at_ms: 500,
                pages_read: 2,
                items_inspected: 101,
                attempted_count: 101,
                complete: true,
            }
        );
        assert_eq!(
            delivered.lock().map_err(|_| "lock")?.last(),
            Some(&ids[100])
        );

        // Rollback mode (outbound = false) sends 0 items.
        let reads_ro = PagedQuery {
            pages: vec![
                serde_json::json!({"items": [{"id": ids[100], "state": "QUEUED"}], "nextCursor": null, "hasMore": false, "complete": true}),
            ],
            calls: Mutex::new(0),
        };
        let out_ro = drain_outbox_pages(&reads_ro, &test_ctx(), 100, false, 600, |_| async {
            Err(ProblemDetails::from_code("unexpected", "must not send"))
        })
        .await?;
        assert_eq!(
            out_ro,
            TksWorkerOutcome::Drained {
                checked_at_ms: 600,
                pages_read: 1,
                items_inspected: 1,
                attempted_count: 0,
                complete: true,
            }
        );

        // Incomplete page (hasMore=true, nextCursor=null) fails loudly instead of silently completing.
        let bad_reads = PagedQuery {
            pages: vec![
                serde_json::json!({"items": [], "nextCursor": null, "hasMore": true, "complete": false}),
            ],
            calls: Mutex::new(0),
        };
        let err = drain_outbox_pages(&bad_reads, &test_ctx(), 100, true, 700, |_| async {
            Ok(())
        })
        .await
        .expect_err("incomplete cursor must error");
        assert_eq!(err.code, "aifina.tks.incomplete_page");
        Ok(())
    }
}
