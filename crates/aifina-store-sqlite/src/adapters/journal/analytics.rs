//! SQLite snapshot reader and fenced publication of complete entry/account buckets.
use crate::standalone_db_opener::{LocalImmediateTx, SqliteLifecycleHost, SqliteOpenError};
pub use aifina_analytics::turnover::VIEW;
use aifina_analytics::turnover::{COST, Turnover, cost_error};
use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{QueryPage, QueryRequest};
use rusqlite::{Connection, params};

fn backend(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()).with_status(503)
}

/// Publish one bounded batch under the caller's single writer lock.
pub fn compact(tx: &LocalImmediateTx, org: &OrgId) -> Result<usize, SqliteOpenError> {
    compact_on(tx.conn()?, org.as_str())
}

fn compact_on(conn: &Connection, org: &str) -> Result<usize, SqliteOpenError> {
    conn.execute(
        include_str!("../../../sql/universal_journal/queries/compact_turnover.sql"),
        [org],
    )
    .map_err(super::migration::backend)
}

/// Publish a batch on a placed SQLite pod inside the fenced writer transaction.
pub fn compact_placed(
    tx: &rusqlite::Transaction<'_>,
    org: &str,
    epoch: i64,
) -> Result<(), ProblemDetails> {
    verify_placement(tx, org, epoch)?;
    compact_on(tx, org).map_err(backend)?;
    Ok(())
}

/// Reject access through a stale cached placement in the same snapshot used for reporting.
pub fn verify_placement(conn: &Connection, org: &str, epoch: i64) -> Result<(), ProblemDetails> {
    let active:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM core_organization WHERE id=?1 AND placement_epoch=?2 AND write_fence_state='ACTIVE')",
      params![org,epoch],|r|r.get(0)).map_err(backend)?;
    if !active {
        return Err(ProblemDetails::from_code(
            "aifina.routing.placement_fenced",
            "Standalone reporting placement changed",
        )
        .with_status(409));
    }
    Ok(())
}

/// A validated semantic read sharing placement, contour and audit handling.
pub enum LedgerRead {
    /// Organization-wide close checks with the same sensitive-read audit as other reports.
    Findings(aifina_ledger::adapters::month_close::MonthCloseQuery),
    /// Grouped turnover.
    Turnover(Turnover),
    /// Statutory or management statement.
    Report(Box<crate::adapters::reports::Report>),
}
impl LedgerRead {
    /// Compile the family selected by the semantic dispatcher.
    pub fn compile(ctx: &TenantCtx, q: QueryRequest) -> Result<Self, ProblemDetails> {
        if q.view_key == "analytics.month_close_findings" {
            if !ctx.read_sensitive || ctx.visible_direction_ids != "*" {
                return Err(crate::adapters::reports::partial_error());
            }
            let raw = aifina_core::canonicalize_jcs_string(&q.filters).map_err(backend)?;
            let selector = aifina_ledger::adapters::month_close::parse_query(&q.view_key, &raw)?
                .ok_or_else(|| backend("unknown close view"))?;
            return Ok(Self::Findings(selector));
        }
        if crate::adapters::reports::registered(&q.view_key) {
            Ok(Self::Report(Box::new(
                crate::adapters::reports::Report::compile(ctx, q)?,
            )))
        } else {
            Ok(Self::Turnover(Turnover::compile(&q)?))
        }
    }
    /// Read and audit inside the calling transaction.
    pub fn execute(&self, conn: &Connection, ctx: &TenantCtx) -> Result<QueryPage, ProblemDetails> {
        let page = match self {
            Self::Findings(q) => QueryPage {
                data: crate::adapters::month_close::query(conn, ctx, q.clone())?,
                next_cursor: None,
            },
            Self::Report(p) => crate::adapters::reports::query(conn, ctx, p)?,
            Self::Turnover(p) => return query(conn, ctx, p),
        };
        audit(conn, ctx, &page, "reports")?;
        Ok(page)
    }
}
/// Run against the native host, committing the mandatory read audit before returning any rows.
pub async fn read(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    q: QueryRequest,
) -> Result<QueryPage, ProblemDetails> {
    let plan = LedgerRead::compile(ctx, q)?;
    if ctx.read_sensitive {
        let tx = host.begin_immediate_write().await.map_err(backend)?;
        let result = plan.execute(tx.conn().map_err(backend)?, ctx)?;
        tx.commit().map_err(|_| audit_error())?;
        Ok(result)
    } else {
        let ctx = ctx.clone();
        host.with_reader(move |conn| {
            let tx = conn
                .unchecked_transaction()
                .map_err(super::migration::backend)?;
            Ok(plan.execute(&tx, &ctx))
        })
        .await
        .map_err(backend)?
    }
}

/// Read within an existing transaction. Sensitive readers require a writable audited snapshot.
pub fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    p: &Turnover,
) -> Result<QueryPage, ProblemDetails> {
    if conn.is_autocommit() {
        return Err(backend("analytics requires an active snapshot"));
    }
    let org = ctx.org_id.as_str();
    let latest = conn
        .query_row(
            "SELECT coalesce(max(committed_seq),0) FROM fin_journal_sequence WHERE org_id=?1",
            [org],
            |r| r.get(0),
        )
        .map_err(backend)?;
    let seq = p.horizon(latest)?;
    // SQLite has no EXPLAIN row estimate. Each journal line has exactly one
    // immutable delta, even after compaction. Stop at the first excess fact.
    if conn
        .prepare_cached(
            "SELECT 1 FROM rpt_bucket_delta WHERE org_id=?1 AND book_code=?2
        AND currency=?3 AND period_id BETWEEN ?4 AND ?5 AND committed_seq<=?6 LIMIT 1 OFFSET ?7",
        )
        .map_err(backend)?
        .exists(params![
            org,
            p.book,
            p.currency.as_str(),
            p.start,
            p.end,
            seq,
            i64::try_from(COST.max_scan_rows).map_err(cost_error)?
        ])
        .map_err(backend)?
    {
        return Err(cost_error("ERR_QUERY_COST"));
    }
    let (partial, amount) = if ctx.read_sensitive && ctx.visible_direction_ids == "*" {
        (false, None)
    } else {
        conn.query_row(
            include_str!("../../../sql/universal_journal/queries/turnover_contour.sql"),
            params![
                org,
                p.book,
                p.currency.as_str(),
                p.start,
                p.end,
                seq,
                ctx.read_sensitive,
                ctx.visible_direction_ids
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(backend)?
    };
    let page = if partial {
        p.partial_page(amount)?
    } else {
        let mut stmt = conn
            .prepare_cached(include_str!(
                "../../../sql/universal_journal/queries/analytics_turnover.sql"
            ))
            .map_err(backend)?;
        let groups = stmt
            .query_map(
                params![
                    org,
                    p.book,
                    p.currency.as_str(),
                    p.start,
                    p.end,
                    seq,
                    p.cube
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(backend)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(backend)?;
        p.page(&ctx.org_id, seq, groups)?
    };
    audit(conn, ctx, &page, VIEW)?;
    Ok(page)
}

fn audit_error() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.analytics.audit_obligation_failed",
        "Analytics read audit failed",
    )
    .with_status(503)
}

fn audit(
    conn: &Connection,
    ctx: &TenantCtx,
    page: &QueryPage,
    view: &str,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    if ctx.read_sensitive {
        let id = PrefixedUlid::generate("aud").map_err(backend)?;
        conn.execute("INSERT INTO authz_read_audit(id,org_id,created_at,version,user_id,actor_kind,resource_type,resource_id,sensitivity,occurred_at,channel,row_count)
        VALUES(?1,?2,?3,1,?4,?5,'analytics',?6,'sensitive_article',?3,'semantic_query',?7)",
        params![id.as_str(),org,jiff::Timestamp::now().as_millisecond(),ctx.actor_id.as_str(),format!("{:?}",ctx.actor_kind).to_ascii_lowercase(),view,i64::try_from(page.data["rows"].as_array().map_or(0,Vec::len)).map_err(backend)?]).map_err(|_|audit_error())?;
    }
    Ok(())
}
