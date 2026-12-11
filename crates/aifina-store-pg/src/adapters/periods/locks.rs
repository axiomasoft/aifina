//! Book and tax period lock transitions in the caller's receipt transaction.
use super::sql_error;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::ports::periods::{LockCommand, TaxPeriodLockCommand};

pub(crate) async fn apply(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    let parse_err = |e: serde_json::Error| {
        ProblemDetails::from_code("aifina.ledger.invalid_period_transition", e.to_string())
            .with_status(409)
    };
    if key == "ledger.period.file_tax_period" {
        let cmd: TaxPeriodLockCommand = serde_json::from_str(raw).map_err(parse_err)?;
        cmd.validate(ctx)?;
        sqlx::query(include_str!(
            "../../../sql/periods/queries/file_tax_lock.sql"
        ))
        .bind(&cmd.tax_regime)
        .bind(&cmd.period_id)
        .bind(cmd.next_status.as_str())
        .bind(cmd.expected_epoch)
        .bind(cmd.filing_unit_id.as_str())
        .bind(&cmd.pack_sha256)
        .bind(&cmd.rule_snapshot_hash)
        .execute(conn)
        .await
        .map_err(sql_error)?;
        return Ok(());
    }
    let cmd: LockCommand = serde_json::from_str(raw).map_err(parse_err)?;
    cmd.validate(key, ctx)?;
    if key == "ledger.period.hard_close" {
        let org = ctx.org_id.as_str();
        aifina_store_sqlite::adapters::finbridge::lock_close(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            org,
        )
        .await?;
        aifina_store_sqlite::engines::bank::statement::check_close(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            ctx,
            cmd.period_date,
        )
        .await?;
        if let Some(debt) = aifina_store_sqlite::adapters::finbridge::close_debt(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            org,
        )
        .await?
        {
            return Err(debt.refusal());
        }
    }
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
        .map_err(sql_error)?;
    Ok(())
}
