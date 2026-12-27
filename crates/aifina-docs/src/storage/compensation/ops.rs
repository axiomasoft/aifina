//! Preflight, single-shot transactional compensation, and K18 post-drop recovery operations.
use super::{
    APPROVED_COMPENSATION_METHOD, CompensateStockRequest, CompensatedLineResult, KeyLookup,
    PreflightPosition, StockCompensationPreflight, StockCompensationReceipt,
    StockCompensationRecovery, available_balance, blocked, find_compensation_by_key,
    has_existing_reversal, is_register_period_open, load_header, load_movements,
    match_original_lines, sha256_hex, stored_resources, verify_ledger_storno_link,
};
use crate::{
    invalid,
    storage::{TYPE, load},
    transaction::PrimaryTransaction,
};
use aifina_core::{
    ActorKind, DocumentId, Money, ProblemDetails, QtyMicro, TenantCtx, canonicalize_jcs_string,
};
use aifina_ledger::domain::{
    balance::{Movement, Resource, aggregate},
    documents::Correction,
};
use aifina_ports::{DualDbSqlTx, QueryPage};
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    ports::{Param, TaxStorePort},
};
use serde_json::json;
use std::collections::BTreeMap;

/// Step 1: Read-only preflight check before confirming full receipt correction.
pub(crate) async fn preflight(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let header = load_header(db, ctx, doc_id).await?;
    let doc = load(db, ctx, doc_id).await?;
    let resources = stored_resources(&header.ext)?;
    let orig_movements = load_movements(db, &ctx.org_id, doc_id, 1, false).await?;
    let matched = match_original_lines(&doc, &resources, &orig_movements)?;
    let period_open = is_register_period_open(db, &ctx.org_id, header.economic_date).await?;
    let already_compensated = has_existing_reversal(db, &ctx.org_id, doc_id)
        .await?
        .is_some();

    let required_by_resource: BTreeMap<Resource, i64> = aggregate(
        matched
            .iter()
            .map(|item| (item.resource.clone(), QtyMicro(item.qty_micro))),
    )?
    .into_iter()
    .collect();
    let mut available_by_resource: BTreeMap<Resource, i64> = BTreeMap::new();
    for resource in required_by_resource.keys() {
        let avail = available_balance(db, &ctx.org_id, resource).await?;
        available_by_resource.insert(resource.clone(), avail);
    }

    let mut positions = Vec::with_capacity(matched.len());
    let mut all_available = true;
    for item in matched {
        let avail = available_by_resource
            .get(item.resource)
            .copied()
            .unwrap_or(0);
        let required_total = required_by_resource
            .get(item.resource)
            .copied()
            .unwrap_or(item.qty_micro);
        let lot_available = avail >= required_total;
        if !lot_available {
            all_available = false;
        }
        positions.push(PreflightPosition {
            line_id: item.line_id.clone(),
            warehouse_id: item.resource.warehouse_id.clone(),
            item_variant_id: item.resource.item_variant_id.clone(),
            original_movement_id: item.original_movement_id,
            qty_micro: QtyMicro(item.qty_micro),
            amount: Money::new(item.amount_minor, header.currency).map_err(invalid)?,
            available_qty_micro: QtyMicro(avail),
            lot_available,
        });
    }

    let (block_reason, escalate_to) = if already_compensated || header.status != "POSTED" {
        (
            Some(format!(
                "document status is '{}' or already compensated",
                header.status
            )),
            Some("methodologist".to_owned()),
        )
    } else if !period_open {
        (
            Some("register period is closed for full compensation".to_owned()),
            Some("methodologist".to_owned()),
        )
    } else if !all_available {
        (
            Some("stock lot already consumed; full receipt compensation blocked".to_owned()),
            Some("methodologist".to_owned()),
        )
    } else {
        (None, None)
    };

    let result = StockCompensationPreflight {
        org_id: ctx.org_id.clone(),
        direction_id: header.direction_id,
        doc_id: doc_id.clone(),
        status: header.status,
        draft_revision: header.draft_revision,
        economic_date: header.economic_date,
        currency: header.currency,
        period_open,
        already_compensated,
        eligible: block_reason.is_none(),
        block_reason,
        escalate_to,
        positions,
    };
    Ok(QueryPage {
        data: serde_json::to_value(result).map_err(invalid)?,
        next_cursor: None,
    })
}

/// Step 2: Single-shot transactional compensation of all receipt stock movements.
pub(crate) async fn compensate<T: PrimaryTransaction>(
    tx: &mut T,
    ctx: &TenantCtx,
    raw_payload: &str,
    idempotency_key: &str,
) -> Result<String, ProblemDetails> {
    let key = idempotency_key.trim();
    if key.is_empty() {
        return Err(invalid("idempotency key is required"));
    }
    let req: CompensateStockRequest = serde_json::from_str(raw_payload).map_err(invalid)?;
    if req.reason.trim().is_empty() {
        return Err(invalid("compensation reason is required"));
    }
    let payload_sha256 = sha256_hex(canonicalize_jcs_string(&req).map_err(invalid)?.as_bytes());
    verify_org(&mut tx.data(), ctx).await?;

    // 1. Org-wide idempotency lookup FIRST (prevents cross-direction key collisions without leaking IDs).
    match find_compensation_by_key(&mut tx.data(), ctx, key).await? {
        KeyLookup::Visible(mut existing) => {
            if existing.payload_sha256 != payload_sha256 || existing.original_doc_id != req.doc_id {
                return Err(blocked(
                    "aifina.idempotency.payload_mismatch",
                    "idempotency key already used for a different stock compensation payload",
                ));
            }
            existing.replayed = true;
            return canonicalize_jcs_string(&existing).map_err(invalid);
        }
        KeyLookup::HiddenDirection => {
            return Err(blocked(
                "aifina.idempotency.payload_mismatch",
                "idempotency key already used for a different stock compensation payload",
            ));
        }
        KeyLookup::NotFound => {}
    }

    // 2. Verify document existence & direction visibility BEFORE checking reversal/state (prevents 409 leaks).
    let header = load_header(&mut tx.data(), ctx, &req.doc_id).await?;

    // 3. Methodologist-approved compensation method check.
    if req.compensation_method.trim() != APPROVED_COMPENSATION_METHOD {
        return Err(blocked(
            "aifina.docs.compensation_method_unapproved",
            "compensation method must be approved by methodologist",
        ));
    }

    // 4. Reject competing compensation under a second key / second author.
    if let Some(existing_rev) =
        has_existing_reversal(&mut tx.data(), &ctx.org_id, &req.doc_id).await?
    {
        return Err(blocked(
            "aifina.docs.stock_already_compensated",
            format!("receipt already compensated by reversal document {existing_rev}"),
        ));
    }

    // 5. Verify status, F06 draft_revision, live F16 ledger storno linkage, and resources.
    if header.status != "POSTED" {
        return Err(blocked(
            "aifina.docs.invalid_status_for_compensation",
            format!("expected POSTED document, found {}", header.status),
        ));
    }
    if header.draft_revision != req.expected_draft_revision {
        return Err(blocked(
            "aifina.ledger.draft_revision_conflict",
            format!(
                "expected draft revision {}, found {}",
                req.expected_draft_revision, header.draft_revision
            ),
        ));
    }
    if !verify_ledger_storno_link(
        &mut tx.data(),
        &ctx.org_id,
        &req.doc_id,
        header.currency,
        &req.ledger_storno,
    )
    .await?
    {
        return Err(blocked(
            "aifina.docs.ledger_storno_unreconciled",
            "F16 ledger storno must be sealed, linked to document, and reconcile debit/credit to 0 in document currency",
        ));
    }
    let stored_res = stored_resources(&header.ext)?;
    if req.resources != stored_res {
        return Err(blocked(
            "aifina.docs.compensation_resource_mismatch",
            "requested line resources do not match posted receipt dimensions",
        ));
    }

    // 6. Period gate under transaction lock.
    tx.check_period(req.occurred_on).await?;

    // 7. Load primary document & original movements, match 1:1.
    let doc = load(&mut tx.data(), ctx, &req.doc_id).await?;
    let orig_movements = load_movements(&mut tx.data(), &ctx.org_id, &req.doc_id, 1, false).await?;
    let matched = match_original_lines(&doc, &stored_res, &orig_movements)?;

    let mut moves = Vec::with_capacity(matched.len());
    for item in &matched {
        let neg_qty = item
            .qty_micro
            .checked_neg()
            .ok_or_else(|| invalid("quantity negation overflow"))?;
        let neg_amt = item
            .amount_minor
            .checked_neg()
            .ok_or_else(|| invalid("amount negation overflow"))?;
        moves.push(Movement {
            resource: item.resource.clone(),
            delta: QtyMicro(neg_qty),
            amount: neg_amt,
        });
    }

    // 8. Create reversal doc_header (unique index on (org_id, corrects_doc_id) prevents races).
    let reversal_doc_id = DocumentId::generate();
    tx.reversal_draft(&Correction {
        doc_id: reversal_doc_id.clone(),
        original: req.doc_id.clone(),
        date: req.occurred_on,
    })
    .await?;

    // 9. Deduct available stock under transaction lock (fails with 409 if late consumption occurred).
    for (resource, delta) in aggregate(moves.iter().map(|m| (m.resource.clone(), m.delta)))? {
        tx.adjust(&resource, delta, key).await?;
    }

    // 10. Allocate reversal number and write all red-storno movements atomically.
    let node = tx.writer_node()?;
    let reversal_doc_number = tx
        .next_number(TYPE, req.occurred_on.inner().year(), &node)
        .await?;
    for movement in &moves {
        tx.record(&reversal_doc_id, req.occurred_on, movement)
            .await?;
    }

    // 11. Read back persisted reversal movements inside the same transaction and verify 0 net.
    let rev_movements =
        load_movements(&mut tx.data(), &ctx.org_id, &reversal_doc_id, -1, true).await?;
    if rev_movements.len() != matched.len() {
        return Err(blocked(
            "aifina.docs.compensation_incomplete",
            "persisted reversal movement count does not match original lines",
        ));
    }
    let mut lines = Vec::with_capacity(matched.len());
    let mut total_rev_qty = 0_i64;
    let mut total_rev_amt = 0_i64;
    for (item, rev) in matched.iter().zip(&rev_movements) {
        let signed_rev_qty = rev
            .movement_sign
            .checked_mul(rev.qty_micro)
            .ok_or_else(|| invalid("reversal qty overflow"))?;
        let net_qty = item
            .qty_micro
            .checked_add(signed_rev_qty)
            .ok_or_else(|| invalid("net qty overflow"))?;
        let net_amt = item
            .amount_minor
            .checked_add(rev.amount_minor)
            .ok_or_else(|| invalid("net amount overflow"))?;
        if rev.warehouse_id != item.resource.warehouse_id
            || rev.item_variant_id != item.resource.item_variant_id
            || net_qty != 0
            || net_amt != 0
        {
            return Err(blocked(
                "aifina.docs.compensation_reconciliation_failed",
                format!("non-zero net register balance on line {}", item.line_id),
            ));
        }
        total_rev_qty = total_rev_qty
            .checked_add(signed_rev_qty)
            .ok_or_else(|| invalid("total reversal qty overflow"))?;
        total_rev_amt = total_rev_amt
            .checked_add(rev.amount_minor)
            .ok_or_else(|| invalid("total reversal amount overflow"))?;
        lines.push(CompensatedLineResult {
            line_id: item.line_id.clone(),
            warehouse_id: item.resource.warehouse_id.clone(),
            item_variant_id: item.resource.item_variant_id.clone(),
            original_movement_id: item.original_movement_id.clone(),
            reversal_movement_id: rev.id.clone(),
            original_qty_micro: QtyMicro(item.qty_micro),
            reversal_qty_micro: QtyMicro(signed_rev_qty),
            net_qty_micro: QtyMicro(net_qty),
            original_amount: Money::new(item.amount_minor, header.currency).map_err(invalid)?,
            reversal_amount: Money::new(rev.amount_minor, header.currency).map_err(invalid)?,
            net_amount: Money::new(net_amt, header.currency).map_err(invalid)?,
        });
    }

    let receipt = StockCompensationReceipt {
        aggregate_id: req.doc_id.clone(),
        idempotency_key: key.to_owned(),
        org_id: ctx.org_id.clone(),
        direction_id: header.direction_id,
        original_doc_id: req.doc_id.clone(),
        reversal_doc_id: reversal_doc_id.clone(),
        reversal_doc_number: reversal_doc_number.clone(),
        source_draft_revision: header.draft_revision,
        occurred_on: req.occurred_on,
        reason: req.reason.trim().to_owned(),
        compensation_method: req.compensation_method.trim().to_owned(),
        payload_sha256,
        ledger_storno: req.ledger_storno,
        lines,
        total_reversal_qty_micro: QtyMicro(total_rev_qty),
        total_reversal_amount: Money::new(total_rev_amt, header.currency).map_err(invalid)?,
        net_qty_micro: QtyMicro(0),
        net_amount: Money::zero(header.currency),
        replayed: false,
    };

    // 12. Persist receipt in reversal doc_header.ext BEFORE sealing (WORM-locked upon seal).
    let ext_jcs =
        canonicalize_jcs_string(&json!({ "stockCompensation": &receipt })).map_err(invalid)?;
    let updated = tx
        .data()
        .execute(
            "UPDATE doc_header SET ext=$3 WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
            vec![
                Param::from(ctx.org_id.as_str()),
                Param::from(reversal_doc_id.as_str()),
                Param::from(ext_jcs),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(blocked(
            "aifina.docs.compensation_seal_failed",
            "failed to attach compensation receipt before sealing",
        ));
    }

    // 13. Seal reversal document and mark original document REVERSED atomically.
    tx.seal(&reversal_doc_id, &reversal_doc_number, 0).await?;
    tx.mark_reversed(&req.doc_id).await?;
    canonicalize_jcs_string(&receipt).map_err(invalid)
}

/// Step 3 (K18): Recover committed stock compensation by idempotency key and re-verify live state.
pub(crate) async fn recover(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    idempotency_key: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let key = idempotency_key.trim();
    if key.is_empty() {
        return Err(invalid("idempotency key is required"));
    }
    let KeyLookup::Visible(mut receipt) = find_compensation_by_key(db, ctx, key).await? else {
        let not_found = StockCompensationRecovery {
            status: "not_found".to_owned(),
            receipt: None,
            register_reconciled: false,
            ledger_reconciled: false,
            period_open: false,
            write_authorized: false,
            can_complete_replacement: false,
            block_reason: Some(
                "no committed stock compensation found for idempotency key".to_owned(),
            ),
            escalate_to: Some("owner".to_owned()),
        };
        return Ok(QueryPage {
            data: serde_json::to_value(not_found).map_err(invalid)?,
            next_cursor: None,
        });
    };

    // Independently re-read original and reversal movements from live DB.
    let orig = load_movements(db, &ctx.org_id, &receipt.original_doc_id, 1, false).await?;
    let rev = load_movements(db, &ctx.org_id, &receipt.reversal_doc_id, -1, true).await?;
    let register_reconciled = !receipt.lines.is_empty()
        && orig.len() == receipt.lines.len()
        && rev.len() == receipt.lines.len()
        && receipt.lines.iter().all(|line| {
            let o = orig.iter().find(|m| m.id == line.original_movement_id);
            let r = rev.iter().find(|m| m.id == line.reversal_movement_id);
            match (o, r) {
                (Some(o), Some(r)) => {
                    let o_qty = o.movement_sign.saturating_mul(o.qty_micro);
                    let r_qty = r.movement_sign.saturating_mul(r.qty_micro);
                    o.warehouse_id == line.warehouse_id
                        && r.warehouse_id == line.warehouse_id
                        && o.item_variant_id == line.item_variant_id
                        && r.item_variant_id == line.item_variant_id
                        && o_qty.checked_add(r_qty) == Some(0)
                        && o.amount_minor.checked_add(r.amount_minor) == Some(0)
                }
                _ => false,
            }
        });
    let ledger_reconciled = verify_ledger_storno_link(
        db,
        &ctx.org_id,
        &receipt.original_doc_id,
        receipt.net_amount.currency,
        &receipt.ledger_storno,
    )
    .await?;
    let period_open = is_register_period_open(db, &ctx.org_id, receipt.occurred_on).await?;
    let write_authorized = ctx.actor_kind == ActorKind::Human
        && (ctx.active_role_id == "standalone_owner"
            || authorize(ctx, Some("doc.primary.post"), false).is_ok());

    let (block_reason, escalate_to) = if !register_reconciled {
        (
            Some(
                "register movements do not reconcile to 0 across original and reversal".to_owned(),
            ),
            Some("methodologist".to_owned()),
        )
    } else if !ledger_reconciled {
        (
            Some("ledger storno group is not reconciled to 0".to_owned()),
            Some("methodologist".to_owned()),
        )
    } else if !period_open {
        (
            Some(
                "register period closed between compensation and replacement; keep both groups and escalate without new storno"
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

    receipt.replayed = true;
    let out = StockCompensationRecovery {
        status: "committed".to_owned(),
        receipt: Some(*receipt),
        register_reconciled,
        ledger_reconciled,
        period_open,
        write_authorized,
        can_complete_replacement: block_reason.is_none(),
        block_reason,
        escalate_to,
    };
    Ok(QueryPage {
        data: serde_json::to_value(out).map_err(invalid)?,
        next_cursor: None,
    })
}
