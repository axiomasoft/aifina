//! K18/K19 read-only resume of interrupted receipt replacement from F16 storno + F17c compensation.
use super::{
    ReplacementKeyLookup, ReplacementResumeState, are_ledger_periods_open, find_replacement_by_key,
    find_replacement_for_original, is_human_write_authorized, is_register_open,
    recover_f16_storno_group, verify_compensation_reconciled,
};
use crate::{invalid, storage::compensation::find_compensation_for_original};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

/// K18/K19 Step 1: Recover original + storno groups, F17c stock compensation, and any already-committed
/// replacement by F16 storno idempotency key (or F17a replacement key).
pub(crate) async fn resume(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    lookup_key: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let key = lookup_key.trim();
    if key.is_empty() {
        return Err(invalid("storno or replacement idempotency key is required"));
    }

    let (storno_opt, preset_replacement) = match recover_f16_storno_group(db, ctx, key).await? {
        Some(pair) => (Some(pair), None),
        None => match find_replacement_by_key(db, ctx, key).await? {
            ReplacementKeyLookup::Visible(repl) => {
                let pair = recover_f16_storno_group(db, ctx, &repl.storno_idempotency_key).await?;
                (pair, Some(*repl))
            }
            ReplacementKeyLookup::HiddenDirection | ReplacementKeyLookup::NotFound => (None, None),
        },
    };

    let Some((storno, ledger_reconciled)) = storno_opt else {
        let not_found = ReplacementResumeState {
            status: "not_found".to_owned(),
            storno: None,
            compensation: None,
            replacement: None,
            ledger_reconciled: false,
            register_reconciled: false,
            register_period_open: false,
            ledger_periods_open: false,
            write_authorized: false,
            can_complete_replacement: false,
            block_reason: Some(
                "no sealed F16 full storno group found for idempotency key".to_owned(),
            ),
            escalate_to: Some("owner".to_owned()),
        };
        return Ok(QueryPage {
            data: serde_json::to_value(not_found).map_err(invalid)?,
            next_cursor: None,
        });
    };

    let compensation = find_compensation_for_original(db, ctx, &storno.original_doc_id).await?;
    let register_reconciled = match &compensation {
        Some(comp)
            if comp.ledger_storno.original_posting_group_id == storno.original_posting_group_id
                && comp.ledger_storno.storno_posting_group_id == storno.storno_posting_group_id =>
        {
            verify_compensation_reconciled(db, &ctx.org_id, comp).await?
        }
        _ => false,
    };

    let existing_replacement = match preset_replacement {
        Some(r) => Some(r),
        None => find_replacement_for_original(db, ctx, &storno.original_doc_id).await?,
    };

    let register_period_open = is_register_open(db, &ctx.org_id, storno.storno_occurred_on).await?;
    let ledger_periods_open =
        are_ledger_periods_open(db, &ctx.org_id, &storno.books, storno.storno_occurred_on).await?;
    let write_authorized = is_human_write_authorized(ctx);

    if let Some(mut repl) = existing_replacement {
        repl.replayed = true;
        let out = ReplacementResumeState {
            status: "replacement_committed".to_owned(),
            storno: Some(storno),
            compensation,
            replacement: Some(repl),
            ledger_reconciled,
            register_reconciled,
            register_period_open,
            ledger_periods_open,
            write_authorized,
            can_complete_replacement: false,
            block_reason: None,
            escalate_to: None,
        };
        return Ok(QueryPage {
            data: serde_json::to_value(out).map_err(invalid)?,
            next_cursor: None,
        });
    }

    let (block_reason, escalate_to) = if !ledger_reconciled {
        (
            Some(
                "F16 original and storno posting groups do not reconcile to 0 across all books"
                    .to_owned(),
            ),
            Some("methodologist".to_owned()),
        )
    } else if !register_reconciled {
        (
            Some(
                "F17c stock compensation is missing or does not reconcile every position to 0; keep both journal groups without new storno"
                    .to_owned(),
            ),
            Some("methodologist".to_owned()),
        )
    } else if !register_period_open || !ledger_periods_open {
        (
            Some(
                "accounting or register period closed between storno and replacement; keep both groups and escalate without new storno"
                    .to_owned(),
            ),
            Some("methodologist".to_owned()),
        )
    } else if !write_authorized {
        (
            Some(
                "caller lacks current human write permission (doc.primary.post) to complete replacement; keep both groups and escalate without new storno"
                    .to_owned(),
            ),
            Some("owner".to_owned()),
        )
    } else {
        (None, None)
    };

    let ready = block_reason.is_none();
    let out = ReplacementResumeState {
        status: if ready {
            "ready_for_replacement".to_owned()
        } else {
            "blocked".to_owned()
        },
        storno: Some(storno),
        compensation,
        replacement: None,
        ledger_reconciled,
        register_reconciled,
        register_period_open,
        ledger_periods_open,
        write_authorized,
        can_complete_replacement: ready,
        block_reason,
        escalate_to,
    };
    Ok(QueryPage {
        data: serde_json::to_value(out).map_err(invalid)?,
        next_cursor: None,
    })
}
