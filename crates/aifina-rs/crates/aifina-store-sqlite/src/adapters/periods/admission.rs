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
