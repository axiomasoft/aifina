//! Native book and tax period transitions with epoch CAS under `LocalImmediateTx`.
use super::db_err;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::{
    domain::{
        periods::period_lock_state_machine::{PeriodLockStateMachine, PeriodTransition},
        settlement::PeriodLockState,
    },
    ports::periods::{LockCommand, TaxLockTargetStatus, TaxPeriodLockCommand},
};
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
    if conn.is_autocommit() {
        return Err(db_err("receipt transaction required"));
    }
    let org = ctx.org_id.as_str();
    if key == "ledger.period.file_tax_period" {
        let cmd: TaxPeriodLockCommand =
            serde_json::from_str(raw).map_err(|e| err(e.to_string()))?;
        cmd.validate(ctx)?;
        let changed = match cmd.next_status {
            TaxLockTargetStatus::DeclarationFiled => {
                conn.execute(
                    include_str!("../../../sql/periods/queries/open_tax_lock.sql"),
                    params![org, &cmd.tax_regime, &cmd.period_id],
                )
                .map_err(db_err)?;
                conn.execute(
                    include_str!("../../../sql/periods/queries/file_tax_lock.sql"),
                    params![
                        org,
                        &cmd.tax_regime,
                        &cmd.period_id,
                        cmd.expected_epoch,
                        cmd.filing_unit_id.as_str(),
                        &cmd.pack_sha256,
                        &cmd.rule_snapshot_hash
                    ],
                )
                .map_err(db_err)?
            }
            TaxLockTargetStatus::CameralClosedSealed => conn
                .execute(
                    include_str!("../../../sql/periods/queries/seal_cameral_tax_lock.sql"),
                    params![
                        org,
                        &cmd.tax_regime,
                        &cmd.period_id,
                        cmd.expected_epoch,
                        cmd.filing_unit_id.as_str(),
                        &cmd.pack_sha256,
                        &cmd.rule_snapshot_hash
                    ],
                )
                .map_err(db_err)?,
        };
        if changed != 1 {
            return Err(err("ERR_TAX_LOCK_IMMUTABLE".into()));
        }
        return Ok(());
    }

    let cmd: LockCommand = serde_json::from_str(raw).map_err(|e| err(e.to_string()))?;
    cmd.validate(key, ctx)?;
    if key == "ledger.period.hard_close" {
        use futures_util::FutureExt;
        crate::engines::bank::statement::check_close(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            ctx,
            cmd.period_date,
        )
        .now_or_never()
        .ok_or_else(|| db_err("asynchronous SQLite read"))??;
        if let Some(debt) = crate::adapters::finbridge::close_debt(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            org,
        )
        .now_or_never()
        .ok_or_else(|| db_err("SQLite close evidence yielded"))??
        {
            return Err(debt.refusal());
        }
    }
    let book = cmd.book_code.as_str();
    let date = cmd.period_date.to_string();
    let period = &date[..7];
    let actor = ctx.actor_id.as_str();
    if key == "ledger.period.soft_close" {
        conn.execute(
            include_str!("../../../sql/periods/open_book.sql"),
            params![org, book, period, actor, now],
        )
        .map_err(db_err)?;
    }
    let (state, epoch): (String, i64) = conn
        .query_row(
            include_str!("../../../sql/periods/read_lock.sql"),
            params![org, book, period],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_err)?
        .ok_or_else(|| err("missing book period".into()))?;
    let state = PeriodLockState::parse(&state)?;
    if state == PeriodLockState::BfoApprovedSealed {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.sealed_bfo_immutable",
            "ERR_SEALED_BFO_IMMUTABLE",
        )
        .with_status(409));
    }
    if key == "ledger.period.approve_reopen" {
        if state != PeriodLockState::HardClosed || epoch != cmd.expected_epoch {
            return Err(err("invalid approval epoch".into()));
        }
        let mut stmt = super::admission::prepare_permission(
            conn,
            include_str!("../../../sql/periods/approve_reopen.sql"),
        )
        .map_err(db_err)?;
        let changed = stmt
            .execute(params![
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
            .map_err(db_err)?;
        if changed != 1 {
            return Err(db_err("ERR_PERIOD_EPOCH"));
        }
    } else {
        let action = match key {
            "ledger.period.soft_close" => PeriodTransition::SoftClose,
            "ledger.period.hard_close" => {
                let quarantined: bool = conn
                    .query_row(
                        include_str!("../../../sql/periods/queries/has_open_quarantine.sql"),
                        params![org],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                PeriodTransition::HardClose { quarantined }
            }
            "ledger.period.seal_bfo" => PeriodTransition::Seal {
                owners_approved: !cmd.reason.trim().is_empty(),
            },
            "ledger.period.reopen" => PeriodTransition::Reopen {
                approved: cmd.approval_id.is_some(),
                year_sealed: false,
            },
            _ => return Err(err("unsupported period action".into())),
        };
        let (next_state, next_epoch) =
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
                    next_epoch,
                    cmd.approval_id.map(|id| id.to_string()),
                    epoch,
                    next_state.as_str()
                ],
            )
            .map_err(db_err)?;
        if changed != 1 {
            return Err(err("period epoch conflict".into()));
        }
    }
    Ok(())
}
