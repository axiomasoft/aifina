//! Host-independent posting plans in the accounting currency of the RU pack.
fn bad_pack(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_pack_data", detail.to_string()).with_status(422)
}
use aifina_bridges::shift_close::{Network, Receipt, Shift, Tender};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, ProblemDetails, RationalRate, RoundingMode, WireMoney,
    money::apply_rational_rate,
};
use aifina_tax::domain::pack::PackData;
use aifina_treasury::acquiring::reconciliation_engine::{
    AcquiringReconciliationEngine, FiscalReceipt, MatchReferences, ReceiptLink, RegistryEvidence,
};
use std::collections::BTreeMap;

/// One balanced correspondence in the statutory and tax books.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Resolved debit and credit account codes.
    pub accounts: [&'a str; 2],
    /// Signed book and tax amounts in RUB minor units (negative means storno).
    pub amounts: [i64; 2],
}
/// Dated account and inventory policy from an activated release.
pub struct Books<'a> {
    accounts: &'a BTreeMap<String, String>,
    attrs: &'a BTreeMap<String, String>,
}
impl<'a> Books<'a> {
    /// Select only the dated federal catalog.
    pub fn from_pack(pack: &'a PackData, date: BusinessDate) -> Option<Self> {
        Some(Self {
            accounts: &pack.accounts,
            attrs: pack
                .catalog_attrs
                .get("catering_year")?
                .get(&date.inner().year().to_string())?,
        })
    }
    fn entry(&self, dr: &str, cr: &str, book: i64, tax: i64) -> Result<Entry<'a>, ProblemDetails> {
        let account = |role: &str| {
            self.attrs
                .get(role)
                .or_else(|| self.accounts.get(role))
                .map(String::as_str)
                .ok_or_else(|| bad_pack(role))
        };
        Ok(Entry {
            accounts: [account(dr)?, account(cr)?],
            amounts: [book, tax],
        })
    }
    fn rate(&self, num: &str, den: &str) -> Result<RationalRate, ProblemDetails> {
        let n = |k: &str| {
            self.attrs
                .get(k)
                .ok_or_else(|| bad_pack(k))?
                .parse::<i64>()
                .map_err(bad_pack)
        };
        let rate = RationalRate::new(n(num)?, n(den)?).map_err(bad_pack)?;
        if !(0..=rate.den()).contains(&rate.num())
            || self.attrs.get("rounding").map(String::as_str) != Some("HALF_UP")
        {
            return Err(bad_pack("invalid restaurant rate"));
        }
        Ok(rate)
    }
    /// Confirmed food cost passes through production. Purchased goods go directly to COGS.
    pub fn kitchen(
        &self,
        cost: Option<Money>,
        purchased: bool,
    ) -> Result<Valuation<'a>, ProblemDetails> {
        let Some(cost) = cost else {
            return Ok(Valuation::PendingValuation);
        };
        let n = rubles(cost)?;
        let entries = if purchased {
            vec![self.entry("cogs", "goods_inventory", n, n)?]
        } else {
            vec![
                self.entry("main_production", "ingredients", n, n)?,
                self.entry("cogs", "main_production", n, n)?,
            ]
        };
        Ok(Valuation::Confirmed { cost, entries })
    }
    /// An unvalued count stays pending. Tax records the full surplus even after book regrading.
    pub fn inventory(
        &self,
        sheet: Option<&Inventory<'_>>,
    ) -> Result<Option<Vec<Entry<'a>>>, ProblemDetails> {
        let Some(sheet) = sheet else { return Ok(None) };
        let restore = self
            .attrs
            .get("restore_vat_on_shortage")
            .map(String::as_str);
        if restore != Some("false") {
            return Err(bad_pack("unsupported shortage VAT policy"));
        }
        let surplus = rubles(sheet.surplus)?;
        let shortage = rubles(sheet.shortage)?;
        let offset = if sheet.surplus_group.is_some() && sheet.surplus_group == sheet.shortage_group
        {
            surplus.min(shortage)
        } else {
            0
        };
        let cap = if shortage == 0 {
            0
        } else {
            apply_rational_rate(
                rubles(sheet.norm_basis)?,
                self.rate(
                    &format!("loss_{}_num", sheet.norm),
                    &format!("loss_{}_den", sheet.norm),
                )?,
                RoundingMode::HalfUp,
            )
            .map_err(bad_pack)?
        };
        let book_loss = shortage - offset;
        let excess = (book_loss - cap).max(0);
        let excess_role = if sheet.employee_liable {
            "employee_recovery"
        } else {
            "other_expense"
        };
        let entries = [
            self.entry("ingredients", "ingredients", offset, 0)?,
            self.entry("ingredients", "other_income", surplus - offset, surplus)?,
            self.entry("shortage", "ingredients", book_loss, shortage)?,
            self.entry(
                "main_production",
                "shortage",
                book_loss.min(cap),
                shortage.min(cap),
            )?,
            self.entry(excess_role, "shortage", excess, 0)?,
        ];
        Ok(Some(
            entries
                .into_iter()
                .filter(|e| e.amounts != [0, 0])
                .collect(),
        ))
    }

    /// Allocate actual tenders, deposits, prior recognition and dated VAT on taxable deposits.
    pub fn shift(
        &self,
        r: &Receipt,
        currency: CurrencyCode,
        allocation: Allocation,
    ) -> Result<Vec<Entry<'a>>, ProblemDetails> {
        let [_, _, advance] = r.sales;
        let [cash, card, sbp] = r.net;
        let [redeemed, credit] = r.settlements;
        let gift_cash = rubles(allocation.gift_cash)?;
        let prior = rubles(allocation.previously_recognized)?;
        if currency != CurrencyCode::RUB || gift_cash > advance || prior > redeemed {
            return Err(bad_pack("invalid settlement allocation"));
        }
        let gift_electronic = advance - gift_cash;
        let electronic = i128::from(card) + i128::from(sbp);
        let mut gross_cash = i128::from(cash);
        let mut gross_electronic = electronic;
        for refund in &r.refunds {
            if refund.tender == Tender::Cash {
                gross_cash += i128::from(refund.gross_minor)
            } else {
                gross_electronic += i128::from(refund.gross_minor)
            }
        }
        if i128::from(gift_cash) > gross_cash || i128::from(gift_electronic) > gross_electronic {
            return Err(bad_pack("gift tender exceeds payments"));
        }
        let cash_sale = i128::from(cash) - i128::from(gift_cash);
        let electronic_sale = electronic - i128::from(gift_electronic);
        let offset = i128::from(redeemed - prior);
        let mut entries = Vec::new();
        for (dr, cr, n) in [
            ("cash", "buyer_advance", i128::from(gift_cash)),
            ("acquiring", "buyer_advance", i128::from(gift_electronic)),
            ("cash", "sales_revenue", cash_sale),
            ("acquiring", "sales_revenue", electronic_sale),
            ("buyer_advance", "buyer_receivable", i128::from(prior)),
            ("buyer_advance", "sales_revenue", offset),
            ("postpayment", "sales_revenue", i128::from(credit)),
        ] {
            if n != 0 {
                let n = i64::try_from(n).map_err(bad_pack)?;
                entries.push(self.entry(dr, cr, n, n)?);
            }
        }
        if allocation.taxable_advance {
            let rate = self.rate("advance_vat_num", "advance_vat_den")?;
            for (dr, cr, n) in [
                ("vat_advance_received", "vat_payable", advance),
                ("vat_payable", "vat_advance_received", redeemed),
            ] {
                let vat = apply_rational_rate(n, rate, RoundingMode::HalfUp).map_err(bad_pack)?;
                if vat != 0 {
                    entries.push(self.entry(dr, cr, vat, 0)?);
                }
            }
        }
        Ok(entries)
    }
}
fn rubles(value: Money) -> Result<i64, ProblemDetails> {
    let n = WireMoney::from(value)
        .minor_in(CurrencyCode::RUB)
        .map_err(bad_pack)?;
    if n < 0 {
        return Err(bad_pack("negative valuation or allocation"));
    }
    Ok(n)
}
/// Trusted accounting evidence accompanying the fiscal receipt.
pub struct Allocation {
    /// Portion of issued gift advances received in cash.
    pub gift_cash: Money,
    /// Redemption of receivables already recognized as revenue.
    pub previously_recognized: Money,
    /// Advance subject to output VAT in the applicable regime.
    pub taxable_advance: bool,
}
/// Unvalued documents have neither cost nor journal effects.
pub enum Valuation<'a> {
    /// Persist natural quantities with PENDING_VALUATION.
    PendingValuation,
    /// Trusted cost and journal plan to seal together.
    Confirmed {
        /// Trusted valuation.
        cost: Money,
        /// Cost transfer postings.
        entries: Vec<Entry<'a>>,
    },
}
/// Finalized count over one period, with accountable person and item comparability group per side.
pub struct Inventory<'a> {
    /// Evidenced fair value.
    pub surplus: Money,
    /// Evidenced carrying value.
    pub shortage: Money,
    /// (Period, accountable person, comparability group).
    pub surplus_group: Option<(&'a str, &'a str, &'a str)>,
    /// Same dimensions for the missing stock.
    pub shortage_group: Option<(&'a str, &'a str, &'a str)>,
    /// Loss norm key and accounting basis to which it applies.
    pub norm: &'a str,
    /// Stock basis for a rate, or the evidenced limit itself for documented_allowance.
    pub norm_basis: Money,
    /// Confirmed employee liability for excess loss.
    pub employee_liable: bool,
}
/// Match electronic payment evidence in the owning bank scope. Each slip requires a fiscal ID.
pub fn reconcile(
    shift: &Shift,
    scope: &aifina_treasury::dedup::StatementScope,
    registry: &RegistryEvidence<'_>,
) -> Result<Vec<Option<ReceiptLink>>, ProblemDetails> {
    let mut facts = Vec::new();
    for (&date, rows) in &shift.parts {
        for row in rows {
            for slip in &row.slips {
                let mut references = MatchReferences::default();
                match &slip.reference {
                    Network::Card { terminal_id, rrn } => {
                        references.terminal = Some(terminal_id.clone());
                        references.rrn = Some(rrn.clone());
                    }
                    Network::Sbp { qrc_id } => references.network_id = Some(qrc_id.clone()),
                }
                references.shift = Some(shift.id.to_string());
                let id = slip
                    .receipt_ulid
                    .as_ref()
                    .or(row.id.as_ref())
                    .map(|id| id.as_prefixed())
                    .ok_or_else(|| bad_pack("missing fiscal slip identity"))?;
                facts.push(FiscalReceipt {
                    scope: scope.clone(),
                    id: id.clone(),
                    date,
                    references,
                    gross: Money::new(slip.gross_minor, shift.currency).map_err(bad_pack)?,
                });
            }
        }
    }
    AcquiringReconciliationEngine::match_receipts(registry, &facts).map_err(bad_pack)
}
