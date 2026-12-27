//! Atomic replacement completion (F17a) operation.
use super::{
    CompleteReplacementRequest, ReceiptReplacementReceipt, ReplacementKeyLookup,
    ReplacementLineResult, are_ledger_periods_open, find_replacement_by_key,
    find_replacement_for_original, is_human_write_authorized, recover_f16_storno_group,
    verify_compensation_reconciled,
};
use crate::{
    invalid,
    scaled_qty_price::validate_document,
    storage::{
        self, TYPE,
        compensation::{
            KeyLookup, blocked, find_compensation_by_key, load_header, load_movements, sha256_hex,
        },
        field,
    },
    transaction::PrimaryTransaction,
};
use aifina_core::{
    DocumentId, JournalEntryId, Money, ProblemDetails, QtyMicro, TenantCtx, canonicalize_jcs_string,
};
use aifina_ledger::domain::{
    balance::{ScopeKind, aggregate, exact_micro},
    documents::Draft,
};
use aifina_ports::DualDbSqlTx;
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use serde_json::json;

/// K18/K19 Step 2: Re-verify F16, F17c, version, authz, and periods, then atomically create,
/// post, and seal the replacement receipt under its own idempotency key.
pub(crate) async fn complete<T: PrimaryTransaction>(
    tx: &mut T,
    ctx: &TenantCtx,
    raw_payload: &str,
    idempotency_key: &str,
) -> Result<String, ProblemDetails> {
    let key = idempotency_key.trim();
    if key.is_empty() {
        return Err(invalid("replacement idempotency key is required"));
    }
    let req: CompleteReplacementRequest = serde_json::from_str(raw_payload).map_err(invalid)?;
    if req.reason.trim().is_empty() {
        return Err(invalid("replacement reason is required"));
    }
    if req.storno_idempotency_key.trim().is_empty()
        || req.compensation_idempotency_key.trim().is_empty()
    {
        return Err(invalid(
            "stornoIdempotencyKey and compensationIdempotencyKey are required",
        ));
    }
    if req.storno_idempotency_key.trim() == key || req.compensation_idempotency_key.trim() == key {
        return Err(invalid(
            "replacement must use a separate idempotency key distinct from storno/compensation",
        ));
    }
    if req.replacement_document.header.id == req.original_doc_id {
        return Err(invalid(
            "replacement document must have a new document ID distinct from original",
        ));
    }
    validate_document(&req.replacement_document)?;
    let payload_sha256 = sha256_hex(canonicalize_jcs_string(&req).map_err(invalid)?.as_bytes());
    verify_org(&mut tx.data(), ctx).await?;

    // 1. Re-verify current human write authorization BEFORE any lookup/replay or lock.
    if !is_human_write_authorized(ctx) {
        return Err(ProblemDetails::from_code(
            "aifina.authz.forbidden",
            "human actor with doc.primary.post permission required to complete replacement",
        )
        .with_status(403));
    }

    // 2. Org-wide idempotency lookup (prevents cross-direction key collisions without leaks).
    match find_replacement_by_key(&mut tx.data(), ctx, key).await? {
        ReplacementKeyLookup::Visible(mut existing) => {
            if existing.payload_sha256 != payload_sha256
                || existing.original_doc_id != req.original_doc_id
            {
                return Err(blocked(
                    "aifina.idempotency.payload_mismatch",
                    "replacement idempotency key already used for a different payload",
                ));
            }
            existing.replayed = true;
            return canonicalize_jcs_string(&existing).map_err(invalid);
        }
        ReplacementKeyLookup::HiddenDirection => {
            return Err(blocked(
                "aifina.idempotency.payload_mismatch",
                "replacement idempotency key already used for a different payload",
            ));
        }
        ReplacementKeyLookup::NotFound => {}
    }

    // 3. Verify original document existence & direction visibility BEFORE state checks.
    let orig_header = load_header(&mut tx.data(), ctx, &req.original_doc_id).await?;

    // 4. Serialize competing replacements for the same original document inside the transaction.
    tx.data()
        .lock_entity(
            ctx.org_id.as_str(),
            &format!("receipt_replacement:{}", req.original_doc_id),
        )
        .await?;

    // 5. Reject a second replacement under a different key (one replacement per original).
    if let Some(existing) =
        find_replacement_for_original(&mut tx.data(), ctx, &req.original_doc_id).await?
    {
        return Err(blocked(
            "aifina.docs.replacement_already_committed",
            format!(
                "original receipt already replaced by document {}",
                existing.replacement_doc_id
            ),
        ));
    }

    // 6. Verify original document status, F06 draft_revision, and currency consistency.
    if orig_header.draft_revision != req.expected_source_draft_revision {
        return Err(blocked(
            "aifina.ledger.draft_revision_conflict",
            format!(
                "expected source draft revision {}, found {}",
                req.expected_source_draft_revision, orig_header.draft_revision
            ),
        ));
    }
    if orig_header.status != "REVERSED" {
        return Err(blocked(
            "aifina.docs.replacement_precondition_failed",
            format!(
                "expected REVERSED original document before replacement, found {}",
                orig_header.status
            ),
        ));
    }
    let repl_doc = &req.replacement_document;
    let repl_date = repl_doc.header.economic_date;
    let currency = repl_doc.header.totals.gross.currency;
    if currency != orig_header.currency {
        return Err(blocked(
            "aifina.docs.currency_mismatch",
            "replacement document currency must match original document currency",
        ));
    }

    // 7. Re-verify live F16 storno group by storno_idempotency_key.
    let (storno, ledger_reconciled) =
        recover_f16_storno_group(&mut tx.data(), ctx, req.storno_idempotency_key.trim())
            .await?
            .ok_or_else(|| {
                blocked(
                    "aifina.docs.ledger_storno_unreconciled",
                    "sealed F16 full storno group not found for stornoIdempotencyKey",
                )
            })?;
    if !ledger_reconciled || storno.original_doc_id != req.original_doc_id {
        return Err(blocked(
            "aifina.docs.ledger_storno_unreconciled",
            "F16 original and storno posting groups do not reconcile to 0 for this document",
        ));
    }

    // 8. Re-verify live F17c stock compensation by compensation_idempotency_key.
    let comp = match find_compensation_by_key(
        &mut tx.data(),
        ctx,
        req.compensation_idempotency_key.trim(),
    )
    .await?
    {
        KeyLookup::Visible(c) => *c,
        KeyLookup::HiddenDirection | KeyLookup::NotFound => {
            return Err(blocked(
                "aifina.docs.stock_compensation_unreconciled",
                "committed F17c stock compensation not found for compensationIdempotencyKey",
            ));
        }
    };
    if comp.original_doc_id != req.original_doc_id
        || comp.source_draft_revision != req.expected_source_draft_revision
        || comp.ledger_storno.original_posting_group_id != storno.original_posting_group_id
        || comp.ledger_storno.storno_posting_group_id != storno.storno_posting_group_id
        || !verify_compensation_reconciled(&mut tx.data(), &ctx.org_id, &comp).await?
    {
        return Err(blocked(
            "aifina.docs.stock_compensation_unreconciled",
            "F17c stock compensation does not reconcile all positions to 0",
        ));
    }

    // 9. Re-verify REGISTER and all ledger book periods BEFORE writing any replacement rows.
    tx.check_period(repl_date).await?;
    let policy = storage::load_posting_policy(&mut tx.data(), ctx).await?;
    let mut required_books: Vec<String> = storno.books.clone();
    for book in &policy.mandatory_books {
        let code = book.as_str().to_owned();
        if !required_books.contains(&code) {
            required_books.push(code);
        }
    }
    if !are_ledger_periods_open(&mut tx.data(), &ctx.org_id, &required_books, repl_date).await? {
        return Err(blocked(
            "aifina.ledger.period_closed",
            "accounting period is closed for replacement date; keep original and storno groups without new storno",
        ));
    }

    // 10. Create replacement primary draft + normalized graph inside the same transaction.
    let repl_id = repl_doc.header.id.clone();
    let draft = Draft {
        doc_id: repl_id.clone(),
        doc_type: TYPE.into(),
        economic_date: repl_date,
        currency,
        direction_id: orig_header.direction_id.clone(),
    };
    tx.create(&draft).await?;
    let (locked_date, locked_currency) = storage::lock(tx, &repl_id, 0).await?;
    if locked_date != repl_date || locked_currency != currency {
        return Err(invalid("ledger date or currency mismatch"));
    }
    storage::save(&mut tx.data(), ctx, repl_doc, T::POSTGRES, None).await?;
    tx.finish_patch(
        &repl_id,
        0,
        repl_doc.header.totals.gross,
        repl_doc.header.totals.vat,
    )
    .await?;

    // 11. Compute validated register movements & post to ledger books via post_with_hooks.
    let post = storage::Post {
        doc_id: repl_id.clone(),
        expected_draft_revision: 1,
        resources: req.resources.clone(),
        preview_token: req.preview_token.clone(),
    };
    storage::verify_preview_token(
        &mut tx.data(),
        ctx,
        repl_doc,
        1,
        &policy,
        &req.resources,
        req.preview_token.as_deref(),
    )
    .await?;
    let moves = storage::movements(&mut tx.data(), ctx, repl_doc, &post).await?;
    let base_group = storage::build_base_posting_group(
        &mut tx.data(),
        ctx,
        repl_doc,
        repl_date,
        currency,
        &policy,
    )
    .await?;
    tx.post_with_hooks(&repl_id, repl_date, currency, base_group, key)
        .await?;
    if policy.is_mandatory() {
        let sealed_count = storage::verify_mandatory_sealed_group(
            &mut tx.data(),
            ctx,
            repl_doc,
            repl_date,
            currency,
            &policy,
        )
        .await?;
        storage::require_sealed_group(sealed_count)?;
    }

    // 12. Adjust register balances, allocate gapless number, and record replacement movements.
    for (resource, delta) in aggregate(moves.iter().map(|m| (m.resource.clone(), m.delta)))? {
        tx.adjust(&resource, delta, key).await?;
    }
    let node = tx.writer_node()?;
    let replacement_doc_number = tx
        .next_number(TYPE, repl_date.inner().year(), &node)
        .await?;
    for movement in &moves {
        tx.record(&repl_id, repl_date, movement).await?;
    }

    // 13. Read back committed replacement movements and sealed journal entries inside the tx.
    let persisted_moves = load_movements(&mut tx.data(), &ctx.org_id, &repl_id, 1, false).await?;
    let (lines, total_qty, total_amt) =
        build_replacement_lines(repl_doc, &req.resources, &persisted_moves, currency)?;
    let (replacement_posting_group_id, replacement_entry_ids) =
        load_replacement_journal_ids(&mut tx.data(), &ctx.org_id, &repl_id).await?;

    let receipt = ReceiptReplacementReceipt {
        aggregate_id: repl_id.clone(),
        idempotency_key: key.to_owned(),
        storno_idempotency_key: storno.storno_idempotency_key,
        compensation_idempotency_key: comp.idempotency_key,
        org_id: ctx.org_id.clone(),
        direction_id: orig_header.direction_id,
        original_doc_id: req.original_doc_id,
        original_doc_number: storno.original_doc_number,
        source_draft_revision: orig_header.draft_revision,
        reversal_doc_id: comp.reversal_doc_id,
        reversal_doc_number: comp.reversal_doc_number,
        replacement_doc_id: repl_id.clone(),
        replacement_doc_number: replacement_doc_number.clone(),
        original_entry_id: storno.original_entry_id,
        original_posting_group_id: storno.original_posting_group_id,
        storno_entry_id: storno.storno_entry_id,
        storno_posting_group_id: storno.storno_posting_group_id,
        replacement_posting_group_id,
        replacement_entry_ids,
        original_author: storno.original_author,
        storno_author: storno.storno_author,
        replacement_author: ctx.actor_id.as_str().to_owned(),
        original_economic_date: storno.original_economic_date,
        storno_occurred_on: storno.storno_occurred_on,
        replacement_occurred_on: repl_date,
        reason: req.reason.trim().to_owned(),
        payload_sha256,
        lines,
        total_qty_micro: QtyMicro(total_qty),
        total_amount: Money::new(total_amt, currency).map_err(invalid)?,
        replayed: false,
    };

    // 14. Persist both `resources` and `receiptReplacement` in doc_header.ext BEFORE sealing (WORM).
    let ext_jcs = canonicalize_jcs_string(&json!({
        "resources": &req.resources,
        "receiptReplacement": &receipt,
    }))
    .map_err(invalid)?;
    let updated = tx
        .data()
        .execute(
            "UPDATE doc_header SET ext=$3 WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
            vec![
                Param::from(ctx.org_id.as_str()),
                Param::from(repl_id.as_str()),
                Param::from(ext_jcs),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(blocked(
            "aifina.docs.replacement_seal_failed",
            "failed to persist replacement receipt linkage before sealing",
        ));
    }

    // 15. Seal replacement header atomically (draft_revision = 1 after finish_patch).
    tx.seal(&repl_id, &replacement_doc_number, 1).await?;
    canonicalize_jcs_string(&receipt).map_err(invalid)
}

fn build_replacement_lines(
    doc: &crate::model::PrimaryDocument,
    resources: &std::collections::BTreeMap<
        aifina_core::PrefixedUlid,
        aifina_ledger::domain::balance::Resource,
    >,
    persisted: &[crate::storage::compensation::StoredMovement],
    currency: aifina_core::CurrencyCode,
) -> Result<(Vec<ReplacementLineResult>, i64, i64), ProblemDetails> {
    let mut used = vec![false; persisted.len()];
    let mut out = Vec::with_capacity(doc.lines.len());
    let mut total_qty = 0_i64;
    let mut total_amt = 0_i64;
    for line in &doc.lines {
        let resource = resources
            .get(&line.id)
            .ok_or_else(|| invalid("missing line resource"))?;
        let qty_scaled = line.accepted_qty_scaled_11.unwrap_or(line.qty_scaled_11);
        let qty_micro = exact_micro(qty_scaled)?.raw();
        if qty_micro <= 0 {
            continue;
        }
        let amount_minor = line
            .amounts_for(qty_scaled, currency, doc.header.minor_exponent)
            .map_err(invalid)?
            .net
            .minor;
        let idx = persisted
            .iter()
            .enumerate()
            .position(|(i, m)| {
                !used[i]
                    && m.scope_kind == ScopeKind::StockSku.key()
                    && m.warehouse_id == resource.warehouse_id
                    && m.item_variant_id == resource.item_variant_id
                    && m.movement_sign == 1
                    && m.qty_micro == qty_micro
                    && m.amount_minor == amount_minor
                    && m.currency == currency
            })
            .ok_or_else(|| {
                blocked(
                    "aifina.docs.replacement_movement_mismatch",
                    format!(
                        "persisted replacement movement missing for line {}",
                        line.id
                    ),
                )
            })?;
        used[idx] = true;
        total_qty = total_qty
            .checked_add(qty_micro)
            .ok_or_else(|| invalid("replacement qty overflow"))?;
        total_amt = total_amt
            .checked_add(amount_minor)
            .ok_or_else(|| invalid("replacement amount overflow"))?;
        out.push(ReplacementLineResult {
            line_id: line.id.clone(),
            warehouse_id: resource.warehouse_id.clone(),
            item_variant_id: resource.item_variant_id.clone(),
            movement_id: persisted[idx].id.clone(),
            qty_micro: QtyMicro(qty_micro),
            amount: Money::new(amount_minor, currency).map_err(invalid)?,
        });
    }
    if out.is_empty() || used.iter().any(|u| !*u) {
        return Err(blocked(
            "aifina.docs.replacement_movement_mismatch",
            "persisted replacement movements do not match lines 1:1",
        ));
    }
    Ok((out, total_qty, total_amt))
}

async fn load_replacement_journal_ids(
    db: &mut impl TaxStorePort,
    org_id: &aifina_core::OrgId,
    repl_doc_id: &DocumentId,
) -> Result<(Option<JournalEntryId>, Vec<JournalEntryId>), ProblemDetails> {
    let rows = db
        .rows(
            "SELECT e.id, e.posting_group_id \
             FROM fin_journal_entry e \
             JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id \
             WHERE e.org_id=$1 AND e.document_id=$2 \
             ORDER BY e.book_code ASC, e.id ASC",
            vec![org_id.as_str().into(), repl_doc_id.as_str().into()],
        )
        .await?;
    let mut group_id = None;
    let mut entry_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        if group_id.is_none() {
            group_id =
                Some(JournalEntryId::parse(field(row, "posting_group_id")?).map_err(invalid)?);
        }
        entry_ids.push(JournalEntryId::parse(field(row, "id")?).map_err(invalid)?);
    }
    Ok((group_id, entry_ids))
}
