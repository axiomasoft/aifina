//! Lock transitions in the caller's receipt transaction.
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::ports::periods::LockCommand;

pub(crate) async fn apply(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    let err = |e: String| {
        ProblemDetails::from_code("aifina.ledger.invalid_period_transition", e).with_status(409)
    };
    let cmd: LockCommand = serde_json::from_str(raw).map_err(|e| err(e.to_string()))?;
    cmd.validate(key, ctx)?;
    sqlx::query(include_str!("../../../sql/periods/lock_command.sql"))
        .bind(key)
        .bind(cmd.book_code.as_str())
        .bind(&cmd.period_date.to_string()[..7])
        .bind(cmd.expected_epoch)
        .bind(cmd.reason)
        .bind(cmd.requester_id.map(|x| x.to_string()))
        .bind(cmd.approval_id.map(|x| x.to_string()))
        .bind(ctx.correlation_id.as_str())
        .bind(now)
        .execute(conn)
        .await
        .map_err(|e| err(e.to_string()))?;
    Ok(())
}
