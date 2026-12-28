//! The native authorizer admits only the statement prepared inside the verified override.
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::domain::journal::sealed::SealedGroup;
use std::cell::Cell;
thread_local! { static ISSUING:Cell<bool>=const {Cell::new(false)}; }
pub(crate) fn issuing() -> bool {
    ISSUING.with(Cell::get)
}
pub(super) fn prepare_permission<'c>(
    conn: &'c rusqlite::Connection,
    sql: &'static str,
) -> rusqlite::Result<rusqlite::Statement<'c>> {
    ISSUING.with(|flag| {
        flag.set(true);
        let prepared = conn.prepare(sql);
        flag.set(false);
        prepared
    })
}
pub(crate) fn admit(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    group: &SealedGroup,
) -> Result<(), ProblemDetails> {
    aifina_ledger::adapters::periods::authorize_override(ctx)?;
    let err = |e: rusqlite::Error| {
        ProblemDetails::from_code("aifina.ledger.soft_admission_failed", e.to_string())
    };
    let mut stmt = prepare_permission(
        conn,
        include_str!("../../../sql/periods/03_posting_guard.sql"),
    )
    .map_err(err)?;
    if stmt
        .execute(rusqlite::params![
            ctx.org_id.as_str(),
            group.id.as_str(),
            ctx.actor_id.as_str()
        ])
        .map_err(err)?
        == 0
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.soft_admission_failed",
            "no soft-closed emission",
        ));
    }
    Ok(())
}

/// Check each month-close entry against the run that owns its admission.
pub(crate) fn admit_close_run_entries(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    group: &SealedGroup,
) -> Result<(), ProblemDetails> {
    for (run, book, month, entry) in aifina_ledger::adapters::periods::close_run_entries(group) {
        admit_close_run_entry(conn, ctx, run, book, &month, entry)?;
    }
    Ok(())
}

fn admit_close_run_entry(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    close_run_id: &str,
    book_code: &str,
    period_id: &str,
    entry_id: &str,
) -> Result<(), ProblemDetails> {
    use rusqlite::{OptionalExtension, params};
    let org = ctx.org_id.as_str();
    let running: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM fin_month_close_run \
             WHERE org_id=?1 AND id=?2 AND status='RUNNING' AND book_code=?3 AND posting_period=?4",
            params![org, close_run_id, book_code, period_id],
            |r| r.get(0),
        )
        .map_err(super::db_err)?;
    if running != 1 {
        return Err(super::db_err("ERR_CLOSE_RUN_NOT_RUNNING"));
    }
    let lock: Option<(String, i64)> = conn
        .query_row(
            "SELECT lock_status, lock_epoch FROM fin_period_lock WHERE org_id=?1 AND book_code=?2 AND period_id=?3",
            params![org, book_code, period_id],
            |r| Ok((r.get("lock_status")?, r.get("lock_epoch")?)),
        )
        .optional()
        .map_err(super::db_err)?;
    if let Some((status, epoch)) = lock {
        if status == "SOFT_CLOSED" {
            let mut stmt = prepare_permission(
                conn,
                "INSERT OR IGNORE INTO fin_soft_post_admission \
                 (org_id,entry_id,book_code,period_id,actor_id,lock_epoch,close_run_id,override_reason) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,NULL)",
            )
            .map_err(super::db_err)?;
            stmt.execute(params![
                org,
                entry_id,
                book_code,
                period_id,
                ctx.actor_id.as_str(),
                epoch,
                close_run_id
            ])
            .map_err(super::db_err)?;
        } else if matches!(status.as_str(), "HARD_CLOSED" | "BFO_APPROVED_SEALED") {
            return Err(aifina_core::problem_from_code(
                "aifina.ledger.period_closed",
                "ERR_PERIOD_CLOSED",
            )
            .with_status(409));
        }
    }
    Ok(())
}
