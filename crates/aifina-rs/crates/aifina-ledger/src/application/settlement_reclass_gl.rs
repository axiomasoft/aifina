//! Retrospective 4-leg reclassification and advance VAT red-storno GL builders.

use aifina_core::{BusinessDate, Money, ProblemDetails, QtyMicro};

use crate::application::settlement_gl::{
    GlContext, hot_slots, make_line, make_pair, resolve_code, zero_money,
};
use crate::domain::coa::{BookScope, LegSide};
use crate::domain::journal::sealed::{LineReversalRef, SealedGroup};
use crate::domain::journal::storno::{Reversal, StornoMode, StornoScope, reverse_full_entry};
use crate::domain::journal::{JournalEntry, PostingGroup, ReconBridgeCode};
use crate::domain::settlement::{
    PinnedAdvanceVatCoordinator, SettlementAccountMap, SettlementSide, VatSheetKind,
    invalid_settlement,
};
use crate::ports::settlement::SettlementRepository;

/// Builds a 4-leg open-period `settlement_reclass` group preserving historical payment lines on legs 1-2.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_four_leg_reclass_group<R: SettlementRepository>(
    repo: &mut R,
    orig_payment: &SealedGroup,
    ctx: &GlContext<'_>,
    side: SettlementSide,
    accounts: &SettlementAccountMap,
    reclass_amount: Money,
    reclass_base: Money,
) -> Result<(PostingGroup, Vec<Vec<Option<LineReversalRef>>>), ProblemDetails> {
    let zero = zero_money(ctx.functional_currency)?;
    let neg_amount = crate::domain::settlement::neg_money(reclass_amount)?;
    let neg_base = crate::domain::settlement::neg_money(reclass_base)?;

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

    let slots = hot_slots(ctx, None);
    let extra = ctx.extra_dims.clone();
    let dim_id = ctx.dimension_set_id.cloned();

    let mut entries = Vec::with_capacity(orig_payment.posting.entries.len());
    let mut line_reversals = Vec::with_capacity(orig_payment.posting.entries.len());

    for (orig_entry, orig_ident) in orig_payment
        .posting
        .entries
        .iter()
        .zip(&orig_payment.identities)
    {
        let (cash_side, adv_side) = match side {
            SettlementSide::Ar => (LegSide::Debit, LegSide::Credit),
            SettlementSide::Ap => (LegSide::Credit, LegSide::Debit),
        };
        let cash_idx = orig_entry
            .lines
            .iter()
            .rposition(|l| l.leg.side == cash_side)
            .ok_or_else(|| {
                invalid_settlement(
                    "aifina.ledger.reclass_source_invalid",
                    "missing bank leg on payment entry",
                )
            })?;
        let adv_idx = orig_entry
            .lines
            .iter()
            .rposition(|l| l.leg.side == adv_side)
            .ok_or_else(|| {
                invalid_settlement(
                    "aifina.ledger.reclass_source_invalid",
                    "missing advance leg on payment entry",
                )
            })?;

        let mut red_cash = orig_entry.lines[cash_idx].clone();
        red_cash.leg.amount = neg_amount;
        red_cash.leg.base_amount = neg_base;
        red_cash.nu_amount = zero;
        red_cash.qty_micro = QtyMicro(0);

        let mut red_adv = orig_entry.lines[adv_idx].clone();
        red_adv.leg.amount = neg_amount;
        red_adv.leg.base_amount = neg_base;
        red_adv.nu_amount = zero;
        red_adv.qty_micro = QtyMicro(0);

        let (cash_av, obl_av) = match orig_entry.book_code {
            BookScope::Rsbu => (&s_cash, &s_obl),
            BookScope::Mgmt => (&m_cash, &m_obl),
            _ => {
                return Err(invalid_settlement(
                    "aifina.ledger.invalid_book_scope",
                    "unsupported book scope for settlement_reclass",
                ));
            }
        };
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

        let (lines, pairs, refs) = match side {
            SettlementSide::Ar => (
                vec![red_cash, red_adv, pos_cash, pos_obl],
                vec![
                    make_pair(1, 2, neg_base, zero),
                    make_pair(3, 4, reclass_base, zero),
                ],
                vec![
                    Some(LineReversalRef {
                        original_line_id: orig_ident.line_ids[cash_idx].clone(),
                    }),
                    Some(LineReversalRef {
                        original_line_id: orig_ident.line_ids[adv_idx].clone(),
                    }),
                    None,
                    None,
                ],
            ),
            SettlementSide::Ap => (
                vec![red_adv, red_cash, pos_obl, pos_cash],
                vec![
                    make_pair(1, 2, neg_base, zero),
                    make_pair(3, 4, reclass_base, zero),
                ],
                vec![
                    Some(LineReversalRef {
                        original_line_id: orig_ident.line_ids[adv_idx].clone(),
                    }),
                    Some(LineReversalRef {
                        original_line_id: orig_ident.line_ids[cash_idx].clone(),
                    }),
                    None,
                    None,
                ],
            ),
        };
        entries.push(JournalEntry {
            book_code: orig_entry.book_code,
            lines,
            pairs,
        });
        line_reversals.push(refs);
    }

    let group = PostingGroup {
        document_id: ctx.document_id.clone(),
        economic_date: ctx.economic_date,
        doc_signed_on: ctx.economic_date,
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
    is_full: bool,
    occurred_on: BusinessDate,
) -> Result<(PostingGroup, Vec<Option<Reversal>>), ProblemDetails> {
    let zero = zero_money(orig_vat.posting.functional_currency)?;
    let neg_vat = crate::domain::settlement::neg_money(reclass_vat)?;
    let mut entries = Vec::with_capacity(orig_vat.posting.entries.len());
    let mut reversals = Vec::with_capacity(orig_vat.posting.entries.len());

    for (orig_entry, orig_ident) in orig_vat.posting.entries.iter().zip(&orig_vat.identities) {
        let entry = if is_full {
            reverse_full_entry(orig_entry, StornoMode::RedNegative)?
        } else {
            let mut lines = orig_entry.lines.clone();
            for line in &mut lines {
                line.leg.amount = neg_vat;
                line.leg.base_amount = neg_vat;
                line.nu_amount = zero;
                line.qty_micro = QtyMicro(0);
            }
            let pairs = orig_entry
                .pairs
                .iter()
                .map(|p| make_pair(p.debit_line_no, p.credit_line_no, neg_vat, zero))
                .collect();
            JournalEntry {
                book_code: orig_entry.book_code,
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
