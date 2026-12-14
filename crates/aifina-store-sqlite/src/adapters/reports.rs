//! SQLite snapshot and visibility checks for the shared analytics adapter.
pub use aifina_analytics::adapters::reports::*;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use futures_util::FutureExt;
use rusqlite::{Connection, params};

fn backend(_: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.analytics.report_read_failed",
        "Unable to read the report snapshot",
    )
    .with_status(503)
}

/// Read in the transaction owned by the native or placed analytics dispatcher.
pub(crate) fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    p: &Report,
) -> Result<QueryPage, ProblemDetails> {
    if conn.is_autocommit() {
        return Err(backend("missing report snapshot"));
    }
    let org = ctx.org_id.as_str();
    let seq = p.horizon(
        conn.query_row(
            "SELECT coalesce(max(committed_seq),0) FROM fin_journal_sequence WHERE org_id=?1",
            [org],
            |r| r.get(0),
        )
        .map_err(backend)?,
    )?;
    let requested = p.projection_accounts();
    if !requested.is_empty() {
        let encoded = aifina_core::canonicalize_jcs_string(&requested).map_err(|e| {
            ProblemDetails::from_code("aifina.analytics.invalid_report", e.to_string())
        })?;
        let sql = format!(
            "SELECT COUNT(*) FROM ({}) AS eligible WHERE id IN (SELECT value FROM json_each($5))",
            copilot::ACCOUNTS
        );
        let found = conn
            .query_row(
                &sql,
                params![org, p.book(), p.currency(), p.end(), encoded],
                |r| r.get::<_, i64>(0),
            )
            .map_err(backend)?;
        copilot::check_accounts(p, found)?;
    }
    for book in p.books() {
        let start = p.start();
        let end = p.end();
        if (!ctx.read_sensitive || ctx.visible_direction_ids != "*")
            && conn
                .query_row(
                    include_str!("../../sql/universal_journal/queries/turnover_contour.sql"),
                    params![
                        org,
                        book,
                        p.currency(),
                        start,
                        end,
                        seq,
                        ctx.read_sensitive,
                        ctx.visible_direction_ids
                    ],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(backend)?
        {
            return Err(partial_error());
        }
    }
    JournalScan::SQLITE
        .read(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            ctx,
            p,
            seq,
        )
        .now_or_never()
        .ok_or_else(|| backend("SQLite report read yielded"))?
}
