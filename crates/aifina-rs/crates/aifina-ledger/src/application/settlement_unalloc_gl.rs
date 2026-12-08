//! Inverse GL builders for unallocating `retro_reclass` batches and multi-source VAT storno.

use aifina_core::{BusinessDate, Money, ProblemDetails, QtyMicro, domain::temporal::TemporalSlice};

use crate::application::settlement_gl::{make_pair, resolve_code, zero_money};
use crate::domain::journal::sealed::{LineReversalRef, SealedGroup};
use crate::domain::journal::{JournalEntry, JournalLine, PostingGroup, ReconBridgeCode};
use crate::domain::settlement::{
    PinnedAdvanceVatCoordinator, VatSheetKind, invalid_settlement, neg_money,
};
use crate::ports::settlement::SettlementRepository;

pub(crate) type PerEntryLineReversals = Vec<Vec<Option<LineReversalRef>>>;

async fn ensure_active_account_version<R: SettlementRepository>(
    repo: &mut R,
    version_id: &aifina_core::PrefixedUlid,
    occurred_on: BusinessDate,
    now_ms: i64,
) -> Result<aifina_core::PrefixedUlid, ProblemDetails> {
    let av = repo.account_version(version_id).await?;
    let slice = TemporalSlice {
        valid_on: occurred_on,
        known_at_ms: now_ms,
    };
    if av
        .valid
        .visible(slice, av.recorded_at_ms, av.superseded_at_ms)
    {
        return Ok(av.id);
    }
    let current = resolve_code(repo, av.book_scope, &av.code, occurred_on, now_ms).await?;
    Ok(current.id)
}

fn add_money(a: Money, b: Money) -> Result<Money, ProblemDetails> {
    a.checked_add(b)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))
}

fn accumulate_restored(
    slot: &mut Option<(JournalLine, JournalLine, Money, Money)>,
    dr: JournalLine,
    cr: JournalLine,
    pair_base: Money,
    pair_nu: Money,
) -> Result<(), ProblemDetails> {
    if let Some((acc_dr, acc_cr, acc_base, acc_nu)) = slot {
        acc_dr.leg.amount = add_money(acc_dr.leg.amount, dr.leg.amount)?;
        acc_dr.leg.base_amount = add_money(acc_dr.leg.base_amount, dr.leg.base_amount)?;
        acc_dr.nu_amount = add_money(acc_dr.nu_amount, dr.nu_amount)?;
        acc_cr.leg.amount = add_money(acc_cr.leg.amount, cr.leg.amount)?;
        acc_cr.leg.base_amount = add_money(acc_cr.leg.base_amount, cr.leg.base_amount)?;
        acc_cr.nu_amount = add_money(acc_cr.nu_amount, cr.nu_amount)?;
        *acc_base = add_money(*acc_base, pair_base)?;
        *acc_nu = add_money(*acc_nu, pair_nu)?;
    } else {
        *slot = Some((dr, cr, pair_base, pair_nu));
    }
    Ok(())
}

/// Builds an inverse 4-leg `settlement_reclass` group reversing a committed `retro_reclass`:
/// - Positive legs of `orig_reclass` become red storno legs (`storno_of_line_id` -> original positive lines).
/// - Red legs of `orig_reclass` consolidate into one positive restoration pair (0 bank inflation).
pub(crate) async fn build_retro_reclass_unalloc_group<R: SettlementRepository>(
    repo: &mut R,
    orig_reclass: &SealedGroup,
    occurred_on: BusinessDate,
    now_ms: i64,
) -> Result<(PostingGroup, PerEntryLineReversals), ProblemDetails> {
    let mut entries = Vec::with_capacity(orig_reclass.posting.entries.len());
    let mut line_reversals = Vec::with_capacity(orig_reclass.posting.entries.len());

    for (orig_entry, orig_ident) in orig_reclass
        .posting
        .entries
        .iter()
        .zip(&orig_reclass.identities)
    {
        let mut lines = Vec::new();
        let mut pairs = Vec::new();
        let mut refs = Vec::new();
        let mut restored: Option<(JournalLine, JournalLine, Money, Money)> = None;

        for pair in &orig_entry.pairs {
            let d = usize::from(pair.debit_line_no)
                .checked_sub(1)
                .ok_or_else(|| {
                    invalid_settlement("aifina.ledger.reclass_source_invalid", "line 0")
                })?;
            let c = usize::from(pair.credit_line_no)
                .checked_sub(1)
                .ok_or_else(|| {
                    invalid_settlement("aifina.ledger.reclass_source_invalid", "line 0")
                })?;
            let mut dr_line = orig_entry.lines[d].clone();
            let mut cr_line = orig_entry.lines[c].clone();

            dr_line.leg.amount = neg_money(dr_line.leg.amount)?;
            dr_line.leg.base_amount = neg_money(dr_line.leg.base_amount)?;
            dr_line.nu_amount = neg_money(dr_line.nu_amount)?;
            dr_line.qty_micro = QtyMicro(-dr_line.qty_micro.raw());

            cr_line.leg.amount = neg_money(cr_line.leg.amount)?;
            cr_line.leg.base_amount = neg_money(cr_line.leg.base_amount)?;
            cr_line.nu_amount = neg_money(cr_line.nu_amount)?;
            cr_line.qty_micro = QtyMicro(-cr_line.qty_micro.raw());

            let neg_pair_base = neg_money(pair.base_amount)?;
            let neg_pair_nu = neg_money(pair.nu_amount)?;

            if pair.base_amount.minor > 0 {
                let dr_no = (lines.len() as u16) + 1;
                lines.push(dr_line);
                lines.push(cr_line);
                refs.push(Some(LineReversalRef {
                    original_line_id: orig_ident.line_ids[d].clone(),
                }));
                refs.push(Some(LineReversalRef {
                    original_line_id: orig_ident.line_ids[c].clone(),
                }));
                pairs.push(make_pair(dr_no, dr_no + 1, neg_pair_base, neg_pair_nu));
            } else {
                accumulate_restored(&mut restored, dr_line, cr_line, neg_pair_base, neg_pair_nu)?;
            }
        }

        if let Some((mut dr_line, mut cr_line, base, nu)) = restored {
            dr_line.leg.account_version_id = ensure_active_account_version(
                repo,
                &dr_line.leg.account_version_id,
                occurred_on,
                now_ms,
            )
            .await?;
            cr_line.leg.account_version_id = ensure_active_account_version(
                repo,
                &cr_line.leg.account_version_id,
                occurred_on,
                now_ms,
            )
            .await?;
            let dr_no = (lines.len() as u16) + 1;
            lines.push(dr_line);
            lines.push(cr_line);
            refs.push(None);
            refs.push(None);
            pairs.push(make_pair(dr_no, dr_no + 1, base, nu));
        }

        entries.push(JournalEntry {
            book_code: orig_entry.book_code,
            occurred_on: None,
            lines,
            pairs,
        });
        line_reversals.push(refs);
    }

    let group = PostingGroup {
        document_id: orig_reclass.posting.document_id.clone(),
        economic_date: orig_reclass.posting.economic_date,
        doc_signed_on: orig_reclass.posting.doc_signed_on,
        edo_received_on: None,
        occurred_on,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: orig_reclass.posting.functional_currency,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries,
    };
    Ok((group, line_reversals))
}

/// Builds a positive 2-leg `settlement_clearing` VAT restoration group undoing a red-storno VAT entry.
pub(crate) async fn build_vat_storno_restoration_group<R: SettlementRepository>(
    repo: &mut R,
    orig_vat_storno: &SealedGroup,
    occurred_on: BusinessDate,
    vat_sheet_kind: VatSheetKind,
    now_ms: i64,
) -> Result<PostingGroup, ProblemDetails> {
    let mut entries = Vec::with_capacity(orig_vat_storno.posting.entries.len());
    for orig_entry in &orig_vat_storno.posting.entries {
        let mut restored: Option<(JournalLine, JournalLine, Money, Money)> = None;
        for orig_pair in &orig_entry.pairs {
            let d = usize::from(orig_pair.debit_line_no)
                .checked_sub(1)
                .ok_or_else(|| invalid_settlement("aifina.ledger.missing_vat_entry", "line 0"))?;
            let c = usize::from(orig_pair.credit_line_no)
                .checked_sub(1)
                .ok_or_else(|| invalid_settlement("aifina.ledger.missing_vat_entry", "line 0"))?;
            let mut dr = orig_entry.lines[d].clone();
            let mut cr = orig_entry.lines[c].clone();
            for line in [&mut dr, &mut cr] {
                line.leg.amount = neg_money(line.leg.amount)?;
                line.leg.base_amount = neg_money(line.leg.base_amount)?;
                line.nu_amount = neg_money(line.nu_amount)?;
                line.qty_micro = QtyMicro(-line.qty_micro.raw());
            }
            accumulate_restored(
                &mut restored,
                dr,
                cr,
                neg_money(orig_pair.base_amount)?,
                neg_money(orig_pair.nu_amount)?,
            )?;
        }
        let (mut dr, mut cr, base, nu) = restored.ok_or_else(|| {
            invalid_settlement("aifina.ledger.missing_vat_entry", "empty VAT storno entry")
        })?;
        dr.leg.account_version_id =
            ensure_active_account_version(repo, &dr.leg.account_version_id, occurred_on, now_ms)
                .await?;
        cr.leg.account_version_id =
            ensure_active_account_version(repo, &cr.leg.account_version_id, occurred_on, now_ms)
                .await?;
        entries.push(JournalEntry {
            book_code: orig_entry.book_code,
            occurred_on: None,
            lines: vec![dr, cr],
            pairs: vec![make_pair(1, 2, base, nu)],
        });
    }

    Ok(PostingGroup {
        document_id: orig_vat_storno.posting.document_id.clone(),
        economic_date: occurred_on,
        doc_signed_on: occurred_on,
        edo_received_on: None,
        occurred_on,
        tax_period_nu: None,
        vat_period: Some(PinnedAdvanceVatCoordinator::vat_period_for_date(
            occurred_on,
        )),
        vat_sheet_kind: Some(vat_sheet_kind.as_str().to_owned()),
        functional_currency: orig_vat_storno.posting.functional_currency,
        recon_bridge_code: orig_vat_storno.posting.recon_bridge_code,
        entries,
    })
}

/// Builds a multi-source all-red `settlement_reclass` VAT storno group when `vat_slice`
/// must draw across more than one un-stornoed VAT source entry (`I3` ceiling).
pub(crate) fn build_multi_source_vat_storno_group(
    slices: &[(&SealedGroup, Money, Money)],
    occurred_on: BusinessDate,
) -> Result<(PostingGroup, PerEntryLineReversals), ProblemDetails> {
    let first = slices.first().ok_or_else(|| {
        invalid_settlement("aifina.ledger.missing_vat_entry", "empty VAT sources")
    })?;
    let func_ccy = first.0.posting.functional_currency;
    let zero = zero_money(func_ccy)?;
    let mut entries = Vec::with_capacity(first.0.posting.entries.len());
    let mut line_reversals = Vec::with_capacity(first.0.posting.entries.len());

    for book_entry in &first.0.posting.entries {
        let book = book_entry.book_code;
        let mut lines = Vec::new();
        let mut pairs = Vec::new();
        let mut refs = Vec::new();
        for (src, amt, base) in slices {
            let (orig_entry, orig_ident) = src
                .posting
                .entries
                .iter()
                .zip(&src.identities)
                .find(|(e, _)| e.book_code == book)
                .ok_or_else(|| {
                    invalid_settlement("aifina.ledger.missing_vat_entry", "missing VAT book")
                })?;
            let neg_vat = neg_money(*amt)?;
            let neg_base = neg_money(*base)?;
            let offset = lines.len() as u16;
            for (idx, orig_line) in orig_entry.lines.iter().enumerate() {
                let mut line = orig_line.clone();
                line.leg.amount = neg_vat;
                line.leg.base_amount = neg_base;
                line.nu_amount = zero;
                line.qty_micro = QtyMicro(0);
                lines.push(line);
                refs.push(Some(LineReversalRef {
                    original_line_id: orig_ident.line_ids[idx].clone(),
                }));
            }
            for p in &orig_entry.pairs {
                pairs.push(make_pair(
                    p.debit_line_no + offset,
                    p.credit_line_no + offset,
                    neg_base,
                    zero,
                ));
            }
        }
        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines,
            pairs,
        });
        line_reversals.push(refs);
    }

    let group = PostingGroup {
        document_id: first.0.posting.document_id.clone(),
        economic_date: occurred_on,
        doc_signed_on: occurred_on,
        edo_received_on: None,
        occurred_on,
        tax_period_nu: None,
        vat_period: Some(PinnedAdvanceVatCoordinator::vat_period_for_date(
            occurred_on,
        )),
        vat_sheet_kind: Some(VatSheetKind::Main.as_str().to_owned()),
        functional_currency: func_ccy,
        recon_bridge_code: first.0.posting.recon_bridge_code,
        entries,
    };
    Ok((group, line_reversals))
}
