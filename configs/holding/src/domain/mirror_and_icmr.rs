//! Intercompany mirroring, `tax_filing_unit` tree resolution, and ICMR reconciliation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, OrgId, PrefixedUlid, ProblemDetails, TaxId,
    apply_rational_rate,
};
use aifina_sdk::aifina_sdk_accounting::domain::coa::{LegInput, LegSide, OffBalanceBridge};
use aifina_sdk::aifina_sdk_documents::model::{
    AdvanceInvoiceLink, Amounts, DocPrimaryLine, PrimaryDocument, PrimaryKind,
};
use serde::{Deserialize, Serialize};

use super::{ERR_UNRESOLVED_ICMR_DIFF, IcmrMatchStatus, TaxCreditMode, bad_input, holding_problem};

/// Crosswalk mapping a seller SKU to the buyer's local SKU.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkuCrosswalkEntry(pub OrgId, pub PrefixedUlid, pub OrgId, pub PrefixedUlid);

/// Lifecycle state of a mirrored buyer draft document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MirrorDraftStatus {
    /// Created by mirroring; awaits explicit buyer acceptance.
    MirrorPendingAccept,
    /// Accepted by buyer.
    Accepted,
    /// Rejected by buyer.
    Rejected,
}

/// Mirrored buyer draft produced by [`IntercompanyMirrorService`] (never auto-posted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorDraftEntry {
    /// Source document ID.
    pub source_doc_id: DocumentId,
    /// Normalized contract reference.
    pub normalized_contract_ref: String,
    /// Strictly [`MirrorDraftStatus::MirrorPendingAccept`] on creation.
    pub status: MirrorDraftStatus,
    /// Buyer SKUs parallel to `lines`.
    pub buyer_sku_ids: Vec<PrefixedUlid>,
    /// Preserved primary lines (qty, price, rational tax rate, rounding, totals).
    pub lines: Vec<DocPrimaryLine>,
    /// Preserved line 5b advance invoice references.
    pub advance_invoices: Vec<AdvanceInvoiceLink>,
    /// Document header totals.
    pub totals: Amounts,
}

/// Pure intercompany primary-document mirror generator.
pub struct IntercompanyMirrorService;

impl IntercompanyMirrorService {
    /// Builds a buyer `MIRROR_PENDING_ACCEPT` draft from a posted seller [`PrimaryDocument`].
    pub fn build_mirror_draft(
        seller_org: &OrgId,
        buyer_org: &OrgId,
        contract_ref: &str,
        source: &PrimaryDocument,
        seller_skus: &BTreeMap<PrefixedUlid, PrefixedUlid>,
        crosswalk: &[SkuCrosswalkEntry],
    ) -> Result<MirrorDraftEntry, ProblemDetails> {
        let ok_kind = matches!(
            source.header.kind,
            PrimaryKind::Transfer | PrimaryKind::Adjustment
        );
        let contract = contract_ref.trim().to_ascii_uppercase();
        if seller_org == buyer_org || !ok_kind || contract.is_empty() {
            return Err(bad_input("invalid mirror request"));
        }
        let mut buyer_sku_ids = Vec::with_capacity(source.lines.len());
        for l in &source.lines {
            let sku = seller_skus
                .get(&l.id)
                .ok_or_else(|| bad_input("missing seller SKU"))?;
            let hit = crosswalk
                .iter()
                .find(|e| &e.0 == seller_org && &e.2 == buyer_org && &e.1 == sku);
            buyer_sku_ids.push(hit.ok_or_else(|| bad_input("missing crosswalk"))?.3.clone());
        }
        Ok(MirrorDraftEntry {
            source_doc_id: source.header.id.clone(),
            normalized_contract_ref: contract,
            status: MirrorDraftStatus::MirrorPendingAccept,
            buyer_sku_ids,
            lines: source.lines.clone(),
            advance_invoices: source.advance_invoices.clone(),
            totals: source.header.totals,
        })
    }
}

/// Multi-jurisdiction `tax_filing_unit` tree node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxFilingUnitNode {
    /// Filing unit ID.
    pub id: TaxId,
    /// Member org ID.
    pub org_id: OrgId,
    /// Parent filing unit ID.
    pub parent_filing_unit_id: Option<TaxId>,
    /// Jurisdiction code.
    pub jurisdiction_code: String,
    /// Reporting currency and minor-unit exponent.
    pub reporting_currency: CurrencyCode,
    /// Minor-unit exponent.
    pub reporting_exponent: u8,
}

/// Resolves a multi-level `tax_filing_unit` tree via `parent_filing_unit_id` into `(node, depth)` order.
pub fn resolve_filing_unit_tree(
    units: &[TaxFilingUnitNode],
    root_id: &TaxId,
) -> Result<Vec<(TaxFilingUnitNode, usize)>, ProblemDetails> {
    let mut by_id = BTreeMap::new();
    let mut kids: BTreeMap<TaxId, Vec<TaxId>> = BTreeMap::new();
    for u in units {
        if by_id.insert(u.id.clone(), u).is_some() {
            return Err(bad_input("duplicate tax_filing_unit"));
        }
    }
    let root = by_id
        .get(root_id)
        .ok_or_else(|| bad_input("missing root"))?;
    if root.parent_filing_unit_id.is_some() {
        return Err(bad_input("root cannot have parent"));
    }
    for u in units {
        if let Some(p) = &u.parent_filing_unit_id {
            if !by_id.contains_key(p) {
                return Err(bad_input("unknown parent_filing_unit_id"));
            }
            kids.entry(p.clone()).or_default().push(u.id.clone());
        }
    }
    for v in kids.values_mut() {
        v.sort();
    }
    let (mut q, mut seen, mut out) = (
        VecDeque::from([(root_id.clone(), 0_usize)]),
        BTreeSet::new(),
        Vec::new(),
    );
    while let Some((cur, depth)) = q.pop_front() {
        if !seen.insert(cur.clone()) {
            return Err(bad_input("cycle in tax_filing_unit tree"));
        }
        if let Some(node) = by_id.get(&cur) {
            out.push(((*node).clone(), depth));
        }
        if let Some(cs) = kids.get(&cur) {
            for k in cs {
                q.push_back((k.clone(), depth + 1));
            }
        }
    }
    if seen.len() != units.len() {
        return Err(bad_input("disconnected tax_filing_unit nodes"));
    }
    Ok(out)
}

/// Optional cutoff timing transit evidence attached to an ICMR pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IcmrTransit {
    /// Cash payment left payer before cutoff (`T_close + 1` auto-reverse).
    Cash(Money),
    /// Physical goods in transit `(ext_cost, off_balance_account, bridge_account)` via [`OffBalanceBridge`].
    Goods(Money, PrefixedUlid, PrefixedUlid),
}

/// Input facts for reconciling one intercompany pair in the ICMR matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcmrPairInput {
    /// Selling and buying org IDs.
    pub seller_org_id: OrgId,
    /// Buying org ID.
    pub buyer_org_id: OrgId,
    /// Closing date (`T_close`).
    pub closing_date: BusinessDate,
    /// Seller amounts (`net + vat == gross`).
    pub seller: Amounts,
    /// Buyer booked `(net, deducted_tax, capitalized_tax)`.
    pub buyer: (Money, Money, Money),
    /// Buyer indirect tax credit regime.
    pub buyer_tax_mode: TaxCreditMode,
    /// Optional timing transit evidence.
    pub transit: Option<IcmrTransit>,
    /// Optional FX cutoff difference separated from physical variance.
    pub fx_cutoff_diff: Option<Money>,
}

/// Reconciliation outcome for one ICMR pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcmrMatchOutcome {
    /// Classified ICMR status.
    pub status: IcmrMatchStatus,
    /// Non-recoverable indirect tax amount to reclassify in `MGMT_ELIM`.
    pub non_recoverable_tax: Money,
    /// Deducted input tax amount.
    pub deducted_tax: Money,
    /// Auto-reversal date (`T_close + 1`) for timing transits.
    pub auto_reverse_on: Option<BusinessDate>,
    /// Off-balance legs via [`OffBalanceBridge`] for physical goods in transit.
    pub off_balance_transit_legs: Option<[LegInput; 2]>,
    /// Isolated FX cutoff revaluation difference.
    pub fx_cutoff_diff: Money,
    /// Unexplained discrepancy in minor units.
    pub unresolved_diff_minor: i64,
}

/// Deterministic intercompany reconciliation matcher.
pub struct IcmrReconciliationMatcher;

impl IcmrReconciliationMatcher {
    /// Classifies an intercompany pair across exact, asymmetric/partial tax, transits, and diffs.
    pub fn match_pair(i: &IcmrPairInput) -> Result<IcmrMatchOutcome, ProblemDetails> {
        if i.seller_org_id == i.buyer_org_id {
            return Err(bad_input("distinct orgs required"));
        }
        let (cur, (b_net, b_ded, b_cap)) = (i.seller.gross.currency, i.buyer);
        let (zero, fx) = (
            Money::zero(cur),
            i.fx_cutoff_diff.unwrap_or(Money::zero(cur)),
        );
        if [i.seller.net, i.seller.vat, b_net, b_ded, b_cap, fx]
            .iter()
            .any(|a| a.currency != cur)
        {
            return Err(bad_input("currency mismatch"));
        }
        let next = i
            .closing_date
            .checked_add_days(1)
            .map_err(|e| bad_input(e.to_string()))?;
        let mut out = IcmrMatchOutcome {
            status: IcmrMatchStatus::UnresolvedDiff,
            non_recoverable_tax: zero,
            deducted_tax: zero,
            auto_reverse_on: None,
            off_balance_transit_legs: None,
            fx_cutoff_diff: fx,
            unresolved_diff_minor: 0,
        };
        let b_tot = b_net.minor + b_ded.minor + b_cap.minor;
        match &i.transit {
            Some(IcmrTransit::Cash(cit)) if cit.minor > 0 && cit.currency == cur => {
                if i.seller.gross.minor - b_net.minor == cit.minor {
                    out.status = IcmrMatchStatus::TimingCashTransit;
                    out.auto_reverse_on = Some(next);
                    return Ok(out);
                }
            }
            Some(IcmrTransit::Goods(ext, ob, br)) if ext.minor > 0 => {
                let legs = OffBalanceBridge::build_single_off_balance_legs(
                    ob.clone(),
                    br.clone(),
                    LegSide::Debit,
                    *ext,
                )?;
                if b_tot == 0 && i.seller.gross.minor - fx.minor > 0 {
                    out.status = IcmrMatchStatus::TimingGoodsTransit;
                    out.auto_reverse_on = Some(next);
                    out.off_balance_transit_legs = Some(legs);
                    return Ok(out);
                }
            }
            _ => {}
        }
        let eq = i.seller.net.minor + i.seller.vat.minor == i.seller.gross.minor
            && i.seller.net == b_net
            && i.seller.gross.minor == b_tot;
        if eq {
            match i.buyer_tax_mode {
                TaxCreditMode::FullCredit if b_cap.minor == 0 && b_ded == i.seller.vat => {
                    out.status = IcmrMatchStatus::MatchedExact;
                    out.deducted_tax = b_ded;
                    return Ok(out);
                }
                TaxCreditMode::NonRecoverableCapitalized
                    if b_ded.minor == 0 && b_cap == i.seller.vat =>
                {
                    out.status = IcmrMatchStatus::MatchedAsymmetricNonRecoverableTax;
                    out.non_recoverable_tax = b_cap;
                    return Ok(out);
                }
                TaxCreditMode::PartialProportional(rate, rounding) => {
                    let d = apply_rational_rate(i.seller.vat.minor, rate, rounding)
                        .map_err(|e| bad_input(e.to_string()))?;
                    if b_ded.minor == d && b_cap.minor == i.seller.vat.minor - d {
                        out.status = IcmrMatchStatus::MatchedPartialTaxCredit;
                        out.deducted_tax = b_ded;
                        out.non_recoverable_tax = b_cap;
                        return Ok(out);
                    }
                }
                _ => {}
            }
        }
        out.unresolved_diff_minor = i.seller.gross.minor - b_tot - fx.minor;
        Ok(out)
    }

    /// Blocks `CONSOLIDATED_HARD_CLOSE` with RFC 9457 `409 aifina.holding.unresolved_icmr_diff`.
    pub fn enforce_hard_close(outcomes: &[IcmrMatchOutcome]) -> Result<(), ProblemDetails> {
        let n = outcomes
            .iter()
            .filter(|o| o.status == IcmrMatchStatus::UnresolvedDiff)
            .count();
        if n > 0 {
            return Err(holding_problem(
                409,
                ERR_UNRESOLVED_ICMR_DIFF,
                format!("CONSOLIDATED_HARD_CLOSE blocked: {n} unresolved pair(s)"),
                "Resolve every UNRESOLVED_DIFF pair before hard close.",
            ));
        }
        Ok(())
    }
}
