//! Fiscal shift closure in the registered currency and local calendar.
use super::{decode, envelope, invalid};
use aifina_core::{
    BusinessDate, CurrencyCode, OrgTimeZone, ProblemDetails, jcs_sha256_hex, money::decimal_i64,
};
use jiff::Timestamp;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub use crate::shift_close::{Network, Receipt, Refund, SaleKind, Shift, Slip, Tender};

impl Receipt {
    fn columns(&self) -> impl Iterator<Item = i64> {
        self.sales
            .into_iter()
            .chain(self.net)
            .chain(self.settlements)
    }
}
fn minor(v: &Value) -> Result<i64, ProblemDetails> {
    decimal_i64::deserialize(v).map_err(invalid)
}
fn receipt(v: &Value) -> Result<Receipt, ProblemDetails> {
    let t = &v["tenders"];
    let f = &v["ffd12Settlements"];
    let sales = [
        minor(&v["salesCateringOwnMinor"])?,
        minor(&v["salesRetailResaleMinor"])?,
        v.get("giftAdvancesMinor").map_or(Ok(0), minor)?,
    ];
    let [cash, card, sbp] = ["cashMinor", "cardAcquiringMinor", "sbpMinor"].map(|k| minor(&t[k]));
    let net = [cash?, card?, sbp?];
    let settlements = [
        minor(&f["prepaymentOffset1215Minor"])?,
        minor(&f["creditTransfer1216Minor"])?,
    ];
    let mut refunds = Vec::new();
    let mut by_tender = [0_i128; 3];
    for mut fields in decode::<Vec<serde_json::Map<String, Value>>>(&v["refunds"])? {
        if let Some(alias) = fields.remove("rrnOriginal") {
            let rrn = fields.entry("origRrn").or_insert_with(|| alias.clone());
            if rrn != &alias {
                return Err(invalid("conflicting original RRN"));
            }
        }
        let r: Refund = serde_json::from_value(Value::Object(fields)).map_err(invalid)?;
        if r.gross_minor <= 0
            || (r.tender == Tender::Card && r.orig_rrn.as_ref().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(invalid("invalid refund evidence"));
        }
        by_tender[r.tender as usize] += i128::from(r.gross_minor);
        refunds.push(r);
    }
    let sum = |ns: &[i64]| ns.iter().copied().map(i128::from).sum::<i128>();
    if sales.iter().chain(&settlements).any(|&n| n < 0)
        || net
            .iter()
            .zip(by_tender)
            .any(|(&n, r)| i128::from(n) + r < 0)
        || sum(&sales) - by_tender.iter().sum::<i128>() != sum(&net) + sum(&settlements)
    {
        return Err(invalid("unbalanced restaurant tenders"));
    }
    let slips: Vec<Slip> = decode(&v["slips"])?;
    let mut electronic = [0_i128; 2];
    for slip in &slips {
        let (i, valid) = match &slip.reference {
            Network::Card { terminal_id, rrn } => {
                (0, !terminal_id.trim().is_empty() && !rrn.trim().is_empty())
            }
            Network::Sbp { qrc_id } => (1, !qrc_id.trim().is_empty()),
        };
        if !valid || slip.gross_minor <= 0 {
            return Err(invalid("invalid electronic slip"));
        }
        electronic[i] += i128::from(slip.gross_minor);
    }
    if electronic[0] > i128::from(net[1]) + by_tender[1]
        || electronic[1] > i128::from(net[2]) + by_tender[2]
    {
        return Err(invalid("slips exceed tender"));
    }
    Ok(Receipt {
        id: decode(&v["receiptUlid"])?,
        sales,
        net,
        settlements,
        refunds,
        slips,
    })
}
/// Split on every local day, including month, quarter and dated regime transitions.
/// The opening instant and register currency come from the host's register context.
pub fn project(
    raw: &[u8],
    opened: Timestamp,
    zone: &OrgTimeZone,
    currency: CurrencyCode,
) -> Result<Shift, ProblemDetails> {
    let v = envelope(raw, crate::shift_close::SHIFT_SCHEMA)?;
    let closed: Timestamp = decode(&v["closedAt"])?;
    let tz = jiff::tz::TimeZone::get(zone.as_str()).map_err(invalid)?;
    let local = |ts: Timestamp| {
        let d = ts.to_zoned(tz.clone()).date();
        BusinessDate::new(d.year(), d.month(), d.day()).map_err(invalid)
    };
    let date = local(closed)?;
    if opened > closed
        || v["economicDate"] != date.to_string()
        || v.get("currency").is_some_and(|c| c != currency.as_str())
    {
        return Err(invalid("shift register context mismatch"));
    }
    let mut total = receipt(&v)?;
    // The aggregate must equal the complete multiset of dated receipts below.
    let mut networks = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for slip in &total.slips {
        if !networks.insert(&slip.reference) {
            return Err(invalid("duplicate electronic slip"));
        }
    }
    for refund in &total.refunds {
        if !targets.insert((&refund.original_shift_ulid, &refund.original_receipt_ulid)) {
            return Err(invalid("duplicate refund target"));
        }
    }
    let mut parts = BTreeMap::<_, Vec<_>>::new();
    if let Some(rows) = v.get("receipts") {
        let mut sums = [0_i128; 8];
        let (mut refunds, mut slips, mut ids) = (Vec::new(), Vec::new(), BTreeSet::new());
        for row in rows.as_array().ok_or_else(|| invalid("invalid receipts"))? {
            let at: Timestamp = decode(&row["timestamp"])?;
            let r = receipt(row)?;
            if r.slips
                .iter()
                .any(|s| s.receipt_ulid.is_some() && s.receipt_ulid != r.id)
            {
                return Err(invalid("slip references a different receipt"));
            }
            if at < opened
                || at > closed
                || !ids.insert(r.id.clone().ok_or_else(|| invalid("missing receipt ID"))?)
            {
                return Err(invalid("invalid receipt interval or duplicate ID"));
            }
            for (s, n) in sums.iter_mut().zip(r.columns()) {
                *s += i128::from(n);
            }
            refunds.extend_from_slice(&r.refunds);
            slips.extend_from_slice(&r.slips);
            parts.entry(local(at)?).or_default().push(r);
        }
        refunds.sort();
        total.refunds.sort();
        slips.sort();
        total.slips.sort();
        if parts.is_empty()
            || sums.into_iter().ne(total.columns().map(i128::from))
            || refunds != total.refunds
            || slips != total.slips
        {
            return Err(invalid("incomplete shift detail"));
        }
    } else if local(opened)? == date {
        parts.insert(date, vec![total]);
    } else {
        return Err(invalid("dated receipts required across midnight"));
    }
    Ok(Shift {
        id: decode(&v["shiftUlid"])?,
        register: (
            decode(&v["kktRegNumber"])?,
            decode(&v["fnNumber"])?,
            decode(&v["zReportNumber"])?,
        ),
        digest: jcs_sha256_hex(&v).map_err(invalid)?,
        currency,
        parts,
    })
}
