//! Read a single registered subscription without creating it.
use super::{
    service::{self, Service},
    *,
};
use crate::standalone_db_opener::{SqliteLifecycleHost, SqliteOpenError};
use futures_util::FutureExt;
use aifina_ports::QueryPage;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Cursor(#[serde(with = "aifina_bridges::finbridge::cursor_wire")] i64);

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Cutoff {
    #[serde(default)]
    progress_only: bool,
    #[serde(default)]
    owner_only: bool,
    #[serde(default)]
    retained: bool,
    cursor: Option<Cursor>,
    effect_version: Option<Cursor>,
    source_fact_ref: Option<String>,
    quarantine_reason: Option<String>,
    currency: Option<aifina_core::CurrencyCode>,
    chart_on: Option<aifina_core::BusinessDate>,
    due_on: Option<aifina_core::BusinessDate>,
}

fn validate_reason_filter(reason: &str) -> Result<()> {
    if matches!(
        reason,
        "UNKNOWN_SCHEMA_VERSION"
            | "MISSING_ORIGINAL_FACT_REF"
            | "PAYLOAD_CONFLICT_SAME_FACT_REF"
            | "VAT_HINT_MISMATCH"
            | "DIGEST_MISMATCH"
            | "UNMAPPED_ORG"
    ) {
        Ok(())
    } else {
        Err(invalid("unknown quarantine reason filter"))
    }
}

fn responsible_role(reason: &str) -> Option<&'static str> {
    match reason {
        "UNKNOWN_SCHEMA_VERSION" => Some("integrator"),
        "MISSING_ORIGINAL_FACT_REF" => Some("accountant"),
        "PAYLOAD_CONFLICT_SAME_FACT_REF" => Some("source_owner"),
        "VAT_HINT_MISMATCH" => Some("methodologist"),
        _ => None,
    }
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    pub(super) async fn existing_stream(&mut self, source: &Service) -> Result<Option<String>> {
        let b = source.binding();
        Ok(self
            .rows(
                include_str!("../../../sql/finbridge/find_subscription.sql"),
                [
                    b.tenant_ref,
                    b.installation,
                    b.environment,
                    b.seller,
                    b.subscriber,
                ]
                .map(Param::from),
            )
            .await?
            .pop()
            .and_then(|mut row| row.remove("id")))
    }

    async fn lookup(
        &mut self,
        ctx: &TenantCtx,
        source: &Service,
        filters: Value,
        local: bool,
    ) -> Result<QueryPage> {
        let q: Cutoff = serde_json::from_value(filters).map_err(invalid)?;
        if let Some(reason) = q.quarantine_reason.as_deref() {
            validate_reason_filter(reason)?;
        }
        if let Some(date) = q.chart_on {
            return Ok(QueryPage {
                data: self.chart(date).await?,
                next_cursor: None,
            });
        }
        if q.retained {
            source.authorize_delivery(ctx)?;
        }
        let stream = self.existing_stream(source).await?;
        let data = if q.retained {
            if let Some(id) = &stream
                && let Some(slot) = self.slot(id, ctx).await?
            {
                slot.resume()
            } else {
                self.legacy_selection(stream.as_deref(), source, ctx, local)
                    .await?
                    .map_or(Value::Null, |c| json!({"collection":c}))
            }
        } else if let Some(stream) = stream.as_deref() {
            let p = self
                .progress(stream)
                .await?
                .ok_or_else(|| invalid("missing progress"))?;
            if q.progress_only {
                return Ok(QueryPage {
                    data: json!({"processed":p.processed.to_string(),
                    "pending":p.pending.to_string(), "confirmed":p.confirmed.to_string()}),
                    next_cursor: None,
                });
            }
            let owner_lease = self.owner_lease(stream).await?;
            if q.owner_only {
                let history = self.owner_history(stream).await?;
                return Ok(QueryPage {
                    data: json!({
                        "streamId": stream,
                        "processed": p.processed.to_string(),
                        "pending": p.pending.to_string(),
                        "confirmed": p.confirmed.to_string(),
                        "effectVersion": p.version.to_string(),
                        "ownerLease": owner_lease,
                        "history": history,
                    }),
                    next_cursor: None,
                });
            }
            let cursor = q.cursor.map_or(p.processed, |n| n.0);
            let version = q.effect_version.map_or(p.version, |n| n.0);
            if !(0..=p.processed).contains(&cursor) || !(0..=p.version).contains(&version) {
                return Err(invalid("cutoff outside subscription history"));
            }
            let lines = if let Some(reference) = q.source_fact_ref {
                let owner=self.rows("SELECT stream_id FROM finbridge_inbox_fact WHERE tenant_id=$1 AND org_id=$2 AND source_fact_ref=$3",[reference.as_str().into()]).await?;
                if owner.first().is_some_and(|r| r["stream_id"] == stream) {
                    self.provenance(&reference, cursor, version).await?
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            let evidence = if let Some(c) = q.currency {
                self.reconciliation(stream, c, cursor, version).await?
            } else {
                None
            };
            let due = if let Some(date) = q.due_on {
                self.rows("SELECT i.source_fact_ref,i.recognition_date FROM finbridge_installment i JOIN finbridge_inbox_fact f ON f.tenant_id=i.tenant_id AND f.org_id=i.org_id AND f.source_fact_ref=i.source_fact_ref WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.stream_id=$3 AND i.pending_minor>0 AND i.recognition_date<=$4 ORDER BY i.recognition_date,i.source_fact_ref",[stream.into(),date.to_string().into()]).await?
            } else {
                Vec::new()
            };
            let tail = self.tail(stream).await?;
            let lag = tail.saturating_sub(p.processed).max(0);
            let three_way = if let Some(row) = &evidence {
                if let Some(raw) = row.get("three_way_jcs") {
                    serde_json::from_str::<Value>(raw).map_err(invalid)?
                } else {
                    checkpoint::legacy_three_way_json()
                }
            } else {
                Value::Null
            };
            let status = if q.currency.is_none() {
                None
            } else if let Some(row) = &evidence {
                if let Some(tw_status) = three_way
                    .get("status")
                    .and_then(Value::as_str)
                    .filter(|_| row.contains_key("three_way_jcs"))
                {
                    Some(match tw_status {
                        "DRIFT_DETECTED" => "DRIFT_DETECTED",
                        "INCOMPLETE_TWO_OF_THREE" | "UNVERIFIED_RULE_PENDING" => {
                            "SUBLEDGER_SYNC_STALE"
                        }
                        "VERIFIED"
                            if row["authenticated"] == "1"
                                && three_way["cutoverAllowed"] == true
                                && three_way["methodologistApproved"] == true
                                && three_way["deltaReceivables"] == "0"
                                && three_way["deltaUnappliedCash"] == "0"
                                && three_way["deltaExposures"] == "0"
                                && three_way["exposureDiffs"]
                                    .as_array()
                                    .is_some_and(Vec::is_empty)
                                && lag == 0 =>
                        {
                            "VERIFIED"
                        }
                        _ => "SUBLEDGER_SYNC_STALE",
                    })
                } else {
                    Some(if row["authenticated"] != "1" {
                        "SUBLEDGER_SYNC_STALE"
                    } else if row["delta_6201"] != "0" || row["delta_6202"] != "0" {
                        "DRIFT_DETECTED"
                    } else if lag > 0 {
                        "SUBLEDGER_SYNC_STALE"
                    } else {
                        "VERIFIED"
                    })
                }
            } else {
                Some("SUBLEDGER_SYNC_STALE")
            };
            let mut openings = self.open_at(stream, cursor, version).await?;
            if let Some(reason) = q.quarantine_reason.as_deref() {
                openings.retain(|row| {
                    row.get("quarantine_reason_code").map(String::as_str) == Some(reason)
                });
            }
            for row in &mut openings {
                if let Some(role) = row
                    .get("quarantine_reason_code")
                    .and_then(|code| responsible_role(code))
                {
                    row.insert("responsible_role".into(), role.into());
                }
            }
            json!({"due":due,"syncStatus":status,"lag":lag.to_string(),"knownTail":tail.to_string(),"checkpoint":evidence,"threeWay":three_way,"ownerLease":owner_lease,"cutoff":{"cursor":cursor.to_string(),"effectVersion":version.to_string()},"streamId":stream,"processed":p.processed.to_string(),"pending":p.pending.to_string(),
                   "confirmed":p.confirmed.to_string(),"effectVersion":p.version.to_string(),
                   "openings":openings,"lines":lines})
        } else {
            Value::Null
        };
        Ok(QueryPage {
            data,
            next_cursor: None,
        })
    }

    /// The caller has already entered the service scope on the routed transaction.
    pub async fn read_effects(&mut self, ctx: &TenantCtx, filters: Value) -> Result<QueryPage> {
        let service = service::current(ctx, service::LOOKUP)?;
        self.lookup(ctx, &service, filters, false).await
    }
}

/// Open one consistent local reader after capturing service authority on its originating task.
pub async fn read_local(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    filters: Value,
) -> Result<QueryPage> {
    let source = service::current(ctx, service::LOOKUP)?;
    let ctx = ctx.clone();
    host.with_reader(move |conn| {
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
        Ok(async {
            let mut store =
                FinBridgeStore::bind(super::super::tax::transaction::Transaction(&tx), &ctx)
                    .await?;
            store.lookup(&ctx, &source, filters, true).await
        }
        .now_or_never()
        .ok_or_else(|| invalid("SQLite read yielded"))
        .and_then(|r| r))
    })
    .await
    .map_err(invalid)?
}
