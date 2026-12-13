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

/// Sum signed operations exactly once before claiming any receipts.
pub(super) fn amounts(
    file: &ParsedAcquiringRegistry,
    a: &mut [i64; 7],
) -> Result<(i64, i64, i64), ProblemDetails> {
    let mut sales = 0_i64;
    let mut fees = 0_i64;
    let mut reversals = [0_i64; 3];
    for s in &file.registry.slips {
        if s.gross_amount.currency != CurrencyCode::RUB
            || s.fee_amount.currency != CurrencyCode::RUB
        {
            return Err(invalid("currency mismatch"));
        }
        let total = match file.evidence_v2.get(&s.slip_id).map(|e| e.operation) {
            None | Some(SlipOperation::Sale) => &mut sales,
            Some(SlipOperation::Refund) => &mut reversals[0],
            Some(SlipOperation::Chargeback) => &mut reversals[1],
            Some(SlipOperation::Representment) => &mut reversals[2],
        };
        *total = total
            .checked_add(s.gross_amount.minor)
            .ok_or_else(|| invalid("gross overflow"))?;
        fees = fees
            .checked_add(s.fee_amount.minor)
            .ok_or_else(|| invalid("fee overflow"))?;
    }
    for (field, sum) in a.iter_mut().zip(reversals) {
        if sum > 0 {
            if *field != 0 && *field != sum {
                return Err(invalid("conflicting reversal totals"));
            }
            *field = sum;
        }
    }
    let (net, carry) = payout(sales, fees, *a).map_err(invalid)?;
    a[6] = carry;
    Ok((sales, fees, net))
}

pub(super) struct Totals {
    pub channel: String,
    pub vat: i64,
    pub legs: Vec<Posting>,
}

/// Registry evidence, fees, balances and receipt reservations all share the caller's transaction.
pub(super) async fn slips(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    batch: &PaymentId,
    file: &ParsedAcquiringRegistry,
    links: &[ReceiptLink],
    docs: &BTreeMap<String, TaxContext>,
    now: i64,
) -> Result<Totals, ProblemDetails> {
    let mut totals = Totals {
        channel: String::new(),
        vat: 0,
        legs: Vec::new(),
    };
    let mut accruals = BTreeMap::new();
    let mut used = 0;
    let row = optional_row(
        db,
        "SELECT account_id FROM bnk_acquiring_batch WHERE org_id=$1 AND id=$2",
        vec![ctx.org_id.as_str().into(), batch.as_str().into()],
    )
    .await?
    .ok_or_else(|| invalid("missing batch"))?;
    let account: PaymentId = row["account_id"].parse().map_err(invalid)?;
    for (s, link) in file.registry.slips.iter().zip(links) {
        if !db.rows("SELECT s.id FROM bnk_acquiring_slip s JOIN bnk_acquiring_batch b ON b.org_id=s.org_id AND b.id=s.batch_id WHERE s.org_id=$1 AND b.account_id=$2 AND s.provider_slip_id=$3",
            vec![ctx.org_id.as_str().into(),account.as_str().into(),s.slip_id.as_str().into()]).await?.is_empty(){
            return Err(invalid("provider slip already claimed"));
        }
        let detail = file.evidence_v2.get(&s.slip_id);
        let date = detail.map_or(file.registry.settlement_date, |e| e.operation_date);
        let channel = detail.map_or(
            if s.is_sbp {
                Channel::SbpNspkExempt
            } else {
                Channel::Card
            },
            |e| e.channel,
        );
        let code = crate::engines::bank::storage::encode(&channel)?;
        let code = code.trim_matches('"');
        if totals.channel.is_empty() {
            totals.channel = code.into();
        } else if totals.channel != code {
            totals.channel = "MIXED".into();
        }
        let fee = s.fee_amount.minor;
        let doc = docs.get(&s.slip_id);
        let mut vat = 0;
        if fee > 0 {
            let (quote, credit) = if s.is_sbp {
                (None, false)
            } else {
                used += 1;
                let input = doc.ok_or_else(|| invalid("missing fee tax context"))?;
                let row=optional_row(db,"SELECT r.deduction_mode FROM doc_header d JOIN tax_filing_unit u ON u.org_id=d.org_id JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id WHERE d.org_id=$1 AND d.id=$2 AND u.id=$3 AND d.economic_date=$4 AND d.status='POSTED' AND d.party_id IS NOT NULL",vec![ctx.org_id.as_str().into(),input.source_doc_id.as_str().into(),input.filing_unit_id.as_str().into(),date.to_string().into()]).await?.ok_or_else(||invalid("missing dated fee basis"))?;
                let credit = match row["deduction_mode"].as_str() {
                    "FULL_CREDIT" | "PROPORTIONAL_CREDIT" => true,
                    "NO_CREDIT" | "NONE" => false,
                    _ => return Err(invalid("unsupported credit policy")),
                };
                (Some(quote_document(db, ctx, input, now).await?), credit)
            };
            let draft =
                crate::engines::bank::ru_acquiring_5703::settlement(date, s, quote.as_ref())?;
            if credit {
                let contra = if channel == Channel::SbpPsp {
                    "60.01"
                } else {
                    "76.09"
                };
                totals.legs.push(Posting {
                    debit: contra,
                    credit: "57.03",
                    amount: s.fee_amount,
                });
                for p in draft.entries.into_iter().filter(|p| p.debit != "51") {
                    if p.debit == "19.04" {
                        vat = p.amount.minor;
                    }
                    accruals.entry(date).or_insert_with(Vec::new).push(Posting {
                        credit: contra,
                        ..p
                    });
                }
            } else {
                totals.legs.push(Posting {
                    debit: "91.02",
                    credit: "57.03",
                    amount: s.fee_amount,
                });
            }
        }
        let gross = s.gross_amount.minor;
        totals.vat = totals
            .vat
            .checked_add(vat)
            .ok_or_else(|| invalid("tax overflow"))?;
        let text = |v: Option<&String>| Param::from(v.map(String::as_str).unwrap_or_default());
        db.execute("INSERT INTO bnk_acquiring_slip(org_id,id,batch_id,provider_slip_id,is_sbp,network_id,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor,evidence_jcs,rrn,authorization_code,terminal_id,fee_document_id,filing_unit_id,receipt_id)
        VALUES($1,$2,$3,$4,$5,NULLIF($6,''),$7,$8,$9,$10,$11,NULLIF($12,''),NULLIF($13,''),NULLIF($14,''),NULLIF($15,''),NULLIF($16,''),NULLIF($17,''),$18)",
        vec![ctx.org_id.as_str().into(),PaymentId::generate().as_str().into(),batch.as_str().into(),s.slip_id.as_str().into(),Param::Bool(s.is_sbp),text(file.network_ids.get(&s.slip_id)),gross.into(),(gross-fee).into(),fee.into(),(fee-vat).into(),vat.into(),
        detail.map(crate::engines::bank::storage::encode).transpose()?.unwrap_or_default().into(),
        text(detail.and_then(|e|e.rrn.as_ref())),text(detail.and_then(|e|e.authorization.as_ref())),text(detail.and_then(|e|e.terminal.as_ref())),
        doc.map(|d|d.source_doc_id.as_str()).unwrap_or_default().into(),doc.map(|d|d.filing_unit_id.as_str()).unwrap_or_default().into(),link.receipt_id.as_str().into()]).await?;
    }
    if used != docs.len() {
        return Err(invalid("unexpected fee documents"));
    }
    for (date, legs) in accruals {
        let mapping = JournalMapping::load(db, ctx, &account).await?;
        db.post(
            ctx,
            date,
            &mapping,
            &legs,
            &format!("{batch}/fee/{date}"),
            now,
        )
        .await?;
    }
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
