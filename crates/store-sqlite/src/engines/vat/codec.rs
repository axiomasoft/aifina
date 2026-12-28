//! Shared pure Dual-DB codec, error-mapping, invariant validation, and GL posting helpers.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PartyId, PrefixedUlid, ProblemDetails, QtyMicro, TenantCtx,
    domain::temporal::TemporalSlice, jcs_sha256_hex,
};
use aifina_ledger::domain::coa::{AccountVersion, BookScope, LegInput, LegSide};
use aifina_ledger::domain::dimensions::HotDimensionSlots;
use aifina_ledger::domain::journal::{
    JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
};
use aifina_ledger::ports::coa::CoaRepository;

use crate::engines::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatInvoiceDirection,
    RuVatInvoiceKind, RuVatSheetKind,
};
use crate::engines::vat::dispatch_dto::VatGlPosting;

/// Builds a canonical RFC 9457 [`ProblemDetails`] with explicit HTTP status.
#[must_use]
pub fn err_pd(status: u16, code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(status)
}

/// Maps PostgreSQL and SQLite constraint / trigger errors into canonical RFC 9457 ProblemDetails.
#[must_use]
pub fn map_db_error(error: impl ToString) -> ProblemDetails {
    let d = error.to_string();
    let (code, status) = if d.contains("ERR_TAX_PERIOD_LOCKED") {
        ("aifina.tax.period_locked", 409)
    } else if d.contains("ERR_RU_VAT_FILING_UNIT_MISMATCH") {
        ("aifina.tax.filing_unit_mismatch", 422)
    } else if d.contains("ERR_RU_VAT_CAP_HEADER_IMMUTABLE")
        || d.contains("ERR_RU_VAT_ADVANCE_HEADER_IMMUTABLE")
        || d.contains("ERR_WORM_IMMUTABLE")
    {
        ("aifina.tax.immutable_record", 409)
    } else if d.contains("ru_vat_deduction_cap") && d.contains("no_partial_split") {
        ("aifina.tax.vat_os_partial_deduction_forbidden", 422)
    } else if d.contains("ru_vat_deduction_cap") && d.contains("cum_deducted_minor") {
        ("aifina.tax.vat_deduction_cap_exceeded", 422)
    } else if d.contains("ru_vat_advance_ledger") && d.contains("open_vat_minor") {
        ("aifina.tax.advance_vat_overdraft", 422)
    } else if d.contains("duplicate key")
        || d.contains("unique constraint")
        || d.contains("UNIQUE constraint failed")
    {
        ("aifina.tax.duplicate_record", 409)
    } else if d.contains("foreign key constraint") || d.contains("FOREIGN KEY constraint failed") {
        ("aifina.tax.invalid_reference", 422)
    } else {
        ("aifina.tax.storage_error", 500)
    };
    err_pd(status, code, d)
}

/// Validates OS/NMA no-partial-split and cumulative ceiling on a loaded [`RuVatDeductionCap`].
pub fn validate_cap_claim(cap: &RuVatDeductionCap, claim: i64) -> Result<i64, ProblemDetails> {
    if cap.no_partial_split && claim < cap.orig_vat.minor {
        return Err(err_pd(
            422,
            "aifina.tax.vat_os_partial_deduction_forbidden",
            "partial OS/NMA forbidden",
        ));
    }
    let next = cap
        .cum_deducted
        .minor
        .checked_add(claim)
        .ok_or_else(|| map_db_error("cap overflow"))?;
    if next > cap.orig_vat.minor {
        return Err(err_pd(
            422,
            "aifina.tax.vat_deduction_cap_exceeded",
            format!("cum {next} > orig {}", cap.orig_vat.minor),
        ));
    }
    Ok(next)
}

/// Validates party, currency, and remaining balance before decrementing a `76.AV`/`76.VA` row.
pub fn validate_advance_clear(
    row: &RuVatAdvanceLedgerRow,
    expected_party: &PartyId,
    clear_vat: Money,
) -> Result<i64, ProblemDetails> {
    if row.party_id != *expected_party {
        return Err(err_pd(
            422,
            "aifina.tax.counterparty_mismatch",
            "advance ledger party differs",
        ));
    }
    if row.open_vat.currency != clear_vat.currency {
        return Err(err_pd(
            422,
            "aifina.tax.currency_mismatch",
            "advance ledger currency differs",
        ));
    }
    if clear_vat.minor <= 0 || row.open_vat.minor < clear_vat.minor {
        return Err(err_pd(
            422,
            "aifina.tax.advance_vat_overdraft",
            format!("clear {} > open {}", clear_vat.minor, row.open_vat.minor),
        ));
    }
    Ok(row.open_vat.minor - clear_vat.minor)
}

macro_rules! sql_enum {
    ($to:ident, $from:ident, $ty:ty, $lbl:literal, $($var:ident => $lit:literal),+ $(,)?) => {
        /// Canonical SQL literal for this enum.
        #[must_use]
        pub const fn $to(v: $ty) -> &'static str {
            match v { $( <$ty>::$var => $lit, )+ }
        }
        /// Parses this enum from canonical SQL text.
        pub fn $from(s: &str) -> Result<$ty, ProblemDetails> {
            match s { $( $lit => Ok(<$ty>::$var), )+ o => Err(map_db_error(format!("invalid {} `{o}`", $lbl))) }
        }
    };
}

sql_enum!(dir_str, parse_dir, RuVatInvoiceDirection, "direction", Issued => "ISSUED", Received => "RECEIVED");
sql_enum!(
    kind_str, parse_kind, RuVatInvoiceKind, "invoice_kind",
    ShipmentUpd1 => "SHIPMENT_UPD1", AdvanceAschf => "ADVANCE_ASCHF", RateTopupKsf => "RATE_TOPUP_KSF",
    Ukd502 => "UKD_502", Ksf => "KSF", Isf => "ISF", TaxAgent161 => "TAX_AGENT_161"
);
sql_enum!(adv_kind_str, parse_adv_kind, RuVatAdvanceLedgerKind, "ledger_kind", Received76Av => "RECEIVED_76AV", Issued76Va => "ISSUED_76VA");

/// Canonical SQL text for [`RuVatSheetKind`].
#[must_use]
pub const fn sheet_str(s: RuVatSheetKind) -> &'static str {
    match s {
        RuVatSheetKind::Main => "main",
        RuVatSheetKind::AdditionalSheet => "additional_sheet",
    }
}

/// Constructs [`Money`] from SQL minor + currency columns.
pub fn mk_money(minor: i64, ccy: &str) -> Result<Money, ProblemDetails> {
    Money::new(minor, CurrencyCode::parse(ccy).map_err(map_db_error)?).map_err(map_db_error)
}

/// Parses an optional ISO date column.
pub fn opt_date(raw: Option<String>) -> Result<Option<BusinessDate>, ProblemDetails> {
    raw.map(|s| BusinessDate::parse(&s).map_err(map_db_error))
        .transpose()
}

/// Derives canonical VAT rate code from an optional committed `(rule_code, rate_num, rate_den)`.
pub fn rate_code_from_rule(rule: Option<(&str, i64, i64)>) -> Result<String, ProblemDetails> {
    let Some((rc, num, den)) = rule else {
        return Ok("WITHOUT_VAT".into());
    };
    if num == 0 {
        return Ok("0".into());
    }
    if num == 1 && den == 1 {
        let tag = rc
            .split('.')
            .nth(2)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        return tag.map(ToOwned::to_owned).ok_or_else(|| {
            err_pd(
                422,
                "aifina.tax.invalid_vat_rate_code",
                format!("bad topup `{rc}`"),
            )
        });
    }
    if den == 100 + num {
        Ok(format!("{num}/{den}"))
    } else if den == 100 {
        Ok(num.to_string())
    } else {
        Err(err_pd(
            422,
            "aifina.tax.invalid_vat_rate_code",
            format!("unsupported rate {num}/{den}"),
        ))
    }
}

/// Derives `(net, vat, gross, vat_rate_code)` algebraically from the committed `tax_rule` + ledger row.
pub fn derive_committed_amounts(
    rule: Option<(&str, i64, i64)>,
    base: Money,
    tax: Money,
) -> Result<(Money, Money, Money, String), ProblemDetails> {
    let code = rate_code_from_rule(rule)?;
    let Some((_, num, den)) = rule else {
        return Ok((base, Money::zero(base.currency), base, code));
    };
    if num == 0 {
        Ok((base, Money::zero(base.currency), base, code))
    } else if num == 1 && den == 1 {
        Ok((Money::zero(tax.currency), tax, tax, code))
    } else if den == 100 + num {
        Ok((
            base.checked_sub(tax).map_err(map_db_error)?,
            tax,
            base,
            code,
        ))
    } else {
        Ok((
            base,
            tax,
            base.checked_add(tax).map_err(map_db_error)?,
            code,
        ))
    }
}

/// Resolved RSBU GL leg inputs ready for [`build_vat_posting_group`].
pub struct ResolvedVatGlLeg {
    /// Resolved debit RSBU account version.
    pub debit_av: AccountVersion,
    /// Resolved credit RSBU account version.
    pub credit_av: AccountVersion,
    /// Transaction-currency amount.
    pub tx_amount: Money,
    /// Functional-currency base amount.
    pub base_amount: Money,
    /// Optional party dimension slot.
    pub party_id: Option<PartyId>,
    /// Optional contract dimension slot.
    pub contract_id: Option<PrefixedUlid>,
}

fn mk_line(
    av: &AccountVersion,
    side: LegSide,
    tx: Money,
    base: Money,
    zero: Money,
    party: Option<&PartyId>,
    contract: Option<&PrefixedUlid>,
) -> JournalLine {
    let has = |k: &str| {
        av.subkonto_schema
            .required_dims
            .iter()
            .any(|d| d.as_str() == k)
    };
    let hot_slots = HotDimensionSlots {
        party_id: has("PARTY").then(|| party.cloned()).flatten(),
        contract_id: has("CONTRACT").then(|| contract.cloned()).flatten(),
        direction_id: None,
        article_id: None,
        open_item_id: None,
    };
    JournalLine {
        leg: LegInput {
            account_version_id: av.id.clone(),
            side,
            amount: tx,
            base_amount: base,
            hot_slots,
            extra_dims: BTreeMap::new(),
        },
        nu_amount: zero,
        qty_micro: QtyMicro(0),
        dimension_set_id: None,
        pbu18_origin: None,
        tax_diff_code: None,
        tax_calculation_id: None,
    }
}

/// Resolves RSBU + MGMT accounts through [`CoaRepository`] and builds `(PostingGroup, jcs_hash)`.
pub async fn resolve_vat_posting_group<C: CoaRepository>(
    coa: &mut C,
    ctx: &TenantCtx,
    post: &VatGlPosting,
    func_ccy: CurrencyCode,
    now_ms: i64,
) -> Result<(PostingGroup, String), ProblemDetails> {
    let slice = TemporalSlice {
        valid_on: post.economic_date,
        known_at_ms: now_ms,
    };
    let mut resolved = Vec::with_capacity(post.legs.len());
    for leg in &post.legs {
        let dr = coa
            .resolve_account_by_code(ctx, BookScope::Rsbu, &leg.debit_account, slice)
            .await?
            .ok_or_else(|| map_db_error(format!("missing RSBU `{}`", leg.debit_account)))?;
        let cr = coa
            .resolve_account_by_code(ctx, BookScope::Rsbu, &leg.credit_account, slice)
            .await?
            .ok_or_else(|| map_db_error(format!("missing RSBU `{}`", leg.credit_account)))?;
        resolved.push(ResolvedVatGlLeg {
            debit_av: dr,
            credit_av: cr,
            tx_amount: leg.amount,
            base_amount: leg.base_amount,
            party_id: leg.party_id.clone(),
            contract_id: leg.contract_id.clone(),
        });
    }
    let mdr = coa
        .resolve_account_by_code(ctx, BookScope::Mgmt, "M.VAT_REC", slice)
        .await?
        .ok_or_else(|| map_db_error("missing M.VAT_REC"))?;
    let mcr = coa
        .resolve_account_by_code(ctx, BookScope::Mgmt, "M.VAT_PAY", slice)
        .await?
        .ok_or_else(|| map_db_error("missing M.VAT_PAY"))?;
    let group = build_vat_posting_group(post, func_ccy, &resolved, &mdr, &mcr)?;
    let hash = jcs_sha256_hex(&group).map_err(map_db_error)?;
    Ok((group, hash))
}

/// Builds a sealed multi-book (`RSBU` + `MGMT`) [`PostingGroup`] for an operational VAT event.
pub fn build_vat_posting_group(
    post: &VatGlPosting,
    func_ccy: CurrencyCode,
    legs: &[ResolvedVatGlLeg],
    mgmt_dr: &AccountVersion,
    mgmt_cr: &AccountVersion,
) -> Result<PostingGroup, ProblemDetails> {
    if legs.is_empty() {
        return Err(map_db_error("empty VAT GL posting"));
    }
    let zero = Money::zero(func_ccy);
    let (mut lines, mut pairs, mut total) = (Vec::new(), Vec::new(), 0_i64);
    for l in legs {
        let dr_no = u16::try_from(lines.len() + 1).map_err(map_db_error)?;
        let cr_no = u16::try_from(lines.len() + 2).map_err(map_db_error)?;
        lines.push(mk_line(
            &l.debit_av,
            LegSide::Debit,
            l.tx_amount,
            l.base_amount,
            zero,
            l.party_id.as_ref(),
            l.contract_id.as_ref(),
        ));
        lines.push(mk_line(
            &l.credit_av,
            LegSide::Credit,
            l.tx_amount,
            l.base_amount,
            zero,
            l.party_id.as_ref(),
            l.contract_id.as_ref(),
        ));
        pairs.push(JournalPair {
            debit_line_no: dr_no,
            credit_line_no: cr_no,
            base_amount: l.base_amount,
            nu_amount: zero,
        });
        total = total
            .checked_add(l.base_amount.minor)
            .ok_or_else(|| map_db_error("vat GL sum overflow"))?;
    }
    let m = Money::new(total, func_ccy).map_err(map_db_error)?;
    // A positive foreign deduction can have a zero functional remainder. Keep its transaction
    // amounts on the management mirror so its lines still carry a monetary measure.
    let (mgmt_lines, mgmt_pairs) = if m.minor == 0 {
        let mirror = lines
            .iter()
            .map(|line| {
                let account = if line.leg.side == LegSide::Debit {
                    mgmt_dr
                } else {
                    mgmt_cr
                };
                mk_line(
                    account,
                    line.leg.side,
                    line.leg.amount,
                    line.leg.base_amount,
                    zero,
                    None,
                    None,
                )
            })
            .collect();
        (mirror, pairs.clone())
    } else {
        (
            vec![
                mk_line(mgmt_dr, LegSide::Debit, m, m, zero, None, None),
                mk_line(mgmt_cr, LegSide::Credit, m, m, zero, None, None),
            ],
            vec![JournalPair {
                debit_line_no: 1,
                credit_line_no: 2,
                base_amount: m,
                nu_amount: zero,
            }],
        )
    };
    Ok(PostingGroup {
        document_id: Some(post.document_id.clone()),
        economic_date: post.economic_date,
        doc_signed_on: post.economic_date,
        edo_received_on: None,
        occurred_on: post.economic_date,
        tax_period_nu: None,
        vat_period: Some(post.vat_period.clone()),
        vat_sheet_kind: Some(sheet_str(post.vat_sheet_kind).to_owned()),
        functional_currency: func_ccy,
        recon_bridge_code: ReconBridgeCode::ValuationPolicyDiff,
        entries: vec![
            JournalEntry {
                book_code: BookScope::Rsbu,
                occurred_on: None,
                lines,
                pairs,
            },
            JournalEntry {
                book_code: BookScope::Mgmt,
                occurred_on: None,
                lines: mgmt_lines,
                pairs: mgmt_pairs,
            },
        ],
    })
}

/// Returns inclusive `(first_month, last_month)` `YYYY-MM` bounds for a quarter `YYYY-Q1..Q4`.
pub fn quarter_month_bounds(qtr: &str) -> Result<(String, String), ProblemDetails> {
    if qtr.len() != 7 || &qtr.as_bytes()[4..6] != b"-Q" {
        return Err(map_db_error(format!("invalid quarter `{qtr}`")));
    }
    let (s, e) = match &qtr[6..7] {
        "1" => ("01", "03"),
        "2" => ("04", "06"),
        "3" => ("07", "09"),
        "4" => ("10", "12"),
        _ => return Err(map_db_error(format!("invalid quarter `{qtr}`"))),
    };
    Ok((format!("{}-{s}", &qtr[0..4]), format!("{}-{e}", &qtr[0..4])))
}
