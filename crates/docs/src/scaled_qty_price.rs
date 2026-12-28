//! Exact line calculation and reconciliation of the invoiced document.
use crate::model::{Amounts, DocPrimaryLine, PrimaryDocument};
use aifina_core::{
    CurrencyCode, Money, MoneyError, ProblemDetails, QtyScaled11, RoundingMode,
    apply_rational_rate, div_rounded,
};
use std::collections::BTreeSet;

const DECIMAL_LIMIT: u128 = 10_u128.pow(28);

/// Convert quantity times a two-decimal currency's unit price to minor units.
/// Both operands are signed integers scaled by 10^11. Round once after multiplying.
pub fn calc_net_minor(
    qty: QtyScaled11,
    price: QtyScaled11,
    rounding: RoundingMode,
) -> Result<i64, MoneyError> {
    net_at_exponent(qty, price, 2, rounding)
}

fn net_at_exponent(
    qty: QtyScaled11,
    price: QtyScaled11,
    exponent: u8,
    rounding: RoundingMode,
) -> Result<i64, MoneyError> {
    if exponent > 4
        || [qty, price]
            .iter()
            .any(|v| v.raw().unsigned_abs() >= DECIMAL_LIMIT)
    {
        return Err(MoneyError::Overflow);
    }
    let product = qty
        .raw()
        .checked_mul(price.raw())
        .ok_or(MoneyError::Overflow)?;
    let scale = 10_i128.pow(u32::from(exponent));
    minor_rounded(
        product,
        QtyScaled11::SCALE * QtyScaled11::SCALE / scale,
        scale,
        rounding,
    )
}

// Whole-unit rounding uses the document currency's exponent (0..=4).
fn minor_rounded(num: i128, den: i128, scale: i128, mode: RoundingMode) -> Result<i64, MoneyError> {
    let value = if mode == RoundingMode::WholeUnitHalfUp {
        div_rounded(
            num,
            den.checked_mul(scale).ok_or(MoneyError::Overflow)?,
            RoundingMode::HalfUp,
        )?
        .checked_mul(scale)
        .ok_or(MoneyError::Overflow)?
    } else {
        div_rounded(num, den, mode)?
    };
    i64::try_from(value).map_err(|_| MoneyError::Overflow)
}

impl DocPrimaryLine {
    /// Calculate the signed totals for a supplied invoiced or accepted quantity.
    pub fn amounts_for(
        &self,
        qty: QtyScaled11,
        currency: CurrencyCode,
        minor_exponent: u8,
    ) -> Result<Amounts, MoneyError> {
        let net = Money::new(
            net_at_exponent(qty, self.price_scaled_11, minor_exponent, self.rounding)?,
            currency,
        )?;
        let tax = if self.rounding == RoundingMode::WholeUnitHalfUp && minor_exponent != 2 {
            minor_rounded(
                i128::from(net.minor) * i128::from(self.vat_rate.num()),
                i128::from(self.vat_rate.den()),
                10_i128.pow(u32::from(minor_exponent)),
                self.rounding,
            )?
        } else {
            apply_rational_rate(net.minor, self.vat_rate, self.rounding)?
        };
        let vat = Money::new(tax, currency)?;
        Ok(Amounts {
            net,
            vat,
            gross: net.checked_add(vat)?,
        })
    }
}

/// INV-DOC-01. Recompute each line and compare all three totals in a single currency.
pub fn validate_document(doc: &PrimaryDocument) -> Result<(), ProblemDetails> {
    let bad_amount = |e: MoneyError| {
        ProblemDetails::from_code("aifina.validation.money_scale_invalid", e.to_string())
    };
    let header = &doc.header;
    if header
        .edo_received_on
        .is_some_and(|date| date < header.doc_signed_on)
        || header
            .accepted_on
            .is_some_and(|date| date < header.economic_date)
        || (header.buyer_accept_code.is_some() && header.accepted_on.is_none())
    {
        return Err(crate::invalid("INV-DOC-02: inconsistent document dates"));
    }
    let currency = header.totals.net.currency;
    let mut ids = BTreeSet::new();
    let mut trace_ids = BTreeSet::new();
    let mut advances = BTreeSet::new();
    let mut link_ids = BTreeSet::new();
    for link in &doc.advance_invoices {
        if link.invoice_number.trim().is_empty()
            || link.advance_invoice_id == doc.header.id
            || !advances.insert(&link.advance_invoice_id)
            || !link_ids.insert(&link.id)
        {
            return Err(crate::invalid(
                "invalid or duplicate advance invoice reference",
            ));
        }
    }
    let mut sums = [0_i128; 3];
    let mut partial = false;
    for line in &doc.lines {
        if !ids.insert(&line.id) || line.price_scaled_11.raw() < 0 || line.vat_rate.num() < 0 {
            return Err(crate::invalid("invalid line identity, price or rate"));
        }
        for trace in &line.traces {
            if trace.code.trim().is_empty() || !trace_ids.insert(&trace.id) {
                return Err(crate::invalid("invalid or duplicate marking evidence"));
            }
        }
        if let Some(qty) = line.accepted_qty_scaled_11 {
            let ordered = line.qty_scaled_11.raw();
            if header.buyer_accept_code.is_none()
                || !(ordered.min(0)..=ordered.max(0)).contains(&qty.raw())
            {
                return Err(crate::invalid("accepted quantity outside invoiced range"));
            }
            partial |= qty != line.qty_scaled_11;
        } else if doc.header.buyer_accept_code.is_some() {
            return Err(crate::invalid("buyer title requires accepted quantities"));
        }
        let amounts = line
            .amounts_for(line.qty_scaled_11, currency, doc.header.minor_exponent)
            .map_err(bad_amount)?;
        if amounts != line.totals {
            return Err(crate::invalid(
                "INV-DOC-01: declared line totals disagree with quantity, price or VAT",
            ));
        }
        for (sum, amount) in sums
            .iter_mut()
            .zip([amounts.net, amounts.vat, amounts.gross])
        {
            *sum = sum
                .checked_add(i128::from(amount.minor))
                .ok_or_else(|| bad_amount(MoneyError::Overflow))?;
        }
    }
    if partial != (doc.header.buyer_accept_code == Some(crate::model::BuyerAcceptCode::Partial)) {
        return Err(crate::invalid(
            "quantity discrepancy requires buyer acceptance code 2",
        ));
    }
    let header = doc.header.totals;
    if doc.lines.is_empty()
        || [header.net, header.vat, header.gross]
            .iter()
            .zip(sums)
            .any(|(m, sum)| {
                m.currency != currency
                    || i128::from(m.minor) != sum
                    || Money::new(m.minor, currency).is_err()
            })
    {
        return Err(crate::invalid(
            "INV-DOC-01: header must equal the sum of its lines",
        ));
    }
    Ok(())
}
