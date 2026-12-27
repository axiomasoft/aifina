//! One agreement per cash document, protected by the owning receipt transaction.
use super::{Post, field, hidden, invalid, revision_conflict};
use aifina_core::{CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::balance::{Movement, Resource, ScopeKind};
use aifina_tax::ports::TaxStorePort;
use std::collections::BTreeMap;

pub(super) async fn bind(
    db: &mut impl TaxStorePort,
    org: &str,
    id: &str,
    agreement: &str,
    currency: &str,
) -> Result<(), ProblemDetails> {
    let count = db
        .execute(
            "INSERT INTO doc_primary_cash(org_id,id,agreement_id)
         SELECT org_id,$2,id FROM cat_contract
         WHERE org_id=$1 AND id=$3 AND currency=$4 AND is_active=TRUE",
            vec![org.into(), id.into(), agreement.into(), currency.into()],
        )
        .await?;
    if count != 1 {
        return Err(hidden());
    }
    Ok(())
}

pub(super) async fn inspect_prior(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
    resources: &BTreeMap<PrefixedUlid, Resource>,
    currency: CurrencyCode,
    lock_agreement: bool,
) -> Result<Option<Money>, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let links = db
        .rows(
            "SELECT agreement_id FROM doc_primary_cash WHERE org_id=$1 AND id=$2",
            vec![org.into(), doc_id.as_str().into()],
        )
        .await?;
    let scope = if links.is_empty() {
        ScopeKind::StockSku
    } else {
        ScopeKind::CashDesk50
    };
    if let Some((line, _)) = resources.iter().find(|(_, r)| r.scope_kind != scope) {
        return Err(crate::workbench::dimension_error(
            line,
            "resources must match the draft's agreement scope",
        ));
    }
    let Some(link) = links.first() else {
        return Ok(None);
    };
    let agreement = field(link, "agreement_id")?;
    if lock_agreement {
        // A single scoped PK rules out a second lock (and lock-order inversions).
        db.lock(org, agreement).await?;
    }
    // Separate statement after the lock so READ COMMITTED observes a racing winner.
    let rows = db
        .rows(
            "SELECT CAST(COALESCE(SUM(p.paid_minor),0) AS TEXT) AS paid
         FROM cat_contract c LEFT JOIN doc_primary_cash p
           ON p.org_id=c.org_id AND p.agreement_id=c.id AND p.paid_minor IS NOT NULL
           AND EXISTS (SELECT 1 FROM doc_primary_header h
                       WHERE h.org_id=p.org_id AND h.id=p.id AND h.currency_code=c.currency)
         WHERE c.org_id=$1 AND c.id=$2 AND c.currency=$3 AND c.is_active=TRUE GROUP BY c.id",
            vec![org.into(), agreement.into(), currency.as_str().into()],
        )
        .await?;
    let paid = field(rows.first().ok_or_else(hidden)?, "paid")?
        .parse()
        .map_err(invalid)?;
    Money::new(paid, currency).map(Some).map_err(invalid)
}

pub(super) async fn record(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    post: &Post,
    moves: &[Movement],
) -> Result<(), ProblemDetails> {
    let paid = crate::posting::cash_magnitude(moves.iter().map(|m| m.amount))?;
    let count = db.execute(
        "UPDATE doc_primary_cash SET paid_minor=$3 WHERE org_id=$1 AND id=$2 AND paid_minor IS NULL",
        vec![ctx.org_id.as_str().into(), post.doc_id.as_str().into(), paid.into()],
    ).await?;
    if count != 1 {
        return Err(revision_conflict());
    }
    Ok(())
}
