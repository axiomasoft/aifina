use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Requested posting with an explicit document revision and line dimensions.
pub(crate) struct Post {
    /// Ledger identity bound from the HTTP path or native command.
    pub doc_id: DocumentId,
    /// Compare-and-swap revision after the initial save.
    pub expected_draft_revision: i64,
    /// Scoped inventory resource for every source line.
    resources: BTreeMap<PrefixedUlid, Resource>,
}
/// Resolve dimensions against organization-owned inventory and value accepted quantities.
pub(crate) async fn movements(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    post: &Post,
) -> Result<Vec<aifina_ledger::domain::balance::Movement>, ProblemDetails> {
    if post.resources.len() != doc.lines.len() {
        return Err(invalid("resource required for every line"));
    }
    let dimensions = post.resources.iter().map(|(line, r)| {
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
        let resource = post
            .resources
            .get(&l.id)
            .ok_or_else(|| invalid("missing line dimension"))?;
        if resource.scope_kind != ScopeKind::StockSku {
            return Err(invalid("stock dimension required"));
        }
        if !known.contains(l.id.as_str()) {
            return Err(hidden());
        }
        let quantity = l.accepted_qty_scaled_11.unwrap_or(l.qty_scaled_11);
        if quantity.raw() != 0 {
            let amount = l
                .amounts_for(
                    quantity,
                    doc.header.totals.net.currency,
                    doc.header.minor_exponent,
                )
                .map_err(invalid)?
                .net
                .minor;
            lines.push(PostingLine {
                resource: resource.clone(),
                quantity,
                amount,
            });
        }
    }
    crate::posting::PrimaryDocRecorder {
        prior_cash: Money::zero(doc.header.totals.net.currency),
    }
    .prepare(lines)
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
/// Adjust register balances and seal the ledger header inside the receipt transaction.
pub(crate) async fn post(
    repo: &mut impl DocumentRepository,
    post: &Post,
    date: BusinessDate,
    node: &str,
    key: &str,
    moves: Vec<aifina_ledger::domain::balance::Movement>,
) -> Result<(), ProblemDetails> {
    for (resource, delta) in aggregate(moves.iter().map(|m| (m.resource.clone(), m.delta)))? {
        repo.adjust(&resource, delta, key).await?;
    }
    let n = repo.next_number(TYPE, date.inner().year(), node).await?;
    for m in moves {
        repo.record(&post.doc_id, date, &m).await?;
    }
    repo.seal(&post.doc_id, &n, post.expected_draft_revision)
        .await
}
