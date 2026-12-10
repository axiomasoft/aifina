//! Dated book mappings use the chart and journal on the caller's connection.
use super::*;
use aifina_core::{CurrencyCode, Money};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_pack_ru_bank::acquiring::{JournalMapping, group};
use aifina_pack_ru_connector::catering::posting::Entry;

/// Extend the transaction's document and journal repositories with its effective chart.
pub trait CateringTransaction: aifina_docs::transaction::PrimaryTransaction {
    /// Resolve effective account versions on the same connection.
    fn coa(&mut self) -> impl CoaRepository;
}
impl CateringTransaction for Repository<'_> {
    fn coa(&mut self) -> impl CoaRepository {
        crate::adapters::coa::SqliteCoaRepository::new(self.conn)
    }
}
pub(super) async fn seal(
    tx: &mut impl CateringTransaction,
    ctx: &TenantCtx,
    date: BusinessDate,
    legs: &[Entry<'_>],
    now: i64,
) -> Result<String> {
    let rub = CurrencyCode::RUB;
    let absolute = |n: i64| {
        Money::new(
            n.checked_abs().ok_or_else(|| invalid("amount overflow"))?,
            rub,
        )
        .map_err(invalid)
    };
    let mut valued = Vec::new();
    for e in legs {
        let [base, tax] = e.amounts;
        let [dr, cr] = e.accounts;
        let (dr, cr) = if base < 0 || (base == 0 && tax < 0) {
            (cr, dr)
        } else {
            (dr, cr)
        };
        valued.push((
            dr.to_owned(),
            cr.to_owned(),
            absolute(base)?,
            absolute(tax)?,
        ));
    }
    let mapping = JournalMapping::from_valuations(valued, rub);
    let posting = group(&mut tx.coa(), ctx, date, &[], &mapping, now).await?;
    let key = ExtensionId::generate();
    tx.commit_journal(posting, key.as_str()).await?;
    Ok(evidence::one(tx.data().rows("SELECT j.id FROM fin_journal_entry j JOIN core_organization g ON g.id=j.org_id WHERE j.org_id=$1 AND g.tenant_account_id=$2 AND j.idempotency_key=$3 AND j.book_code='RSBU'",bind![ctx.org_id.as_str(),ctx.tenant_id.as_str(),key.as_str()]).await?)?["id"].clone())
}
