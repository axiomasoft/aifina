use super::*;
use aifina_bridges::finbridge::{FactType, PostingPlan, ValidatedFact};
use aifina_core::{DateRange, Money};

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn settlement_balances(
        &mut self,
        f: &ValidatedFact,
        p: &PostingPlan,
    ) -> Result<()> {
        let reference = p.source_fact_ref.as_str();
        if f.details().fact_type == FactType::CreditNoteIssued {
            return self.credit_balance(f, p).await;
        }
        if let Some(b) = &p.invoice_balance {
            self.insert_balance(BalanceKind::Invoice, reference, reference, b.gross, b.vat)
                .await?;
            if !p.schedule.is_empty() {
                let period = f
                    .details()
                    .service_period
                    .as_ref()
                    .ok_or_else(|| invalid("missing service period"))?;
                let dates = p.schedule.iter().map(|r| (r.date, r.rsbu.amount)).collect();
                self.insert_schedule(
                    &Schedule {
                        invoice: reference,
                        buyer: &p.dimensions.buyer,
                        contract: super::settlement::contract(p)?,
                        service: DateRange::new(period.start_date, period.end_date)
                            .map_err(invalid)?,
                        total: b.gross.checked_sub(b.vat).map_err(invalid)?,
                    },
                    &dates,
                )
                .await?;
            }
        }
        let Some(l) = &p.lot else { return Ok(()) };
        if f.details().fact_type == FactType::PaymentCaptured {
            return self
                .insert_balance(BalanceKind::Lot, reference, reference, l.gross, l.vat)
                .await;
        }
        let b = self
            .lot_balance(BalanceKind::Lot, &l.payment_ref)
            .await?
            .ok_or_else(|| invalid("missing capture lot"))?;
        self.replace_balance(
            BalanceKind::Lot,
            &l.payment_ref,
            (b.gross, b.vat),
            (
                b.gross.checked_add(l.gross).map_err(invalid)?,
                b.vat.checked_add(l.vat).map_err(invalid)?,
            ),
        )
        .await?;
        let zero = Money::zero(l.gross.currency);
        match f.details().fact_type {
            FactType::AllocationApplied => {
                self.insert_balance(
                    BalanceKind::Allocation,
                    reference,
                    &l.payment_ref,
                    zero.checked_sub(l.gross).map_err(invalid)?,
                    zero.checked_sub(l.vat).map_err(invalid)?,
                )
                .await
            }
            FactType::AllocationReversed => {
                self.replace_balance(
                    BalanceKind::Allocation,
                    f.details()
                        .original_fact_ref
                        .as_deref()
                        .ok_or_else(|| invalid("missing reversed allocation"))?,
                    (l.gross, l.vat),
                    (zero, zero),
                )
                .await
            }
            _ => Ok(()),
        }
    }
}
