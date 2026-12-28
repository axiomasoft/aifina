use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{BusinessDate, CurrencyCode, Money, TenantCtx};
use aifina_ledger::{
    adapters::{journal_queries::JournalQuery, queries::MetadataQuery},
    domain::registers::{Checkpoint, balance_as_of},
};
use aifina_ports::{QueryPage, ports::temporal::TemporalRepository};
use serde_json::{Value, json};
/// Execute one typed query on the selected tenant connection.
pub async fn query_metadata(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    sandbox: bool,
    query: MetadataQuery,
) -> Result<QueryPage, ProblemDetails> {
    // Settlement lists and the VAT register are keyset-paginated, so they return the cursor along
    // with the rows.
    let query = match query {
        MetadataQuery::Journal(JournalQuery::VatRegister(f)) => {
            return crate::adapters::periods::reads::read_vat_register(conn, ctx, &f).await;
        }
        MetadataQuery::Settlement(q) => {
            let page = crate::adapters::settlement::query(conn, ctx, q).await?;
            return Ok(QueryPage {
                data: page.data,
                next_cursor: page.next_cursor,
            });
        }
        other => other,
    };
    let mut repo = Repository {
        conn,
        ctx,
        now: 0,
        sandbox,
    };
    let data = repo.read(query).await?;
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
impl Repository<'_> {
    async fn read(&mut self, query: MetadataQuery) -> Result<Value, ProblemDetails> {
        match query {
            MetadataQuery::DirectionTree(id) => {
                let ids = sqlx::query_scalar::<_, String>(include_str!(
                    "../../../sql/queries/metadata/direction_tree.sql"
                ))
                .bind(self.ctx.org_id.as_str())
                .bind(id.as_str())
                .bind(self.ctx.visible_direction_ids.as_str())
                .fetch_all(&mut *self.conn)
                .await
                .map_err(db)?;
                Ok(json!(ids))
            }
            MetadataQuery::Document(id) => {
                let row = sqlx::query_as::<_, (String, Option<String>, i64, i64, i64, String)>(
                    include_str!("../../../sql/queries/metadata/read_header.sql"),
                )
                .bind(self.ctx.org_id.as_str())
                .bind(id.as_str())
                .bind(self.ctx.visible_direction_ids.as_str())
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(db)?;
                let Some((status, number, revision, total, tax, ccy)) = row else {
                    return Ok(Value::Null);
                };
                let currency = CurrencyCode::parse(&ccy).map_err(invalid)?;
                let lines = sqlx::query_as::<_, (String,)>(include_str!(
                    "../../../sql/queries/metadata/read_line_ids.sql"
                ))
                .bind(self.ctx.org_id.as_str())
                .bind(id.as_str())
                .fetch_all(&mut *self.conn)
                .await
                .map_err(db)?;
                Ok(
                    json!({"docId":id,"status":status,"number":number,"draftRevision":revision,"total":Money::new(total,currency).map_err(invalid)?,"tax":Money::new(tax,currency).map_err(invalid)?,"lineIds":lines.into_iter().map(|(id,)|id).collect::<Vec<_>>()}),
                )
            }
            MetadataQuery::Party(id, slice) => {
                serde_json::to_value(self.as_of(self.ctx, &id, slice).await?).map_err(invalid)
            }
            MetadataQuery::Information(id, slice) => Ok(self
                .as_of(self.ctx, &id, slice)
                .await?
                .unwrap_or(Value::Null)),
            MetadataQuery::Studio(module, report) => {
                let mut tx = crate::adapters::tax::transaction::Transaction(self.conn);
                let raw = aifina_docs::adapters::studio_revision::view(
                    &mut tx,
                    self.ctx,
                    self.sandbox,
                    &module,
                    report.as_deref(),
                )
                .await?;
                serde_json::from_str(&raw).map_err(invalid)
            }
            MetadataQuery::Custom(id) => {
                let row = sqlx::query_as::<_, (String,)>(include_str!(
                    "../../../sql/queries/metadata/read_custom.sql"
                ))
                .bind(self.ctx.org_id.as_str())
                .bind(id.as_str())
                .bind(self.sandbox)
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(db)?;
                row.map_or(Ok(Value::Null), |(s,)| {
                    serde_json::from_str(&s).map_err(invalid)
                })
            }
            MetadataQuery::Balance(r, date, direction, currency) => {
                if self.ctx.visible_direction_ids != "*"
                    && !self
                        .ctx
                        .visible_direction_ids
                        .split(',')
                        .any(|s| s == direction.as_str())
                {
                    return Ok(Value::Null);
                }
                let row = sqlx::query_as::<_, (String, i64, i64)>(include_str!(
                    "../../../sql/queries/metadata/latest_checkpoint.sql"
                ))
                .bind(self.ctx.org_id.as_str())
                .bind(r.scope_kind.key())
                .bind(r.warehouse_id.as_str())
                .bind(r.item_variant_id.as_str())
                .bind(direction.as_str())
                .bind(currency.as_str())
                .bind(date.to_string())
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(db)?;
                let checkpoint = row
                    .map(|(day, watermark, closing)| {
                        BusinessDate::parse(&day).map(|through| Checkpoint {
                            through,
                            watermark,
                            closing,
                        })
                    })
                    .transpose()
                    .map_err(invalid)?;
                let rows = sqlx::query_as::<_, (String, i64, i64)>(include_str!(
                    "../../../sql/queries/metadata/movement_tail.sql"
                ))
                .bind(self.ctx.org_id.as_str())
                .bind(r.scope_kind.key())
                .bind(r.warehouse_id.as_str())
                .bind(r.item_variant_id.as_str())
                .bind(direction.as_str())
                .bind(currency.as_str())
                .bind(date.to_string())
                .bind(checkpoint.map(|c| c.through.to_string()))
                .bind(checkpoint.map(|c| c.watermark))
                .fetch_all(&mut *self.conn)
                .await
                .map_err(db)?;
                let moves = rows
                    .into_iter()
                    .map(|(d, seq, v)| BusinessDate::parse(&d).map(|d| (d, seq, v)))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(invalid)?;
                let total = balance_as_of(date, checkpoint, moves)?;
                serde_json::to_value(Money::new(total, currency).map_err(invalid)?).map_err(invalid)
            }
            MetadataQuery::Journal(q) => {
                crate::adapters::journal::query(self.conn, self.ctx, q).await
            }
            MetadataQuery::Coa(q) => crate::adapters::coa::query_coa(self.conn, self.ctx, q).await,
            MetadataQuery::Settlement(q) => {
                crate::adapters::settlement::query(self.conn, self.ctx, q)
                    .await
                    .map(|page| page.data)
            }
            MetadataQuery::MonthClose(q) => {
                crate::adapters::month_close::query(self.conn, self.ctx, q).await
            }
        }
    }
}
