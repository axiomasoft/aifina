use super::*;
use aifina_bridges::finbridge::{InvoiceBalance, LotBalance, ScheduleReduction};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money, PartyId, PrefixedUlid};

/// Which remaining amounts belong to a posted receipt.
#[derive(Clone, Copy)]
pub enum BalanceKind {
    /// Creditable invoice gross and VAT.
    Invoice,
    /// Unsettled payment.
    Lot,
    /// Reversible portion of an allocation.
    Allocation,
}
impl BalanceKind {
    fn code(self) -> &'static str {
        match self {
            Self::Invoice => "INVOICE",
            Self::Lot => "LOT",
            Self::Allocation => "ALLOCATION",
        }
    }
}
/// Original invoice schedule and its current recognition state.
pub struct Schedule<'a> {
    /// Applied invoice reference.
    pub invoice: &'a str,
    /// Owner's buyer and contract.
    pub buyer: &'a PartyId,
    /// Contract for the service interval.
    pub contract: &'a PrefixedUlid,
    /// Inclusive service dates.
    pub service: DateRange,
    /// Original revenue net of VAT.
    pub total: Money,
}
impl<D: TaxStorePort> FinBridgeStore<D> {
    /// Create a balance once. The basis ref pins the payment's historical VAT for reversals.
    pub async fn insert_balance(
        &mut self,
        kind: BalanceKind,
        reference: &str,
        basis: &str,
        gross: Money,
        vat: Money,
    ) -> Result<()> {
        if gross.currency != vat.currency {
            return Err(invalid("balance currency mismatch"));
        }
        self.write(
            include_str!("../../../sql/finbridge/insert_balance.sql"),
            [
                id()?.into(),
                reference.into(),
                basis.into(),
                kind.code().into(),
                gross.currency.as_str().into(),
                gross.minor.into(),
                vat.minor.into(),
            ],
        )
        .await
    }
    /// Save remaining amounts using the currency and both previous amounts as a compare-and-swap.
    pub async fn replace_balance(
        &mut self,
        kind: BalanceKind,
        reference: &str,
        previous: (Money, Money),
        remaining: (Money, Money),
    ) -> Result<()> {
        let (gross, vat) = remaining;
        if [previous.0, previous.1, vat]
            .iter()
            .any(|m| m.currency != gross.currency)
        {
            return Err(invalid("balance currency mismatch"));
        }
        self.write(
            include_str!("../../../sql/finbridge/replace_balance.sql"),
            [
                reference.into(),
                gross.minor.into(),
                vat.minor.into(),
                kind.code().into(),
                gross.currency.as_str().into(),
                previous.0.minor.into(),
                previous.1.minor.into(),
            ],
        )
        .await
    }
    async fn balance(
        &mut self,
        kind: BalanceKind,
        reference: &str,
    ) -> Result<Option<(String, Money, Money)>> {
        self.rows(
            include_str!("../../../sql/finbridge/read_balance.sql"),
            [reference.into(), kind.code().into()],
        )
        .await?
        .pop()
        .map(|r| {
            let c = CurrencyCode::parse(&r["currency"]).map_err(invalid)?;
            let money = |k: &str| Money::new(r[k].parse().map_err(invalid)?, c).map_err(invalid);
            Ok((r["basis_ref"].clone(), money("gross")?, money("vat")?))
        })
        .transpose()
    }
    /// Current creditable balances; the historical rounding is in the invoice receipt.
    pub async fn invoice_balance(&mut self, reference: &str) -> Result<Option<InvoiceBalance>> {
        Ok(self
            .balance(BalanceKind::Invoice, reference)
            .await?
            .map(|(_, gross, vat)| InvoiceBalance {
                invoice_ref: reference.into(),
                gross,
                vat,
            }))
    }
    /// Read a lot or reversible allocation with its original payment rule.
    pub async fn lot_balance(
        &mut self,
        kind: BalanceKind,
        reference: &str,
    ) -> Result<Option<LotBalance>> {
        if matches!(kind, BalanceKind::Invoice) {
            return Err(invalid("expected a payment lot or allocation"));
        }
        let Some((payment_ref, gross, vat)) = self.balance(kind, reference).await? else {
            return Ok(None);
        };
        let rule = self
            .receipt(&payment_ref)
            .await?
            .ok_or_else(|| invalid("missing payment receipt"))?
            .vat_rule;
        Ok(Some(LotBalance {
            payment_ref,
            gross,
            vat,
            rule,
        }))
    }
    /// Initialize the net schedule without overwriting prior credits or recognized dates.
    pub async fn insert_schedule(
        &mut self,
        s: &Schedule<'_>,
        dates: &BTreeMap<BusinessDate, Money>,
    ) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/insert_schedule.sql"),
            [
                id()?.into(),
                s.invoice.into(),
                s.buyer.as_str().into(),
                s.contract.as_str().into(),
                s.service.start().to_string().into(),
                s.service.end().to_string().into(),
                s.total.currency.as_str().into(),
                s.total.minor.into(),
            ],
        )
        .await?;
        for (day, money) in dates {
            if money.currency != s.total.currency {
                return Err(invalid("installment currency mismatch"));
            }
            self.write(
                include_str!("../../../sql/finbridge/insert_installment.sql"),
                [
                    id()?.into(),
                    s.invoice.into(),
                    day.to_string().into(),
                    money.minor.into(),
                ],
            )
            .await?;
        }
        Ok(())
    }
    /// Subtract a previously projected credit from the still-pending original dates.
    pub async fn reduce_schedule(
        &mut self,
        adjustment_ref: &str,
        reduction: &ScheduleReduction,
    ) -> Result<()> {
        for (date, money) in &reduction.installments {
            self.write(
                include_str!("../../../sql/finbridge/insert_adjustment.sql"),
                [
                    id()?.into(),
                    reduction.invoice_ref.as_str().into(),
                    adjustment_ref.into(),
                    date.to_string().into(),
                    money.minor.into(),
                ],
            )
            .await?;
            self.write(
                include_str!("../../../sql/finbridge/reduce_installment.sql"),
                [
                    reduction.invoice_ref.as_str().into(),
                    date.to_string().into(),
                    money.minor.into(),
                    money.currency.as_str().into(),
                ],
            )
            .await?;
        }
        Ok(())
    }
    /// Immutable dated reductions by credit, in the original invoice currency.
    pub async fn adjustments(&mut self, invoice: &str) -> Result<Vec<Row>> {
        self.rows(
            include_str!("../../../sql/finbridge/read_adjustments.sql"),
            [invoice.into()],
        )
        .await
    }
    /// Clear the still-pending amount once the caller finishes posting all books.
    pub async fn finish_installment(
        &mut self,
        invoice: &str,
        date: BusinessDate,
        posted: Money,
    ) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/finish_installment.sql"),
            [
                invoice.into(),
                date.to_string().into(),
                posted.minor.into(),
                posted.currency.as_str().into(),
            ],
        )
        .await
    }
    /// Remaining dated installments; an empty schedule differs from an immediate invoice.
    pub async fn pending_schedule(
        &mut self,
        invoice: &str,
    ) -> Result<Option<BTreeMap<BusinessDate, Money>>> {
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/pending_schedule.sql"),
                [invoice.into()],
            )
            .await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let mut dates = BTreeMap::new();
        for r in rows {
            if let Some(date) = r.get("recognition_date") {
                dates.insert(
                    BusinessDate::parse(date).map_err(invalid)?,
                    Money::new(
                        r["pending"].parse().map_err(invalid)?,
                        CurrencyCode::parse(&r["currency"]).map_err(invalid)?,
                    )
                    .map_err(invalid)?,
                );
            }
        }
        Ok(Some(dates))
    }
    /// Seal the unique posting group for an invoice, recognition date and book.
    pub async fn record_recognition(
        &mut self,
        invoice: &str,
        date: BusinessDate,
        book: &str,
        group: &str,
        net: Money,
    ) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/record_recognition.sql"),
            [
                id()?.into(),
                invoice.into(),
                date.to_string().into(),
                book.into(),
                group.into(),
                net.minor.into(),
                net.currency.as_str().into(),
            ],
        )
        .await
    }
    /// Persist recognized net and schedule disposition after posting or storno.
    pub async fn update_schedule(
        &mut self,
        invoice: &str,
        recognized: Money,
        status: &str,
    ) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/update_schedule.sql"),
            [
                invoice.into(),
                recognized.minor.into(),
                status.into(),
                recognized.currency.as_str().into(),
            ],
        )
        .await
    }
}
