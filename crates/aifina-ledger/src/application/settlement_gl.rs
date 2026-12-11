//! Core two-book GL posting builders for settlement invoices, payments, clearing, and VAT.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid,
    ProblemDetails, QtyMicro, domain::temporal::TemporalSlice,
};

use crate::domain::coa::{AccountVersion, BookScope, LegInput, LegSide};
use crate::domain::dimensions::{ExtraDimTypeCode, HotDimensionSlots};
use crate::domain::journal::sealed::SealedGroup;
use crate::domain::journal::{
    JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
};
use crate::domain::settlement::{VatSheetKind, invalid_settlement};
use crate::ports::settlement::SettlementRepository;

/// Shared context for building balanced RSBU + MGMT settlement journal groups.
pub(crate) struct GlContext<'a> {
    pub document_id: Option<DocumentId>,
    pub economic_date: BusinessDate,
    pub occurred_on: BusinessDate,
    pub functional_currency: CurrencyCode,
    pub party_id: &'a PartyId,
    pub contract_id: &'a PrefixedUlid,
    pub direction_id: &'a PrefixedUlid,
    pub article_id: &'a PrefixedUlid,
    pub extra_dims: &'a BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    pub dimension_set_id: Option<&'a PrefixedUlid>,
    pub now_ms: i64,
}

pub(crate) async fn resolve_code<R: SettlementRepository>(
    repo: &mut R,
    book: BookScope,
    code: &str,
    valid_on: BusinessDate,
    now_ms: i64,
) -> Result<AccountVersion, ProblemDetails> {
    let ctx = repo.tenant_ctx().clone();
    let slice = TemporalSlice {
        valid_on,
        known_at_ms: now_ms,
    };
    repo.resolve_account_by_code(&ctx, book, code, slice)
        .await?
        .ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.account_version_missing",
                format!("unknown account code `{code}` in book `{book}` on `{valid_on}`"),
            )
        })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_line(
    av: &AccountVersion,
    side: LegSide,
    amount: Money,
    base_amount: Money,
    nu_amount: Money,
    hot: HotDimensionSlots,
    extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    dimension_set_id: Option<PrefixedUlid>,
) -> JournalLine {
    JournalLine {
        leg: LegInput {
            account_version_id: av.id.clone(),
            side,
            amount,
            base_amount,
            hot_slots: hot,
            extra_dims,
        },
        nu_amount,
        qty_micro: QtyMicro(0),
        dimension_set_id,
        pbu18_origin: Some("pnl_99".to_owned()),
        tax_diff_code: None,
        tax_calculation_id: None,
    }
}

pub(crate) fn make_pair(dr: u16, cr: u16, base: Money, nu: Money) -> JournalPair {
    JournalPair {
        debit_line_no: dr,
        credit_line_no: cr,
        base_amount: base,
        nu_amount: nu,
    }
}

pub(crate) fn hot_slots(
    ctx: &GlContext<'_>,
    open_item_id: Option<PrefixedUlid>,
) -> HotDimensionSlots {
    HotDimensionSlots {
        party_id: Some(ctx.party_id.clone()),
        contract_id: Some(ctx.contract_id.clone()),
        direction_id: Some(ctx.direction_id.clone()),
        article_id: Some(ctx.article_id.clone()),
        open_item_id,
    }
}

pub(crate) fn zero_money(currency: CurrencyCode) -> Result<Money, ProblemDetails> {
    Money::new(0, currency)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))
}

/// Builds a two-book (RSBU + MGMT) balanced posting group for a single debit/credit pair per book.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_two_leg_group<R: SettlementRepository>(
    repo: &mut R,
    ctx: &GlContext<'_>,
    stat_dr_code: &str,
    stat_cr_code: &str,
    mgmt_dr_code: &str,
    mgmt_cr_code: &str,
    amount: Money,
    base_amount: Money,
    open_item_id: Option<PrefixedUlid>,
    vat_period: Option<String>,
    vat_sheet_kind: Option<VatSheetKind>,
) -> Result<PostingGroup, ProblemDetails> {
    let zero = zero_money(ctx.functional_currency)?;
    let s_dr = resolve_code(
        repo,
        BookScope::Rsbu,
        stat_dr_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let s_cr = resolve_code(
        repo,
        BookScope::Rsbu,
        stat_cr_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let m_dr = resolve_code(
        repo,
        BookScope::Mgmt,
        mgmt_dr_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let m_cr = resolve_code(
        repo,
        BookScope::Mgmt,
        mgmt_cr_code,
        ctx.occurred_on,
        ctx.now_ms,
    )
    .await?;
    let slots = hot_slots(ctx, open_item_id);
    let mgmt_slots = hot_slots(ctx, None);
    let extra = ctx.extra_dims.clone();
    let dim_id = ctx.dimension_set_id.cloned();

    Ok(PostingGroup {
        document_id: ctx.document_id.clone(),
        economic_date: ctx.economic_date,
        doc_signed_on: ctx.economic_date,
        edo_received_on: None,
        occurred_on: ctx.occurred_on,
        tax_period_nu: None,
        vat_period,
        vat_sheet_kind: vat_sheet_kind.map(|s| s.as_str().to_owned()),
        functional_currency: ctx.functional_currency,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries: vec![
            JournalEntry {
                book_code: BookScope::Rsbu,
                occurred_on: None,
                lines: vec![
                    make_line(
                        &s_dr,
                        LegSide::Debit,
                        amount,
                        base_amount,
                        zero,
                        slots.clone(),
                        extra.clone(),
                        dim_id.clone(),
                    ),
                    make_line(
                        &s_cr,
                        LegSide::Credit,
                        amount,
                        base_amount,
                        zero,
                        slots.clone(),
                        extra.clone(),
                        dim_id.clone(),
                    ),
                ],
                pairs: vec![make_pair(1, 2, base_amount, zero)],
            },
            JournalEntry {
                book_code: BookScope::Mgmt,
                occurred_on: None,
                lines: vec![
                    make_line(
                        &m_dr,
                        LegSide::Debit,
                        amount,
                        base_amount,
                        zero,
                        mgmt_slots.clone(),
                        extra.clone(),
                        dim_id.clone(),
                    ),
                    make_line(
                        &m_cr,
                        LegSide::Credit,
                        amount,
                        base_amount,
                        zero,
                        mgmt_slots,
                        extra,
                        dim_id,
                    ),
                ],
                pairs: vec![make_pair(1, 2, base_amount, zero)],
            },
        ],
    })
}

pub(crate) use crate::application::settlement_payment_gl::{
    PaymentGlAmounts, build_advance_vat_group, build_payment_group,
};

/// Extracts the RSBU entry ID from a sealed posting group.
pub(crate) fn rsbu_entry_id(group: &SealedGroup) -> Result<JournalEntryId, ProblemDetails> {
    group
        .posting
        .entries
        .iter()
        .zip(&group.identities)
        .find(|(e, _)| e.book_code == BookScope::Rsbu)
        .map(|(_, id)| id.id.clone())
        .ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.missing_entry",
                "missing RSBU entry in sealed group",
            )
        })
}
