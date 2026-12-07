//! Native transition with an epoch CAS under the host's immediate write transaction.
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::domain::{
    periods::period_lock_state_machine::{PeriodLockStateMachine, PeriodTransition},
    settlement::PeriodLockState,
};
use aifina_ledger::ports::periods::LockCommand;
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn apply(
    conn: &Connection,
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
    if conn.is_autocommit() {
        return Err(err("receipt transaction required".into()));
    }
    let org = ctx.org_id.as_str();
    let book = cmd.book_code.as_str();
    let date = cmd.period_date.to_string();
    let period = &date[..7];
    let actor = ctx.actor_id.as_str();
    if key == "ledger.period.soft_close" {
        conn.execute(
            include_str!("../../../sql/periods/open_book.sql"),
            params![org, book, period, actor, now],
        )
        .map_err(|e| err(e.to_string()))?;
    }
    let (state, epoch): (String, i64) = conn
        .query_row(
            include_str!("../../../sql/periods/read_lock.sql"),
            params![org, book, period],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| err(e.to_string()))?
        .ok_or_else(|| err("missing book period".into()))?;
    let state = PeriodLockState::parse(&state)?;
    if state == PeriodLockState::BfoApprovedSealed {
        return Err(err("ERR_SEALED_BFO_IMMUTABLE".into()));
    }
    if key == "ledger.period.approve_reopen" {
        if state != PeriodLockState::HardClosed || epoch != cmd.expected_epoch {
            return Err(err("invalid approval epoch".into()));
        }
        let mut stmt = super::admission::prepare_permission(
            conn,
            include_str!("../../../sql/periods/approve_reopen.sql"),
        )
        .map_err(|e| err(e.to_string()))?;
        stmt.execute(params![
            org,
            ctx.correlation_id.as_str(),
            book,
            period,
            epoch,
            actor,
            cmd.requester_id.map(|id| id.to_string()),
            cmd.reason,
            now
        ])
        .map_err(|e| err(e.to_string()))?;
    } else {
        let action = if key == "ledger.period.reopen" {
            // The UPDATE trigger validates the approval and annual seal on the same connection.
            PeriodTransition::Reopen {
                approved: cmd.approval_id.is_some(),
                year_sealed: false,
            }
        } else {
            PeriodTransition::SoftClose
        };
        let (_, next) =
            PeriodLockStateMachine::transition(state, epoch, cmd.expected_epoch, action)?;
        let changed = conn
            .execute(
                include_str!("../../../sql/periods/transition.sql"),
                params![
                    org,
                    book,
                    period,
                    actor,
                    now,
                    next,
                    cmd.approval_id.map(|id| id.to_string()),
                    epoch
                ],
            )
            .map_err(|e| err(e.to_string()))?;
        if changed != 1 {
            return Err(err("period epoch conflict".into()));
        }
    }
    Ok(())
}
