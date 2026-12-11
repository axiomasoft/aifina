//! Verify provider adjustments and translate matched slips to ledger correspondences.
use super::*;
use aifina_core::{CurrencyCode, WireMoney};
use aifina_ports::tabular::ParsedAcquiringRegistry;
use aifina_tax::{
    adapters::records::quote_document,
    ports::{Param, contracts::TaxContext},
};
use aifina_treasury::acquiring::posting_service::Posting;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Adjustments {
    refunds: Option<WireMoney>,
    chargebacks: Option<WireMoney>,
    representments: Option<WireMoney>,
    reserve_hold: Option<WireMoney>,
    reserve_release: Option<WireMoney>,
    carry_in: Option<WireMoney>,
    carry_out: Option<WireMoney>,
}
impl Adjustments {
    pub(super) fn amounts(&self, ccy: CurrencyCode) -> Result<[i64; 7], ProblemDetails> {
        let mut amounts = [0; 7];
        for (i, (a, field)) in amounts
            .iter_mut()
            .zip([
                self.refunds,
                self.chargebacks,
                self.representments,
                self.reserve_hold,
                self.reserve_release,
                self.carry_in,
                self.carry_out,
            ])
            .enumerate()
        {
            *a = field
                .unwrap_or_else(|| Money::zero(ccy).into())
                .minor_in(ccy)
                .map_err(invalid)?;
            if i < 5 && *a < 0 {
                return Err(invalid("negative adjustment"));
            }
        }
        Ok(amounts)
    }
}

/// Convert the signed payout back to the sales less fee basis required by the pure matcher.
pub(super) fn unadjust(net: Money, a: [i64; 7]) -> Result<Money, ProblemDetails> {
    let [
        refunds,
        chargebacks,
        representments,
        hold,
        release,
        carry_in,
        carry_out,
    ] = a.map(i128::from);
    let basis =
        i128::from(net.minor) + refunds + chargebacks - representments + hold - release - carry_in
            + carry_out;
    Money::new(i64::try_from(basis).map_err(invalid)?, net.currency).map_err(invalid)
}

pub(super) struct Totals {
    pub gross: i64,
    pub fee: i64,
    pub vat: i64,
    pub legs: Vec<Posting>,
}

/// Registry evidence, fees, balances and receipt reservations all share the caller's transaction.
pub(super) async fn slips(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    batch: &PaymentId,
    file: &ParsedAcquiringRegistry,
    docs: &BTreeMap<String, TaxContext>,
    now: i64,
) -> Result<Totals, ProblemDetails> {
    let mut totals = Totals {
        gross: 0,
        fee: 0,
        vat: 0,
        legs: Vec::new(),
    };
    let mut amounts = BTreeMap::<(&str, &str), Money>::new();
    for s in &file.registry.slips {
        let quote = if !s.is_sbp && s.fee_amount.minor > 0 {
            let input = docs
                .get(&s.slip_id)
                .ok_or_else(|| invalid("missing fee tax context"))?;
            Some(quote_document(db, ctx, input, now).await?)
        } else {
            None
        };
        let draft = crate::engines::bank::ru_acquiring_5703::settlement(
            file.registry.settlement_date,
            s,
            quote.as_ref(),
        )?;
        let mut vat = 0;
        for p in draft.entries.into_iter().filter(|p| p.debit != "51") {
            if p.debit == "19.04" {
                vat = p.amount.minor;
            }
            let amount = amounts
                .entry((p.debit, p.credit))
                .or_insert(Money::zero(p.amount.currency));
            *amount = amount.checked_add(p.amount).map_err(invalid)?;
        }
        let gross = s.gross_amount.minor;
        let fee = s.fee_amount.minor;
        let add = |a: i64, b: i64| a.checked_add(b).ok_or_else(|| invalid("batch overflow"));
        totals.gross = add(totals.gross, gross)?;
        totals.fee = add(totals.fee, fee)?;
        totals.vat = add(totals.vat, vat)?;
        db.execute("INSERT INTO bnk_acquiring_slip(org_id,id,batch_id,provider_slip_id,is_sbp,network_id,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",vec![ctx.org_id.as_str().into(),PaymentId::generate().as_str().into(),batch.as_str().into(),s.slip_id.as_str().into(),Param::Bool(s.is_sbp),file.network_ids.get(&s.slip_id).ok_or_else(||invalid("missing provider reference"))?.as_str().into(),gross.into(),(gross-fee).into(),fee.into(),(fee-vat).into(),vat.into()]).await?;
    }
    totals.legs = amounts
        .into_iter()
        .map(|((debit, credit), amount)| Posting {
            debit,
            credit,
            amount,
        })
        .collect();
    Ok(totals)
}

pub(super) fn adjustment_legs(
    legs: &mut Vec<Posting>,
    amounts: [i64; 7],
    currency: CurrencyCode,
) -> Result<(), ProblemDetails> {
    for ((debit, credit), n) in [
        // Fiscal refunds already credited clearing at the time of return.
        ("76.02", "57.03"),
        ("57.03", "76.02"),
        ("76.09", "57.03"),
        ("57.03", "76.09"),
        ("57.03", "76.09"),
        ("76.09", "57.03"),
    ]
    .into_iter()
    .zip(amounts.into_iter().skip(1))
    {
        if n != 0 {
            let (debit, credit) = if n > 0 {
                (debit, credit)
            } else {
                (credit, debit)
            };
            legs.push(Posting {
                debit,
                credit,
                amount: Money::new(
                    n.checked_abs()
                        .ok_or_else(|| invalid("adjustment overflow"))?,
                    currency,
                )
                .map_err(invalid)?,
            });
        }
    }
    Ok(())
}
