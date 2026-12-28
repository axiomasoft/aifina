//! Row codecs converting PostgreSQL rows to strongly typed settlement domain models.

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, RoundingMode,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    AllocationMode, FxSettlementMode, OpenItem, OpenItemKind, OpenItemStatus, SettlementBatch,
    SettlementBatchKind, SettlementLeg, SettlementLegRole,
};
use sqlx::Row;
use sqlx::postgres::PgRow;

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

pub(super) fn open_item_from_row(row: &PgRow) -> Result<OpenItem, ProblemDetails> {
    let currency_s: String = row.try_get("currency").map_err(db_err)?;
    let currency = CurrencyCode::parse(&currency_s).map_err(db_err)?;
    let func_ccy_s: String = row.try_get("functional_currency").map_err(db_err)?;
    let func_currency = CurrencyCode::parse(&func_ccy_s).map_err(db_err)?;
    let parse_opt_ulid = |col: &str| -> Result<Option<PrefixedUlid>, ProblemDetails> {
        let v: Option<String> = row.try_get(col).map_err(db_err)?;
        v.map(|s| PrefixedUlid::parse(&s).map_err(db_err))
            .transpose()
    };
    let parse_opt_party = |col: &str| -> Result<Option<PartyId>, ProblemDetails> {
        let v: Option<String> = row.try_get(col).map_err(db_err)?;
        v.map(|s| PartyId::parse(&s).map_err(db_err)).transpose()
    };
    let parse_opt_entry = |col: &str| -> Result<Option<JournalEntryId>, ProblemDetails> {
        let v: Option<String> = row.try_get(col).map_err(db_err)?;
        v.map(|s| JournalEntryId::parse(&s).map_err(db_err))
            .transpose()
    };
    let vat_rm_s: Option<String> = row.try_get("vat_rounding_mode").map_err(db_err)?;
    let vat_rounding_mode = vat_rm_s.as_deref().map(parse_rounding_mode).transpose()?;
    let money = |col: &str, ccy: CurrencyCode| -> Result<Money, ProblemDetails> {
        let m: i64 = row.try_get(col).map_err(db_err)?;
        Money::new(m, ccy).map_err(db_err)
    };
    Ok(OpenItem {
        id: PrefixedUlid::parse(&row.try_get::<String, _>("id").map_err(db_err)?)
            .map_err(db_err)?,
        org_id: OrgId::parse(&row.try_get::<String, _>("org_id").map_err(db_err)?)
            .map_err(db_err)?,
        book_code: BookScope::parse(&row.try_get::<String, _>("book_code").map_err(db_err)?)?,
        item_kind: OpenItemKind::parse(&row.try_get::<String, _>("item_kind").map_err(db_err)?)?,
        party_id: PartyId::parse(&row.try_get::<String, _>("party_id").map_err(db_err)?)
            .map_err(db_err)?,
        contract_id: PrefixedUlid::parse(&row.try_get::<String, _>("contract_id").map_err(db_err)?)
            .map_err(db_err)?,
        agency_principal_party_id: parse_opt_party("agency_principal_party_id")?,
        source_document_id: DocumentId::parse(
            &row.try_get::<String, _>("source_document_id")
                .map_err(db_err)?,
        )
        .map_err(db_err)?,
        source_entry_id: JournalEntryId::parse(
            &row.try_get::<String, _>("source_entry_id")
                .map_err(db_err)?,
        )
        .map_err(db_err)?,
        vat_entry_id: parse_opt_entry("vat_entry_id")?,
        economic_date: BusinessDate::parse(
            &row.try_get::<String, _>("economic_date").map_err(db_err)?,
        )
        .map_err(db_err)?,
        currency,
        fx_settlement_mode: FxSettlementMode::parse(
            &row.try_get::<String, _>("fx_settlement_mode")
                .map_err(db_err)?,
        )?,
        orig_amount: money("orig_amount_minor", currency)?,
        open_amount: money("open_amount_minor", currency)?,
        orig_bu_base: money("orig_bu_base_minor", func_currency)?,
        open_bu_base: money("open_bu_base_minor", func_currency)?,
        orig_nu_base: money("orig_nu_base_minor", func_currency)?,
        open_nu_base: money("open_nu_base_minor", func_currency)?,
        vat_rate_code: row.try_get("vat_rate_code").map_err(db_err)?,
        vat_rate_num: row.try_get("vat_rate_num").map_err(db_err)?,
        vat_rate_den: row.try_get("vat_rate_den").map_err(db_err)?,
        vat_rounding_mode,
        vat_subaccount_code: row.try_get("vat_subaccount_code").map_err(db_err)?,
        orig_vat: money("orig_vat_minor", currency)?,
        open_vat: money("open_vat_minor", currency)?,
        advance_vat_invoice_id: parse_opt_ulid("advance_vat_invoice_id")?,
        status: OpenItemStatus::parse(&row.try_get::<String, _>("status").map_err(db_err)?)?,
        created_at_ms: row.try_get("created_at").map_err(db_err)?,
        updated_at_ms: row.try_get("updated_at").map_err(db_err)?,
    })
}

pub(super) fn batch_from_row(row: &PgRow) -> Result<(SettlementBatch, bool), ProblemDetails> {
    let parse_opt_ulid = |col: &str| -> Result<Option<PrefixedUlid>, ProblemDetails> {
        let v: Option<String> = row.try_get(col).map_err(db_err)?;
        v.map(|s| PrefixedUlid::parse(&s).map_err(db_err))
            .transpose()
    };
    let parse_opt_entry = |col: &str| -> Result<Option<JournalEntryId>, ProblemDetails> {
        let v: Option<String> = row.try_get(col).map_err(db_err)?;
        v.map(|s| JournalEntryId::parse(&s).map_err(db_err))
            .transpose()
    };
    let expected: i64 = row.try_get("expected_legs").map_err(db_err)?;
    let batch = SettlementBatch {
        id: PrefixedUlid::parse(&row.try_get::<String, _>("id").map_err(db_err)?)
            .map_err(db_err)?,
        org_id: OrgId::parse(&row.try_get::<String, _>("org_id").map_err(db_err)?)
            .map_err(db_err)?,
        book_code: BookScope::parse(&row.try_get::<String, _>("book_code").map_err(db_err)?)?,
        batch_kind: SettlementBatchKind::parse(
            &row.try_get::<String, _>("batch_kind").map_err(db_err)?,
        )?,
        allocation_mode: AllocationMode::parse(
            &row.try_get::<String, _>("allocation_mode")
                .map_err(db_err)?,
        )?,
        expected_legs: u16::try_from(expected).map_err(db_err)?,
        reversal_of_batch_id: parse_opt_ulid("reversal_of_batch_id")?,
        clearing_entry_id: JournalEntryId::parse(
            &row.try_get::<String, _>("clearing_entry_id")
                .map_err(db_err)?,
        )
        .map_err(db_err)?,
        vat_deduction_entry_id: parse_opt_entry("vat_deduction_entry_id")?,
        fx_realized_entry_id: parse_opt_entry("fx_realized_entry_id")?,
        write_off_reason: row.try_get("write_off_reason").map_err(db_err)?,
        created_at_ms: row.try_get("created_at").map_err(db_err)?,
    };
    let is_unallocated: bool = row.try_get("is_unallocated").map_err(db_err)?;
    Ok((batch, is_unallocated))
}

pub(super) fn leg_from_row(row: &PgRow) -> Result<SettlementLeg, ProblemDetails> {
    let ccy = CurrencyCode::parse(&row.try_get::<String, _>("currency").map_err(db_err)?)
        .map_err(db_err)?;
    let func_ccy = CurrencyCode::parse(
        &row.try_get::<String, _>("functional_currency")
            .map_err(db_err)?,
    )
    .map_err(db_err)?;
    let leg_no: i64 = row.try_get("leg_no").map_err(db_err)?;
    Ok(SettlementLeg {
        id: PrefixedUlid::parse(&row.try_get::<String, _>("id").map_err(db_err)?)
            .map_err(db_err)?,
        org_id: OrgId::parse(&row.try_get::<String, _>("org_id").map_err(db_err)?)
            .map_err(db_err)?,
        batch_id: PrefixedUlid::parse(&row.try_get::<String, _>("batch_id").map_err(db_err)?)
            .map_err(db_err)?,
        leg_no: u16::try_from(leg_no).map_err(db_err)?,
        open_item_id: PrefixedUlid::parse(
            &row.try_get::<String, _>("open_item_id").map_err(db_err)?,
        )
        .map_err(db_err)?,
        leg_role: SettlementLegRole::parse(&row.try_get::<String, _>("leg_role").map_err(db_err)?)?,
        delta_amount: Money::new(row.try_get("delta_amount_minor").map_err(db_err)?, ccy)
            .map_err(db_err)?,
        delta_bu_base: Money::new(
            row.try_get("delta_bu_base_minor").map_err(db_err)?,
            func_ccy,
        )
        .map_err(db_err)?,
        delta_nu_base: Money::new(
            row.try_get("delta_nu_base_minor").map_err(db_err)?,
            func_ccy,
        )
        .map_err(db_err)?,
        delta_vat: Money::new(row.try_get("delta_vat_minor").map_err(db_err)?, ccy)
            .map_err(db_err)?,
        created_at_ms: row.try_get("created_at").map_err(db_err)?,
    })
}
