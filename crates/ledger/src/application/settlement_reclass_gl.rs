//! Retrospective 4-leg reclassification and advance VAT red-storno GL builders.

use aifina_core::{BusinessDate, Money, ProblemDetails, QtyMicro};

use crate::application::settlement_gl::{
    GlContext, hot_slots, make_line, make_pair, resolve_code, zero_money,
};
use crate::application::settlement_unalloc_gl::PerEntryLineReversals;
use crate::domain::coa::{BookScope, LegSide};
use crate::domain::journal::sealed::{LineReversalRef, SealedGroup};
use crate::domain::journal::storno::{Reversal, StornoMode, StornoScope, reverse_full_entry};
use crate::domain::journal::{JournalEntry, PostingGroup, ReconBridgeCode};
use crate::domain::settlement::{
    PinnedAdvanceVatCoordinator, SettlementAccountMap, SettlementSide, TelescopicVatAllocator,
    VatSheetKind, invalid_settlement, neg_money,
};
use crate::ports::settlement::SettlementRepository;

/// One positive advance source slice available under `fin_storno_ceiling` (`I3`).
pub(crate) struct ReclassSourceSlice<'a> {
    /// Original payment or unallocation restoration group.
    pub group: &'a SealedGroup,
    /// Transaction amount drawn from this source (`> 0`).
    pub amount: Money,
    /// Functional base amount drawn from this source (`>= 0`).
    pub base: Money,
}

fn find_positive_pair_indices(
    entry: &JournalEntry,
    ident: &crate::domain::journal::sealed::EntryIdentity,
    cash_side: LegSide,
    adv_side: LegSide,
) -> Result<(usize, usize), ProblemDetails> {
    let is_pos = |i: usize, side: LegSide| {
        entry.lines[i].leg.side == side
            && entry.lines[i].leg.amount.minor > 0
            && ident
                .line_reversals
                .get(i)
                .and_then(Option::as_ref)
                .is_none()
    };
    let cash_idx = (0..entry.lines.len())
        .rev()
        .find(|&i| is_pos(i, cash_side))
        .ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.reclass_source_invalid",
                "missing positive bank leg on payment entry",
            )
        })?;
    let adv_idx = (0..entry.lines.len())
        .rev()
        .find(|&i| is_pos(i, adv_side))
        .ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.reclass_source_invalid",
                "missing positive advance leg on payment entry",
            )
        })?;
    Ok((cash_idx, adv_idx))
}

/// Allocates `(reclass_amount, reclass_base)` across one or more positive advance source groups
/// respecting per-line `fin_storno_ceiling` (`I3`).
pub(crate) async fn plan_reclass_sources<'a, R: SettlementRepository>(
    repo: &mut R,
    sources: &'a [SealedGroup],
    side: SettlementSide,
    reclass_amount: Money,
    reclass_base: Money,
    rounding: aifina_core::RoundingMode,
) -> Result<Vec<ReclassSourceSlice<'a>>, ProblemDetails> {
    let (cash_side, adv_side) = match side {
        SettlementSide::Ar => (LegSide::Debit, LegSide::Credit),
        SettlementSide::Ap => (LegSide::Credit, LegSide::Debit),
    };
    let mut rem_amt = reclass_amount;
    let mut rem_base = reclass_base;
    let mut out = Vec::new();
    for group in sources {
        if rem_amt.minor == 0 {
            break;
        }
        let mut avail_amt = i64::MAX;
        let mut avail_base = i64::MAX;
        for (entry, ident) in group.posting.entries.iter().zip(&group.identities) {
            let (c_idx, a_idx) = find_positive_pair_indices(entry, ident, cash_side, adv_side)?;
            for idx in [c_idx, a_idx] {
                let (used_a, used_b) = repo.load_line_storno_used(&ident.line_ids[idx]).await?;
                let line = &entry.lines[idx];
                let rem_a = line.leg.amount.minor.checked_sub(used_a).ok_or_else(|| {
                    invalid_settlement(
                        "aifina.ledger.amount_overflow",
                        "storno amount subtraction overflow",
                    )
                })?;
                let rem_b = line
                    .leg
                    .base_amount
                    .minor
                    .checked_sub(used_b)
                    .ok_or_else(|| {
                        invalid_settlement(
                            "aifina.ledger.amount_overflow",
                            "storno base amount subtraction overflow",
                        )
                    })?;
                avail_amt = avail_amt.min(rem_a);
                avail_base = avail_base.min(rem_b);
            }
        }
        if avail_amt <= 0 {
            continue;
        }
        let take_a_minor = rem_amt.minor.min(avail_amt);
        let take_amt = Money::new(take_a_minor, reclass_amount.currency)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        let take_base = if take_a_minor == rem_amt.minor {
            rem_base
        } else {
            let prop = TelescopicVatAllocator::allocate_measure_slice(
                take_amt, rem_amt, rem_base, rounding,
            )?;
            Money::new(prop.minor.min(avail_base), reclass_base.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?
        };
        if take_base.minor > avail_base {
            continue;
        }
        out.push(ReclassSourceSlice {
            group,
            amount: take_amt,
            base: take_base,
        });
        rem_amt = rem_amt
            .checked_sub(take_amt)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        rem_base = rem_base
            .checked_sub(take_base)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
    }
    if rem_amt.minor != 0 {
        return Err(invalid_settlement(
            "aifina.ledger.storno_overflow",
            "insufficient un-stornoed payment capacity for retro_reclass",
        ));
    }
    Ok(out)
}

/// Builds an open-period `settlement_reclass` group preserving historical payment lines on red legs
/// and posting reclassified obligation settlement on positive legs.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_four_leg_reclass_group<R: SettlementRepository>(
    repo: &mut R,
    slices: &[ReclassSourceSlice<'_>],
    ctx: &GlContext<'_>,
    side: SettlementSide,
    accounts: &SettlementAccountMap,
    reclass_amount: Money,
    reclass_base: Money,
) -> Result<(PostingGroup, PerEntryLineReversals), ProblemDetails> {
    let first = slices.first().ok_or_else(|| {
        invalid_settlement(
            "aifina.ledger.reclass_source_invalid",
            "empty reclass source slice list",
        )
    })?;
    let zero = zero_money(ctx.functional_currency)?;
    let s_cash = resolve_code(
        repo,
        BookScope::Rsbu,
        &accounts.statutory_cash_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let m_cash = resolve_code(
        repo,
        BookScope::Mgmt,
        &accounts.mgmt_cash_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let (s_obl_code, m_obl_code) = match side {
        SettlementSide::Ar => (&accounts.statutory_ar_code, &accounts.mgmt_ar_code),
        SettlementSide::Ap => (&accounts.statutory_ap_code, &accounts.mgmt_ap_code),
    };
    let s_obl = resolve_code(
        repo,
        BookScope::Rsbu,
        s_obl_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let m_obl = resolve_code(
        repo,
        BookScope::Mgmt,
        m_obl_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;

    let (cash_side, adv_side) = match side {
        SettlementSide::Ar => (LegSide::Debit, LegSide::Credit),
        SettlementSide::Ap => (LegSide::Credit, LegSide::Debit),
    };
    let slots = hot_slots(ctx, None);
    let extra = ctx.extra_dims.clone();
    let dim_id = ctx.dimension_set_id.cloned();
    let mut entries = Vec::with_capacity(first.group.posting.entries.len());
    let mut line_reversals = Vec::with_capacity(first.group.posting.entries.len());

    for book_entry in &first.group.posting.entries {
        let book = book_entry.book_code;
        let (cash_av, obl_av) = match book {
            BookScope::Rsbu => (&s_cash, &s_obl),
            BookScope::Mgmt => (&m_cash, &m_obl),
            _ => {
                return Err(invalid_settlement(
                    "aifina.ledger.invalid_book_scope",
                    "unsupported book scope for settlement_reclass",
                ));
            }
        };
        let mut lines = Vec::with_capacity(slices.len() * 2 + 2);
        let mut pairs = Vec::with_capacity(slices.len() + 1);
        let mut refs = Vec::with_capacity(slices.len() * 2 + 2);

        for slice in slices {
            let (orig_entry, orig_ident) = slice
                .group
                .posting
                .entries
                .iter()
                .zip(&slice.group.identities)
                .find(|(e, _)| e.book_code == book)
                .ok_or_else(|| {
                    invalid_settlement(
                        "aifina.ledger.reclass_source_invalid",
                        "missing book emission on payment source",
                    )
                })?;
            let (c_idx, a_idx) =
                find_positive_pair_indices(orig_entry, orig_ident, cash_side, adv_side)?;
            let neg_amt = neg_money(slice.amount)?;
            let neg_base = neg_money(slice.base)?;

            let mut red_cash = orig_entry.lines[c_idx].clone();
            red_cash.leg.amount = neg_amt;
            red_cash.leg.base_amount = neg_base;
            red_cash.nu_amount = zero;
            red_cash.qty_micro = QtyMicro(0);

            let mut red_adv = orig_entry.lines[a_idx].clone();
            red_adv.leg.amount = neg_amt;
            red_adv.leg.base_amount = neg_base;
            red_adv.nu_amount = zero;
            red_adv.qty_micro = QtyMicro(0);

            let base_no = (lines.len() as u16) + 1;
            let c_ref = Some(LineReversalRef {
                original_line_id: orig_ident.line_ids[c_idx].clone(),
            });
            let a_ref = Some(LineReversalRef {
                original_line_id: orig_ident.line_ids[a_idx].clone(),
            });
            match side {
                SettlementSide::Ar => {
                    lines.push(red_cash);
                    lines.push(red_adv);
                    refs.push(c_ref);
                    refs.push(a_ref);
                }
                SettlementSide::Ap => {
                    lines.push(red_adv);
                    lines.push(red_cash);
                    refs.push(a_ref);
                    refs.push(c_ref);
                }
            }
            pairs.push(make_pair(base_no, base_no + 1, neg_base, zero));
        }

        let pos_cash = make_line(
            cash_av,
            cash_side,
            reclass_amount,
            reclass_base,
            zero,
            slots.clone(),
            extra.clone(),
            dim_id.clone(),
        );
        let pos_obl = make_line(
            obl_av,
            adv_side,
            reclass_amount,
            reclass_base,
            zero,
            slots.clone(),
            extra.clone(),
            dim_id.clone(),
        );
        let pos_no = (lines.len() as u16) + 1;
        match side {
            SettlementSide::Ar => {
                lines.push(pos_cash);
                lines.push(pos_obl);
            }
            SettlementSide::Ap => {
                lines.push(pos_obl);
                lines.push(pos_cash);
            }
        }
        refs.push(None);
        refs.push(None);
        pairs.push(make_pair(pos_no, pos_no + 1, reclass_base, zero));

        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines,
            pairs,
        });
        line_reversals.push(refs);
    }

    let group = PostingGroup {
        document_id: ctx.document_id.clone(),
        economic_date: ctx.economic_date,
        doc_signed_on: ctx.economic_date,
        edo_received_on: None,
        occurred_on: ctx.occurred_on,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: ctx.functional_currency,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries,
    };
    Ok((group, line_reversals))
}

/// Builds a partial or full red-storno group for an advance VAT entry during open-period `retro_reclass`.
pub(crate) fn build_vat_red_storno_group(
    orig_vat: &SealedGroup,
    reclass_vat: Money,
    reclass_base: Money,
    is_full: bool,
    occurred_on: BusinessDate,
) -> Result<(PostingGroup, Vec<Option<Reversal>>), ProblemDetails> {
    let zero = zero_money(orig_vat.posting.functional_currency)?;
    let neg_vat = neg_money(reclass_vat)?;
    let neg_base = neg_money(reclass_base)?;
    let mut entries = Vec::with_capacity(orig_vat.posting.entries.len());
    let mut reversals = Vec::with_capacity(orig_vat.posting.entries.len());

    for (orig_entry, orig_ident) in orig_vat.posting.entries.iter().zip(&orig_vat.identities) {
        let entry = if is_full {
            reverse_full_entry(orig_entry, StornoMode::RedNegative)?
        } else {
            let mut lines = orig_entry.lines.clone();
            for line in &mut lines {
                line.leg.amount = neg_vat;
                line.leg.base_amount = neg_base;
                line.nu_amount = zero;
                line.qty_micro = QtyMicro(0);
            }
            let pairs = orig_entry
                .pairs
                .iter()
                .map(|p| make_pair(p.debit_line_no, p.credit_line_no, neg_base, zero))
                .collect();
            JournalEntry {
                book_code: orig_entry.book_code,
                occurred_on: None,
                lines,
                pairs,
            }
        };
        let line_numbers: Vec<u16> = (1..=entry.lines.len() as u16).collect();
        reversals.push(Some(Reversal {
            entry_id: orig_ident.id.clone(),
            line_numbers,
            scope: if is_full {
                StornoScope::Full
            } else {
                StornoScope::Partial
            },
            mode: StornoMode::RedNegative,
        }));
        entries.push(entry);
    }

    let group = PostingGroup {
        document_id: orig_vat.posting.document_id.clone(),
        economic_date: occurred_on,
        doc_signed_on: occurred_on,
        edo_received_on: None,
        occurred_on,
        tax_period_nu: None,
        vat_period: Some(PinnedAdvanceVatCoordinator::vat_period_for_date(
            occurred_on,
        )),
        vat_sheet_kind: Some(VatSheetKind::Main.as_str().to_owned()),
        functional_currency: orig_vat.posting.functional_currency,
        recon_bridge_code: orig_vat.posting.recon_bridge_code,
        entries,
    };
    Ok((group, reversals))
}
