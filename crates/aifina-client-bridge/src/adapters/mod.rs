//! Native semantic query adapter, host payroll handler wiring, PII receipt redaction,
//! and pre-TX controlled egress verification for the encrypted standalone store.

use std::future::Future;
use std::sync::Arc;

use aifina_config_payroll::adapters::PayrollHandler;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::ports::payroll::{PayrollCommandHandler, uses_controlled_egress};
use aifina_ports::{BoxFuture, EgressPort, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::standalone_db_opener::{SqliteLifecycleHost, SqliteOpenError};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};

tokio::task_local! {
    static SCOPED_LOCAL_EGRESS: Arc<dyn EgressPort>;
}

/// Runs `fut` with a task-scoped controlled [`EgressPort`] for standalone local commands
/// (e.g. FNS NPD receipt confirmation & SFR EFS-1 delivery). Without a bound egress port,
/// outbound verification commands fail closed with `503`.
pub fn with_local_egress_port<F>(
    egress: Arc<dyn EgressPort>,
    fut: F,
) -> impl Future<Output = F::Output>
where
    F: Future,
{
    SCOPED_LOCAL_EGRESS.scope(egress, fut)
}

pub(crate) fn current_local_egress() -> Option<Arc<dyn EgressPort>> {
    SCOPED_LOCAL_EGRESS.try_with(Arc::clone).ok()
}

/// Derives host-bound HR vault, step-up proof, and egress attestation keys from the standalone authority key.
#[must_use]
pub(crate) fn build_payroll_handler(host_secret: &[u8; 32]) -> Arc<dyn PayrollCommandHandler> {
    let handler = PayrollHandler::for_local_core(HrVaultKeys::derive_from_host_secret(host_secret));
    match current_local_egress() {
        Some(eg) => Arc::new(handler.with_egress(eg)),
        None => Arc::new(handler),
    }
}

/// Redacts sensitive HR PII fields before storing `local_cmd_receipt.payload_jcs`, preserving
/// exact idempotency replay and conflict detection via a host-keyed HMAC-SHA256 digest + opaque IDs.
pub(crate) fn redact_receipt_payload_jcs<'a>(
    cmd_key: &str,
    raw_jcs: &'a str,
    payload: &Value,
    host_secret: Option<&[u8; 32]>,
    org_id: &str,
) -> Result<std::borrow::Cow<'a, str>, ProblemDetails> {
    let has_pii = matches!(
        cmd_key,
        "hr.order.hire" | "hr.efs1.submit_signed" | "payroll.npd.confirm_receipt"
    ) || payload.as_object().is_some_and(|m| {
        m.contains_key("snilsRaw")
            || m.contains_key("innRaw")
            || m.contains_key("fullNamePii")
            || m.contains_key("operationalContactPii")
    });
    if !has_pii {
        return Ok(std::borrow::Cow::Borrowed(raw_jcs));
    }
    let Some(sec) = host_secret else {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.handler_not_configured",
            "host authority key required to redact sensitive HR receipt payload",
        )
        .with_status(503));
    };
    let mut kh = Sha256::new();
    kh.update(b"aifina.sqlite.receipt_pii_key.v1|");
    kh.update(sec);
    kh.update(b"|");
    kh.update(org_id.as_bytes());
    let key: [u8; 32] = kh.finalize().into();
    let mut mac = <Hmac<Sha256>>::new_from_slice(&key).map_err(|e| {
        ProblemDetails::from_code("aifina.core.crypto_error", e.to_string()).with_status(500)
    })?;
    mac.update(org_id.as_bytes());
    mac.update(b"|");
    mac.update(cmd_key.as_bytes());
    mac.update(b"|");
    mac.update(raw_jcs.as_bytes());
    let digest = hex::encode(mac.finalize().into_bytes());
    let mut red = serde_json::Map::new();
    red.insert("sensitivePayloadRedacted".into(), Value::Bool(true));
    red.insert("requestDigestHmac".into(), Value::String(digest));
    if let Some(obj) = payload.as_object() {
        for k in [
            "directionId",
            "staffingSlotId",
            "signedEventId",
            "employmentKind",
            "hiredOn",
        ] {
            if let Some(v) = obj.get(k) {
                red.insert(k.into(), v.clone());
            }
        }
    }
    canonicalize_jcs_string(&red)
        .map(std::borrow::Cow::Owned)
        .map_err(|e| ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string()))
}

/// Runs optional pre-TX controlled egress verification strictly BEFORE opening SQLite write TX,
/// skipping outbound egress if `(org_id, idempotency_key)` is already committed in `local_cmd_receipt`.
#[expect(
    clippy::too_many_arguments,
    reason = "preparation uses the same host, license, identity and command as the business transaction"
)]
pub(crate) async fn pre_tx_prepare_payroll(
    host: &SqliteLifecycleHost,
    entitlement: Option<&aifina_store_sqlite::licensing::SqliteEntitlementStore>,
    host_secret: Option<&[u8; 32]>,
    ctx: &TenantCtx,
    key: &str,
    idempotency_key: &str,
    payload: &Value,
    payload_jcs: &str,
    now_ms: i64,
) -> Result<Option<Value>, ProblemDetails> {
    if !uses_controlled_egress(key) {
        return Ok(None);
    }
    let Some(sec) = host_secret else {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.handler_not_configured",
            "authority key missing for standalone payroll command",
        )
        .with_status(503));
    };
    let handler = build_payroll_handler(sec);
    let claims = aifina_store_sqlite::adapters::payroll::delivery::SqliteDeliveryClaims::new(
        host,
        ctx,
        idempotency_key,
    );
    if claims
        .preflight(handler.as_ref(), entitlement, key, payload, now_ms / 1000)
        .await?
    {
        return Ok(None);
    }
    match handler
        .pre_tx_prepare(ctx, key, payload_jcs, now_ms, &claims)
        .await?
    {
        Some(prepared) => Ok(Some(serde_json::from_str(&prepared).map_err(|e| {
            ProblemDetails::from_code("aifina.payroll.invalid_prepared_payload", e.to_string())
        })?)),
        None => Ok(None),
    }
}

pub(crate) fn native_request(
    view_key: String,
    raw: &str,
    report: bool,
) -> Result<QueryRequest, serde_json::Error> {
    if !report {
        let limit = if view_key == aifina_store_sqlite::adapters::journal::analytics::VIEW {
            5000
        } else {
            1
        };
        return Ok(QueryRequest {
            view_key,
            filters: serde_json::from_str(raw)?,
            cursor: None,
            limit,
        });
    }
    #[derive(serde::Deserialize)]
    struct Page {
        limit: Option<u32>,
        cursor: Option<String>,
        #[serde(flatten)]
        filters: serde_json::Map<String, Value>,
    }
    let page: Page = serde_json::from_str(raw)?;
    Ok(QueryRequest {
        view_key,
        filters: Value::Object(page.filters),
        limit: page.limit.unwrap_or(5000),
        cursor: page.cursor,
    })
}

pub(crate) struct NativeSemanticQuery(pub(crate) Arc<SqliteLifecycleHost>);

impl SemanticQuery for NativeSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            use aifina_store_sqlite::adapters::finbridge;
            if q.view_key == finbridge::service::LOOKUP {
                return finbridge::read_local(&self.0, ctx, q.filters).await;
            }
            use aifina_store_sqlite::adapters::legal_evidence;
            if legal_evidence::query_ability(&q.view_key).is_some() {
                let ctx = ctx.clone();
                return self
                    .0
                    .with_reader(move |conn| {
                        let tx = conn
                            .unchecked_transaction()
                            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                        Ok(legal_evidence::read(&tx, &ctx, q))
                    })
                    .await
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?;
            }
            use aifina_store_sqlite::adapters::scenario::sibling;
            if sibling::view(&q.view_key) {
                let ctx = ctx.clone();
                let raw = aifina_core::canonicalize_jcs_string(&q.filters)
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?;
                return self
                    .0
                    .with_reader(move |db| {
                        let tx = db
                            .unchecked_transaction()
                            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                        let now = jiff::Timestamp::now().as_millisecond();
                        Ok(sibling::read(&tx, &ctx, &q.view_key, &raw, now))
                    })
                    .await
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?;
            }
            if q.view_key == aifina_store_sqlite::adapters::agent_events::LOOKUP {
                aifina_store_sqlite::adapters::agent_events::authorize_lookup()?;
                let ctx = ctx.clone();
                return self
                    .0
                    .with_reader(move |db| {
                        Ok(aifina_store_sqlite::adapters::agent_events::lookup(
                            db,
                            &ctx,
                            q.filters["event"].as_str().unwrap_or(""),
                        ))
                    })
                    .await
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.agent.storage_failed", e.to_string())
                    })?;
            }
            if q.view_key == aifina_store_sqlite::adapters::journal::analytics::VIEW
                || aifina_store_sqlite::adapters::reports::registered(&q.view_key)
            {
                return aifina_store_sqlite::adapters::journal::analytics::read(&self.0, ctx, q)
                    .await;
            }
            let map_err =
                |e: aifina_store_sqlite::rusqlite::Error| SqliteOpenError::Backend(e.to_string());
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
                let (ctx_c, key, filters) = (ctx.clone(), q.view_key.clone(), q.filters.clone());
                let now_ms = jiff::Timestamp::now().as_millisecond();
                if matches!(
                    key.as_str(),
                    "hr.pii_vault.reveal" | "payroll.register.read"
                ) {
                    let tx = self.0.begin_immediate_write().await.map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                    })?;
                    let page = {
                        let conn = tx.conn().map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.infra.sqlite_write_failed",
                                e.to_string(),
                            )
                        })?;
                        aifina_store_sqlite::adapters::payroll::reads::query(
                            conn, &ctx_c, &key, &filters, now_ms,
                        )?
                    };
                    tx.commit().map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
                    })?;
                    return Ok(page);
                }
                return self
                    .0
                    .with_reader(move |conn| {
                        let tx = conn.unchecked_transaction().map_err(map_err)?;
                        let page = if migration {
                            aifina_store_sqlite::adapters::onec_import::query(
                                &tx, &ctx_c, &key, &filters,
                            )
                        } else if tax {
                            aifina_store_sqlite::adapters::tax::query(
                                &tx, &ctx_c, &key, &filters, now_ms,
                            )
                        } else if ru_vat {
                            aifina_store_sqlite::adapters::ru_vat::query(
                                &tx, &ctx_c, &key, &filters,
                            )
                        } else if ru_regimes {
                            aifina_store_sqlite::adapters::ru_regimes::query(
                                &tx, &ctx_c, &key, &filters,
                            )
                        } else {
                            aifina_store_sqlite::adapters::payroll::reads::query(
                                &tx, &ctx_c, &key, &filters, now_ms,
                            )
                        };
                        tx.commit().map_err(map_err)?;
                        Ok(page)
                    })
                    .await
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                    })?;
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
            let ctx = ctx.clone();
            self.0
                .with_reader(move |conn| {
                    let tx = conn.unchecked_transaction().map_err(map_err)?;
                    let page = aifina_store_sqlite::adapters::metadata::query_metadata(
                        &tx, &ctx, sandbox, view,
                    );
                    tx.commit().map_err(map_err)?;
                    Ok(page)
                })
                .await
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                })?
        })
    }
}

pub(crate) fn receipt_data(
    key: &str,
    raw: Option<&str>,
    mut metadata: serde_json::Value,
) -> Result<serde_json::Value, ProblemDetails> {
    if let Some(raw) = raw {
        aifina_store_sqlite::adapters::tax::check_receipt(key, raw)?;
        let result: serde_json::Map<String, serde_json::Value> = serde_json::from_str(raw)
            .map_err(|e| ProblemDetails::from_code("aifina.tax.invalid_receipt", e.to_string()))?;
        if let Some(fields) = metadata.as_object_mut() {
            fields.extend(result);
        }
    }
    Ok(metadata)
}

/// Process standalone projections while this verified writer is open.
pub(crate) fn start_rollups(
    host: &Arc<SqliteLifecycleHost>,
    org: &aifina_core::OrgId,
    authority: &Arc<
        std::sync::RwLock<aifina_store_sqlite::local_authority_anchor::LocalAuthorityAnchor>,
    >,
) {
    if host.is_read_only() {
        return;
    }
    let host = Arc::downgrade(host);
    let authority = Arc::downgrade(authority);
    let org = org.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let (Some(host), Some(authority)) = (host.upgrade(), authority.upgrade()) else {
                break;
            };
            let tx = match host.begin_immediate_write().await {
                Ok(tx) => tx,
                Err(SqliteOpenError::Unavailable) => continue,
                Err(error) => {
                    tracing::warn!(%error,"standalone rollup writer unavailable");
                    continue;
                }
            };
            let Ok(anchor) = authority.read() else { break };
            if anchor.assert_write_allowed().is_err() {
                break;
            }
            if let Err(error) =
                aifina_store_sqlite::adapters::journal::analytics::compact(&tx, &org)
                    .and_then(|_| {
                        aifina_store_sqlite::adapters::metadata::studio_index::build(
                            tx.conn()?,
                            org.as_str(),
                        )
                        .map_err(|e| SqliteOpenError::Backend(e.to_string()))
                    })
                    .and_then(|_| tx.commit())
            {
                tracing::warn!(%error,"standalone rollup compaction failed");
            }
        }
    });
}

#[test]
fn receipt_reuses_public_json_and_redacts_sensitive_fields()
-> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    use std::borrow::Cow;
    let ordinary = json!({"name":"Operations"});
    let raw = canonicalize_jcs_string(&ordinary)?;
    let public = redact_receipt_payload_jcs("org.direction.create", &raw, &ordinary, None, "org")?;
    assert!(matches!(public,Cow::Borrowed(value) if value.as_ptr()==raw.as_ptr()));
    let private = json!({"directionId":"a","snilsRaw":"private"});
    let raw = canonicalize_jcs_string(&private)?;
    let redact = |org: &str| {
        redact_receipt_payload_jcs("hr.order.hire", &raw, &private, Some(&[57; 32]), org)
    };
    let sealed = redact("a")?;
    assert_eq!(sealed, redact("a")?);
    assert_ne!(sealed, redact("b")?);
    let value: Value = serde_json::from_str(&sealed)?;
    assert_eq!(value["directionId"], "a");
    assert_eq!(value["sensitivePayloadRedacted"], true);
    assert_eq!(value["requestDigestHmac"].as_str().map(str::len), Some(64));
    assert!(value.get("snilsRaw").is_none());
    assert_eq!(sealed, canonicalize_jcs_string(&value)?);
    Ok(())
}
