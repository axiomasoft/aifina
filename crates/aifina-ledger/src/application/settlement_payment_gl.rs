//! Payment split (`direct_on_pay` + advance tail) and advance VAT GL posting builders.

use aifina_core::{Money, PrefixedUlid, ProblemDetails};

use crate::application::settlement_gl::{
    GlContext, build_two_leg_group, hot_slots, make_line, make_pair, resolve_code, zero_money,
};
use crate::domain::coa::{AccountVersion, BookScope, LegSide};
use crate::domain::journal::{JournalEntry, PostingGroup, ReconBridgeCode};
use crate::domain::settlement::pinned_advance_vat::AdvanceVatGlDelta;
use crate::domain::settlement::{SettlementAccountMap, SettlementSide, invalid_settlement};
use crate::ports::settlement::SettlementRepository;

/// Payment amounts distinguishing original bank/cash currency from obligation clearing currency.
pub(crate) struct PaymentGlAmounts {
    pub(crate) cash_amount: Money,
    pub(crate) direct_amount: Money,
    pub(crate) direct_base: Money,
    pub(crate) advance_amount: Money,
    pub(crate) advance_base: Money,
}

/// Builds a two-book payment posting group splitting `direct_on_pay` and `advance` legs.
pub(crate) async fn build_payment_group<R: SettlementRepository>(
    repo: &mut R,
    ctx: &GlContext<'_>,
    side: SettlementSide,
    accounts: &SettlementAccountMap,
    amounts: PaymentGlAmounts,
) -> Result<PostingGroup, ProblemDetails> {
    let PaymentGlAmounts {
        cash_amount,
        direct_amount,
        direct_base,
        advance_amount,
        advance_base,
    } = amounts;
    let zero = zero_money(ctx.functional_currency)?;
    let _ = direct_amount
        .checked_add(advance_amount)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
    let total_base = direct_base
        .checked_add(advance_base)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;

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
    let (s_obl_code, s_adv_code, m_obl_code, m_adv_code) = match side {
        SettlementSide::Ar => (
            &accounts.statutory_ar_code,
            &accounts.statutory_ar_advance_code,
            &accounts.mgmt_ar_code,
            &accounts.mgmt_adv_in_code,
        ),
        SettlementSide::Ap => (
            &accounts.statutory_ap_code,
            &accounts.statutory_ap_advance_code,
            &accounts.mgmt_ap_code,
            &accounts.mgmt_adv_out_code,
        ),
    };
    let s_obl = resolve_code(
        repo,
        BookScope::Rsbu,
        s_obl_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let s_adv = resolve_code(
        repo,
        BookScope::Rsbu,
        s_adv_code,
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
    let m_adv = resolve_code(
        repo,
        BookScope::Mgmt,
        m_adv_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let slots = hot_slots(ctx, None);
    let extra = ctx.extra_dims.clone();
    let dim_id = ctx.dimension_set_id.cloned();

    let build_book_entry = |book: BookScope,
                            cash_av: &AccountVersion,
                            obl_av: &AccountVersion,
                            adv_av: &AccountVersion| {
        let mut lines = Vec::new();
        let mut pairs = Vec::new();
        let (cash_side, cp_side) = match side {
            SettlementSide::Ar => (LegSide::Debit, LegSide::Credit),
            SettlementSide::Ap => (LegSide::Credit, LegSide::Debit),
        };
        lines.push(make_line(
            cash_av,
            cash_side,
            cash_amount,
            total_base,
            zero,
            slots.clone(),
            extra.clone(),
            dim_id.clone(),
        ));
        if direct_amount.minor > 0 {
            lines.push(make_line(
                obl_av,
                cp_side,
                direct_amount,
                direct_base,
                zero,
                slots.clone(),
                extra.clone(),
                dim_id.clone(),
            ));
            let idx = lines.len() as u16;
            let (dr, cr) = if side == SettlementSide::Ar {
                (1, idx)
            } else {
                (idx, 1)
            };
            pairs.push(make_pair(dr, cr, direct_base, zero));
        }
        if advance_amount.minor > 0 {
            lines.push(make_line(
                adv_av,
                cp_side,
                advance_amount,
                advance_base,
                zero,
                slots.clone(),
                extra.clone(),
                dim_id.clone(),
            ));
            let idx = lines.len() as u16;
            let (dr, cr) = if side == SettlementSide::Ar {
                (1, idx)
            } else {
                (idx, 1)
            };
            pairs.push(make_pair(dr, cr, advance_base, zero));
        }
        JournalEntry {
            book_code: book,
            occurred_on: None,
            lines,
            pairs,
        }
    };

    Ok(PostingGroup {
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
        entries: vec![
            build_book_entry(BookScope::Rsbu, &s_cash, &s_obl, &s_adv),
            build_book_entry(BookScope::Mgmt, &m_cash, &m_obl, &m_adv),
        ],
    })
}

/// Builds a two-book GL group for an [`AdvanceVatGlDelta`].
pub(crate) async fn build_advance_vat_group<R: SettlementRepository>(
    repo: &mut R,
    ctx: &GlContext<'_>,
    delta: &AdvanceVatGlDelta,
    base_amount: Money,
    open_item_id: Option<PrefixedUlid>,
) -> Result<PostingGroup, ProblemDetails> {
    let vat_ctx = GlContext {
        document_id: ctx.document_id.clone(),
        economic_date: ctx.economic_date,
        occurred_on: delta.occurred_on,
        functional_currency: ctx.functional_currency,
        party_id: ctx.party_id,
        contract_id: ctx.contract_id,
        direction_id: ctx.direction_id,
        article_id: ctx.article_id,
        extra_dims: ctx.extra_dims,
        dimension_set_id: ctx.dimension_set_id,
        now_ms: ctx.now_ms,
    };
    build_two_leg_group(
        repo,
        &vat_ctx,
        &delta.statutory_debit_code,
        &delta.statutory_credit_code,
        &delta.mgmt_debit_code,
        &delta.mgmt_credit_code,
        delta.amount,
        base_amount,
        open_item_id,
        Some(delta.vat_period.clone()),
        Some(delta.vat_sheet_kind),
    )
    .await
}
