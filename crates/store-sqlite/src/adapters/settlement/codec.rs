//! Row codecs converting SQLite rows to strongly typed settlement domain models.

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, RoundingMode,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    AllocationMode, FxSettlementMode, OpenItem, OpenItemKind, OpenItemStatus, SettlementBatch,
    SettlementBatchKind, SettlementLeg, SettlementLegRole,
};
use rusqlite::Row;

use super::db_err;

pub(super) fn rounding_mode_as_str(mode: RoundingMode) -> &'static str {
    match mode {
        RoundingMode::HalfUp => "HALF_UP",
        RoundingMode::HalfEven => "HALF_EVEN",
        RoundingMode::Floor => "FLOOR",
        RoundingMode::Ceil => "CEIL",
        RoundingMode::WholeUnitHalfUp => "WHOLE_UNIT_HALF_UP",
    }
}

pub(super) fn parse_rounding_mode(raw: &str) -> Result<RoundingMode, ProblemDetails> {
    match raw {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        other => Err(db_err(format!("unknown rounding mode `{other}`"))),
    }
}

pub(super) fn open_item_from_row(row: &Row<'_>) -> Result<OpenItem, ProblemDetails> {
    let currency_s: String = row.get(11).map_err(db_err)?;
    let currency = CurrencyCode::parse(&currency_s).map_err(db_err)?;
    let func_ccy_s: String = row.get(30).map_err(db_err)?;
    let func_currency = CurrencyCode::parse(&func_ccy_s).map_err(db_err)?;
    let money = |idx: usize, ccy: CurrencyCode| -> Result<Money, ProblemDetails> {
        let m: i64 = row.get(idx).map_err(db_err)?;
        Money::new(m, ccy).map_err(db_err)
    };
    let opt_party: Option<String> = row.get(6).map_err(db_err)?;
    let opt_vat_entry: Option<String> = row.get(9).map_err(db_err)?;
    let opt_rm: Option<String> = row.get(22).map_err(db_err)?;
    let opt_adv_inv: Option<String> = row.get(26).map_err(db_err)?;
    Ok(OpenItem {
        id: PrefixedUlid::parse(&row.get::<_, String>(0).map_err(db_err)?).map_err(db_err)?,
        org_id: OrgId::parse(&row.get::<_, String>(1).map_err(db_err)?).map_err(db_err)?,
        book_code: BookScope::parse(&row.get::<_, String>(2).map_err(db_err)?)?,
        item_kind: OpenItemKind::parse(&row.get::<_, String>(3).map_err(db_err)?)?,
        party_id: PartyId::parse(&row.get::<_, String>(4).map_err(db_err)?).map_err(db_err)?,
        contract_id: PrefixedUlid::parse(&row.get::<_, String>(5).map_err(db_err)?)
            .map_err(db_err)?,
        agency_principal_party_id: opt_party
            .map(|s| PartyId::parse(&s).map_err(db_err))
            .transpose()?,
        source_document_id: DocumentId::parse(&row.get::<_, String>(7).map_err(db_err)?)
            .map_err(db_err)?,
        source_entry_id: JournalEntryId::parse(&row.get::<_, String>(8).map_err(db_err)?)
            .map_err(db_err)?,
        vat_entry_id: opt_vat_entry
            .map(|s| JournalEntryId::parse(&s).map_err(db_err))
            .transpose()?,
        economic_date: BusinessDate::parse(&row.get::<_, String>(10).map_err(db_err)?)
            .map_err(db_err)?,
        currency,
        fx_settlement_mode: FxSettlementMode::parse(&row.get::<_, String>(12).map_err(db_err)?)?,
        orig_amount: money(13, currency)?,
        open_amount: money(14, currency)?,
        orig_bu_base: money(15, func_currency)?,
        open_bu_base: money(16, func_currency)?,
        orig_nu_base: money(17, func_currency)?,
        open_nu_base: money(18, func_currency)?,
        vat_rate_code: row.get(19).map_err(db_err)?,
        vat_rate_num: row.get(20).map_err(db_err)?,
        vat_rate_den: row.get(21).map_err(db_err)?,
        vat_rounding_mode: opt_rm.as_deref().map(parse_rounding_mode).transpose()?,
        vat_subaccount_code: row.get(23).map_err(db_err)?,
        orig_vat: money(24, currency)?,
        open_vat: money(25, currency)?,
        advance_vat_invoice_id: opt_adv_inv
            .map(|s| PrefixedUlid::parse(&s).map_err(db_err))
            .transpose()?,
        status: OpenItemStatus::parse(&row.get::<_, String>(27).map_err(db_err)?)?,
        created_at_ms: row.get(28).map_err(db_err)?,
        updated_at_ms: row.get(29).map_err(db_err)?,
    })
}

pub(super) fn batch_from_row(row: &Row<'_>) -> Result<(SettlementBatch, bool), ProblemDetails> {
    let opt_rev: Option<String> = row.get(6).map_err(db_err)?;
    let opt_vat: Option<String> = row.get(8).map_err(db_err)?;
    let opt_fx: Option<String> = row.get(9).map_err(db_err)?;
    let expected: i64 = row.get(5).map_err(db_err)?;
    let is_unalloc: i64 = row.get(12).map_err(db_err)?;
    let batch = SettlementBatch {
        id: PrefixedUlid::parse(&row.get::<_, String>(0).map_err(db_err)?).map_err(db_err)?,
        org_id: OrgId::parse(&row.get::<_, String>(1).map_err(db_err)?).map_err(db_err)?,
        book_code: BookScope::parse(&row.get::<_, String>(2).map_err(db_err)?)?,
        batch_kind: SettlementBatchKind::parse(&row.get::<_, String>(3).map_err(db_err)?)?,
        allocation_mode: AllocationMode::parse(&row.get::<_, String>(4).map_err(db_err)?)?,
        expected_legs: u16::try_from(expected).map_err(db_err)?,
        reversal_of_batch_id: opt_rev
            .map(|s| PrefixedUlid::parse(&s).map_err(db_err))
            .transpose()?,
        clearing_entry_id: JournalEntryId::parse(&row.get::<_, String>(7).map_err(db_err)?)
            .map_err(db_err)?,
        vat_deduction_entry_id: opt_vat
            .map(|s| JournalEntryId::parse(&s).map_err(db_err))
            .transpose()?,
        fx_realized_entry_id: opt_fx
            .map(|s| JournalEntryId::parse(&s).map_err(db_err))
            .transpose()?,
        write_off_reason: row.get(10).map_err(db_err)?,
        created_at_ms: row.get(11).map_err(db_err)?,
    };
    Ok((batch, is_unalloc != 0))
}

pub(super) fn leg_from_row(row: &Row<'_>) -> Result<SettlementLeg, ProblemDetails> {
    let ccy = CurrencyCode::parse(&row.get::<_, String>(11).map_err(db_err)?).map_err(db_err)?;
    let func_ccy =
        CurrencyCode::parse(&row.get::<_, String>(12).map_err(db_err)?).map_err(db_err)?;
    let leg_no: i64 = row.get(3).map_err(db_err)?;
    Ok(SettlementLeg {
        id: PrefixedUlid::parse(&row.get::<_, String>(0).map_err(db_err)?).map_err(db_err)?,
        org_id: OrgId::parse(&row.get::<_, String>(1).map_err(db_err)?).map_err(db_err)?,
        batch_id: PrefixedUlid::parse(&row.get::<_, String>(2).map_err(db_err)?).map_err(db_err)?,
        leg_no: u16::try_from(leg_no).map_err(db_err)?,
        open_item_id: PrefixedUlid::parse(&row.get::<_, String>(4).map_err(db_err)?)
            .map_err(db_err)?,
        leg_role: SettlementLegRole::parse(&row.get::<_, String>(5).map_err(db_err)?)?,
        delta_amount: Money::new(row.get(6).map_err(db_err)?, ccy).map_err(db_err)?,
        delta_bu_base: Money::new(row.get(7).map_err(db_err)?, func_ccy).map_err(db_err)?,
        delta_nu_base: Money::new(row.get(8).map_err(db_err)?, func_ccy).map_err(db_err)?,
        delta_vat: Money::new(row.get(9).map_err(db_err)?, ccy).map_err(db_err)?,
        created_at_ms: row.get(10).map_err(db_err)?,
    })
}
