//! Read a single registered subscription without creating it.
use super::{
    service::{self, Service},
    *,
};
use crate::standalone_db_opener::{SqliteLifecycleHost, SqliteOpenError};
use aifina_ports::QueryPage;
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Cutoff {
    #[serde(default)]
    progress_only: bool,
    cursor: Option<i64>,
    effect_version: Option<i64>,
    source_fact_ref: Option<String>,
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    async fn lookup(&mut self, source: &Service, filters: Value) -> Result<QueryPage> {
        let q: Cutoff = serde_json::from_value(filters).map_err(invalid)?;
        let b = source.binding();
        let stream = self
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
            .await?;
        let data = if let Some(row) = stream.first() {
            let stream = &row["id"];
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
            let cursor = q.cursor.unwrap_or(p.processed);
            let version = q.effect_version.unwrap_or(p.version);
            if !(0..=p.processed).contains(&cursor) || !(0..=p.version).contains(&version) {
                return Err(invalid("cutoff outside subscription history"));
            }
            let lines = if let Some(reference) = q.source_fact_ref {
                let owner=self.rows("SELECT stream_id FROM finbridge_inbox_fact WHERE tenant_id=$1 AND org_id=$2 AND source_fact_ref=$3",[reference.as_str().into()]).await?;
                if owner.first().is_some_and(|r| r["stream_id"] == *stream) {
                    self.provenance(&reference, cursor, version).await?
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            json!({"streamId":stream,"processed":p.processed.to_string(),"pending":p.pending.to_string(),
                   "confirmed":p.confirmed.to_string(),"effectVersion":p.version.to_string(),
                   "openings":self.open_at(stream,cursor,version).await?,"lines":lines})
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
        self.lookup(&service, filters).await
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
            store.lookup(&source, filters).await
        }
        .now_or_never()
        .ok_or_else(|| invalid("SQLite read yielded"))
        .and_then(|r| r))
    })
    .await
    .map_err(invalid)?
}
