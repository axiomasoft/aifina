use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Requested posting with an explicit document revision and line dimensions.
pub(crate) struct Post {
    /// Ledger identity bound from the HTTP path or native command.
    pub doc_id: DocumentId,
    /// Compare-and-swap revision after the initial save.
    pub expected_draft_revision: i64,
    /// Scoped stock or cash resource for every source line.
    pub(crate) resources: BTreeMap<PrefixedUlid, Resource>,
    /// Snapshot token returned by `studio.posting_preview.*` for review verification.
    #[serde(default)]
    pub(crate) preview_token: Option<String>,
}
/// Compute validated register movements without side effects; optionally lock cash agreements.
async fn compute_movements(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    doc_id: &DocumentId,
    resources: &BTreeMap<PrefixedUlid, Resource>,
    lock_cash: bool,
) -> Result<(Vec<aifina_ledger::domain::balance::Movement>, bool), ProblemDetails> {
    if let Some(line) = doc
        .lines
        .iter()
        .find(|line| !resources.contains_key(&line.id))
    {
        return Err(crate::workbench::dimension_error(
            &line.id,
            "resource required for every line",
        ));
    }
    if resources.len() != doc.lines.len() {
        return Err(invalid("unexpected line dimension").with_status(422));
    }
    let currency = doc.header.totals.net.currency;
    let cash = cash::inspect_prior(db, ctx, doc_id, resources, currency, lock_cash).await?;
    let dimensions = resources
        .iter()
        .filter(|(_, r)| r.scope_kind == ScopeKind::StockSku)
        .map(|(line, r)| {
            Ok([
                line.as_str().into(),
                ctx.org_id.as_str().into(),
                r.warehouse_id.as_str().into(),
                r.item_variant_id.as_str().into(),
            ])
        });
    let mut known = std::collections::BTreeSet::new();
    for batch in value_batches(dimensions) {
        let (values, args) = batch?;
        let sql = format!("WITH batch(line,org,warehouse,item) AS (VALUES {values})
            SELECT line FROM batch b WHERE EXISTS (SELECT 1 FROM inv_availability_slot s
            WHERE s.org_id=b.org AND s.scope_kind='STOCK_SKU' AND s.warehouse_id=b.warehouse AND s.item_variant_id=b.item)");
        for mut row in db.rows(&sql, args).await? {
            known.insert(row.remove("line").ok_or_else(hidden)?);
        }
    }
    let mut lines = Vec::with_capacity(doc.lines.len());
    for l in &doc.lines {
        let resource = resources
            .get(&l.id)
            .ok_or_else(|| invalid("missing line dimension"))?;
        if cash.is_none() && !known.contains(l.id.as_str()) {
            return Err(hidden());
        }
        let quantity = l.accepted_qty_scaled_11.unwrap_or(l.qty_scaled_11);
        if quantity.raw() != 0 {
            let amounts = l
                .amounts_for(quantity, currency, doc.header.minor_exponent)
                .map_err(invalid)?;
            let amount = if cash.is_some() {
                amounts.gross
            } else {
                amounts.net
            }
            .minor;
            lines.push(PostingLine {
                resource: resource.clone(),
                quantity,
                amount,
            });
        }
    }
    let moves = crate::posting::PrimaryDocRecorder {
        prior_cash: cash.unwrap_or(Money::zero(currency)),
    }
    .prepare(lines)?;
    Ok((moves, cash.is_some()))
}
/// Pure read-only movement preview without agreement locks or `doc_primary_cash` updates.
pub(crate) async fn preview_movements(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    resources: &BTreeMap<PrefixedUlid, Resource>,
) -> Result<Vec<aifina_ledger::domain::balance::Movement>, ProblemDetails> {
    let (moves, _) = compute_movements(db, ctx, doc, &doc.header.id, resources, false).await?;
    Ok(moves)
}
/// Value accepted quantities at net for stock and gross for cash settlement.
pub(crate) async fn movements(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    post: &Post,
) -> Result<Vec<aifina_ledger::domain::balance::Movement>, ProblemDetails> {
    let (moves, is_cash) =
        compute_movements(db, ctx, doc, &post.doc_id, &post.resources, true).await?;
    if is_cash {
        cash::record(db, ctx, post, &moves).await?;
    }
    Ok(moves)
}
/// Lock the ledger header and the open period before loading posting data.
pub(crate) async fn lock(
    repo: &mut impl DocumentRepository,
    id: &DocumentId,
    revision: i64,
) -> Result<(BusinessDate, CurrencyCode), ProblemDetails> {
    let (kind, date, currency) = repo.lock_draft(id, revision).await?;
    if kind != TYPE {
        return Err(revision_conflict());
    }
    repo.check_period(date).await?;
    Ok((date, currency))
}
/// Reject sealing when a mandatory-book posting produced zero sealed journal entries.
pub fn require_sealed_group(sealed_entry_count: usize) -> Result<(), ProblemDetails> {
    if sealed_entry_count == 0 {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.missing_posting_group",
            "Mandatory posting book requires at least one sealed journal entry",
        )
        .with_status(409));
    }
    Ok(())
}
/// Adjust register balances, allocate a document number, record movements, and seal the header
/// inside the active write transaction.
async fn seal_movements_and_header(
    repo: &mut impl DocumentRepository,
    doc_id: &DocumentId,
    expected_draft_revision: i64,
    date: BusinessDate,
    node: &str,
    key: &str,
    moves: Vec<aifina_ledger::domain::balance::Movement>,
) -> Result<String, ProblemDetails> {
    if expected_draft_revision < 0 {
        return Err(revision_conflict());
    }
    for (resource, delta) in aggregate(moves.iter().map(|m| (m.resource.clone(), m.delta)))? {
        repo.adjust(&resource, delta, key).await?;
    }
    let number = repo.next_number(TYPE, date.inner().year(), node).await?;
    for movement in moves {
        repo.record(doc_id, date, &movement).await?;
    }
    repo.seal(doc_id, &number, expected_draft_revision).await?;
    Ok(number)
}
/// Adjust register balances and seal the ledger header inside the receipt transaction.
pub(crate) async fn post(
    repo: &mut impl DocumentRepository,
    post: &Post,
    date: BusinessDate,
    node: &str,
    key: &str,
    moves: Vec<aifina_ledger::domain::balance::Movement>,
) -> Result<(), ProblemDetails> {
    seal_movements_and_header(
        repo,
        &post.doc_id,
        post.expected_draft_revision,
        date,
        node,
        key,
        moves,
    )
    .await?;
    Ok(())
}
/// Parameters for sealing a document after verifying a sealed journal group.
pub struct SealedPostTarget<'a> {
    /// Target document identifier.
    pub doc_id: &'a DocumentId,
    /// Expected draft revision before sealing.
    pub expected_draft_revision: i64,
    /// Effective economic date.
    pub date: BusinessDate,
    /// Numbering subseries writer node.
    pub node: &'a str,
    /// Idempotency attempt key for register adjustments.
    pub key: &'a str,
}
/// Adjust register balances and seal the header only after verifying a sealed journal group.
///
/// Production callers on mandatory books (see `crate::transaction::command`) must obtain
/// `sealed_entry_count` from `verify_mandatory_sealed_group` inside the same active write
/// transaction after `post_with_hooks`. Operational-only profiles continue to use [`post`].
pub async fn post_requiring_sealed_group(
    repo: &mut impl DocumentRepository,
    target: SealedPostTarget<'_>,
    moves: Vec<aifina_ledger::domain::balance::Movement>,
    sealed_entry_count: usize,
) -> Result<String, ProblemDetails> {
    require_sealed_group(sealed_entry_count)?;
    seal_movements_and_header(
        repo,
        target.doc_id,
        target.expected_draft_revision,
        target.date,
        target.node,
        target.key,
        moves,
    )
    .await
}
