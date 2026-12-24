//! SQL lower bounds are exclusive and always scoped to one authorized book.
use super::*;
use crate::reports::account_osv_and_card::position;
use aifina_ports::{DualDbSqlTx, SqlParam};
use std::num::NonZeroU16;

/// Selects the SQL/JSON constructor and the maximum batch for unpaged statements.
/// Account cards always read a single window plus one lookahead row.
#[derive(Clone, Copy)]
pub struct JournalScan {
    postgres: bool,
    batch: u16,
}

impl JournalScan {
    /// SQLite JSON1, preserving nulls in the positional projection.
    pub const SQLITE: Self = Self {
        postgres: false,
        batch: 1024,
    };
    /// PostgreSQL JSON constructor on the caller's TenantTx.
    pub const POSTGRES: Self = Self {
        postgres: true,
        ..Self::SQLITE
    };

    /// Override the fetch size independently of the public output limit.
    pub fn with_batch_size(self, batch: NonZeroU16) -> Self {
        Self {
            batch: batch.get(),
            ..self
        }
    }

    fn sql(self, source: &str, suffix: &str) -> String {
        let mut sql = if self.postgres {
            source.replace("json_array(", "json_build_array(")
        } else {
            source.to_owned()
        };
        sql.push_str(suffix);
        sql
    }

    /// Read after the transaction owner has checked the complete visibility contour.
    pub async fn read(
        self,
        tx: &mut impl DualDbSqlTx,
        ctx: &TenantCtx,
        p: &Report,
        horizon: i64,
    ) -> Result<QueryPage, ProblemDetails> {
        let mut projection = Projection::new(ctx, p, horizon)?;
        let key = p.request.view_key.as_str();
        for book in p.books() {
            let mut args: Vec<SqlParam> = vec![
                ctx.org_id.as_str().into(),
                book.into(),
                p.currency().into(),
                p.start().into(),
                p.end().into(),
                horizon.into(),
            ];
            if key == "reports.card" {
                let account =
                    p.f.account_id
                        .as_ref()
                        .ok_or_else(|| invalid("accountId required"))?;
                let (day, sequence, id) = match &p.after {
                    Some(after) => {
                        let (day, seq) = position(after, projection.snapshot.pinned_watermark)
                            .map_err(invalid)?;
                        (
                            day.to_string(),
                            i64::try_from(seq).map_err(invalid)?,
                            after.ulid.as_str(),
                        )
                    }
                    None => (p.start(), 0, ""),
                };
                args.extend([
                    SqlParam::from(account.as_str()),
                    day.into(),
                    sequence.into(),
                    id.into(),
                    (i64::from(p.request.limit) + 1).into(),
                ]);
                let sql = self.sql(
                    LINES,
                    " AND v.account_id=$7 AND v.account_kind<>'off_balance_bridge'
                    AND e.sequence>0 AND (e.occurred_on,e.sequence,l.id)>($8,$9,$10)
                    ORDER BY e.occurred_on,e.sequence,l.id LIMIT $11",
                );
                for row in tx.query_rows(&sql, args).await.map_err(backend)? {
                    projection.line(ctx, p, row.text("payload")?)?;
                }
                break;
            }
            if p.after.is_some() && !p.osv_paged() {
                return Err(invalid(
                    "cursor supported for account cards or reports.osv with pageVersion \"v2\"",
                ));
            }
            for (source, id, pair) in [(LINES, "l.id", false), (PAIRS, "p.id", true)] {
                if pair && !p.needs_pairs()
                    || !pair && matches!(key, "reports.chess" | "reports.analysis")
                {
                    continue;
                }
                let sql = self.sql(
                    source,
                    &format!(" AND (e.sequence,{id})>($7,$8) ORDER BY e.sequence,{id} LIMIT $9"),
                );
                let mut last = (0_i64, String::new());
                loop {
                    let mut params = args.clone();
                    params.extend([
                        SqlParam::from(last.0),
                        last.1.as_str().into(),
                        i64::from(self.batch).into(),
                    ]);
                    let rows = tx.query_rows(&sql, params).await.map_err(backend)?;
                    let Some(end) = rows.last() else { break };
                    let next = (end.i("seq")?, end.s("row_id")?);
                    if next <= last {
                        return Err(backend("journal key did not advance"));
                    }
                    last = next;
                    let complete = rows.len() < usize::from(self.batch);
                    for row in rows {
                        if pair {
                            projection.pair(p, row.text("payload")?)?;
                        } else {
                            projection.line(ctx, p, row.text("payload")?)?;
                        }
                    }
                    if complete {
                        break;
                    }
                }
            }
        }
        projection.finish(ctx, p)
    }
}
