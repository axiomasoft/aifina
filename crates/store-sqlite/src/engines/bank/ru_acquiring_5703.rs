//! Settlement of funds in transit and recognition of commission under 425-ФЗ.
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TenantCtx};
use aifina_ports::AcquiringSlip;
use aifina_tax::{
    application::engine::TaxEngine,
    domain::{entry_kind::EntryKind, quote::Quote},
    ports::contracts::TaxContext,
};
use aifina_treasury::acquiring::{
    posting_service::{AcquiringPostingService, CashBasisSplitEvent, Posting, SettlementPosting},
    slip_net,
};

/// RU settlement policy. The fee source document carries the taxable (VAT-exclusive)
/// fee basis. The quoted tax and that basis must exactly reconstruct the withheld fee.
pub struct RuAcquiringPostingService<'a, E> {
    /// Authenticated read-only tax quote facade.
    pub tax_engine: &'a E,
    /// Filing unit and fee document for this slip (unnecessary for an exempt transfer).
    pub fee_document: Option<&'a TaxContext>,
}

fn invalid(message: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.invalid_acquiring_fee", message.to_string())
        .with_status(422)
}

impl<E: TaxEngine> AcquiringPostingService for RuAcquiringPostingService<'_, E> {
    async fn settlement(
        &self,
        ctx: &TenantCtx,
        date: BusinessDate,
        slip: &AcquiringSlip,
    ) -> Result<SettlementPosting, ProblemDetails> {
        let quote = if slip.is_sbp || slip.fee_amount.minor == 0 {
            None
        } else {
            let input = self
                .fee_document
                .ok_or_else(|| invalid("missing fee tax context"))?;
            Some(self.tax_engine.quote(ctx, input).await?)
        };
        settlement(date, slip, quote.as_ref())
    }
}

pub(crate) fn settlement(
    date: BusinessDate,
    slip: &AcquiringSlip,
    quote: Option<&Quote>,
) -> Result<SettlementPosting, ProblemDetails> {
    let net = slip_net(slip).map_err(invalid)?;
    let fee = slip.fee_amount;
    let zero = Money::zero(fee.currency);
    if net.currency != CurrencyCode::RUB {
        return Err(invalid("expected ruble settlement"));
    }
    let vat = if slip.is_sbp || fee == zero {
        zero
    } else {
        let q = quote.ok_or_else(|| invalid("missing fee quote"))?;
        let mut vat = zero;
        let mut basis = zero;
        for leg in q
            .legs
            .iter()
            .filter(|l| l.entry_kind == EntryKind::TaxInput)
        {
            if leg.base.minor < 0 || leg.tax.minor < 0 {
                return Err(invalid("negative input VAT basis or tax"));
            }
            vat = vat.checked_add(leg.tax).map_err(invalid)?;
            basis = basis.checked_add(leg.base).map_err(invalid)?;
        }
        if basis != q.basis.amount || basis.checked_add(vat).map_err(invalid)? != fee {
            return Err(invalid(
                "quoted fee basis and input VAT differ from settlement fee",
            ));
        }
        vat
    };
    let expense = fee.checked_sub(vat).map_err(invalid)?;
    let entries = [("51", net), ("91.02", expense), ("19.04", vat)]
        .into_iter()
        .filter(|(_, amount)| amount.minor > 0)
        .map(|(debit, amount)| Posting {
            debit,
            credit: "57.03",
            amount,
        })
        .collect();
    Ok(SettlementPosting {
        entries,
        cash_basis: CashBasisSplitEvent {
            settlement_date: date,
            gross_income: slip.gross_amount,
            withheld_fee: fee,
        },
    })
}
