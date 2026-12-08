//! SQLite 3.54+ STRICT transaction-bound `RuVatRepository` (invoices, books, rates, separate prop, locks).

use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails, TaxId,
    TenantCtx,
};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_pack_ru_connector::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatBookLineRate, RuVatDeductionCap,
    RuVatInvoice, RuVatInvoiceDirection, RuVatInvoiceKind, RuVatPurchaseBookRow, RuVatRepository,
    RuVatSalesBookRow, RuVatSeparatePropRow, RuVatSheetKind,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::advances::{claim_cap, upsert_advance};

pub(crate) fn db_err(error: impl ToString) -> ProblemDetails {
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
    } else if d.contains("UNIQUE constraint failed") {
        ("aifina.tax.duplicate_record", 409)
    } else if d.contains("FOREIGN KEY constraint failed") {
        ("aifina.tax.invalid_reference", 422)
    } else {
        ("aifina.tax.storage_error", 500)
    };
    ProblemDetails::from_code(code, d).with_status(status)
}

fn dir_str(d: RuVatInvoiceDirection) -> &'static str {
    match d {
        RuVatInvoiceDirection::Issued => "ISSUED",
        RuVatInvoiceDirection::Received => "RECEIVED",
    }
}

fn kind_str(k: RuVatInvoiceKind) -> &'static str {
    match k {
        RuVatInvoiceKind::ShipmentUpd1 => "SHIPMENT_UPD1",
        RuVatInvoiceKind::AdvanceAschf => "ADVANCE_ASCHF",
        RuVatInvoiceKind::RateTopupKsf => "RATE_TOPUP_KSF",
        RuVatInvoiceKind::Ukd502 => "UKD_502",
        RuVatInvoiceKind::Ksf => "KSF",
        RuVatInvoiceKind::Isf => "ISF",
        RuVatInvoiceKind::TaxAgent161 => "TAX_AGENT_161",
    }
}

fn sheet_str(s: RuVatSheetKind) -> &'static str {
    match s {
        RuVatSheetKind::Main => "main",
        RuVatSheetKind::AdditionalSheet => "additional_sheet",
    }
}

pub(super) fn adv_kind_str(k: RuVatAdvanceLedgerKind) -> &'static str {
    match k {
        RuVatAdvanceLedgerKind::Received76Av => "RECEIVED_76AV",
        RuVatAdvanceLedgerKind::Issued76Va => "ISSUED_76VA",
    }
}

fn parse_dir(s: &str) -> Result<RuVatInvoiceDirection, ProblemDetails> {
    match s {
        "ISSUED" => Ok(RuVatInvoiceDirection::Issued),
        "RECEIVED" => Ok(RuVatInvoiceDirection::Received),
        o => Err(db_err(format!("invalid direction `{o}`"))),
    }
}

fn parse_kind(s: &str) -> Result<RuVatInvoiceKind, ProblemDetails> {
    match s {
        "SHIPMENT_UPD1" => Ok(RuVatInvoiceKind::ShipmentUpd1),
        "ADVANCE_ASCHF" => Ok(RuVatInvoiceKind::AdvanceAschf),
        "RATE_TOPUP_KSF" => Ok(RuVatInvoiceKind::RateTopupKsf),
        "UKD_502" => Ok(RuVatInvoiceKind::Ukd502),
        "KSF" => Ok(RuVatInvoiceKind::Ksf),
        "ISF" => Ok(RuVatInvoiceKind::Isf),
        "TAX_AGENT_161" => Ok(RuVatInvoiceKind::TaxAgent161),
        o => Err(db_err(format!("invalid invoice_kind `{o}`"))),
    }
}

pub(super) fn parse_adv_kind(s: &str) -> Result<RuVatAdvanceLedgerKind, ProblemDetails> {
    match s {
        "RECEIVED_76AV" => Ok(RuVatAdvanceLedgerKind::Received76Av),
        "ISSUED_76VA" => Ok(RuVatAdvanceLedgerKind::Issued76Va),
        o => Err(db_err(format!("invalid ledger_kind `{o}`"))),
    }
}

pub(super) fn mk_money(minor: i64, ccy: &str) -> Result<Money, ProblemDetails> {
    Money::new(minor, CurrencyCode::parse(ccy).map_err(db_err)?).map_err(db_err)
}

fn opt_date(raw: Option<String>) -> Result<Option<BusinessDate>, ProblemDetails> {
    raw.map(|s| BusinessDate::parse(&s).map_err(db_err))
        .transpose()
}

pub(crate) struct SqliteRuVatRepo<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) ctx: &'a TenantCtx,
}

impl RuVatRepository for SqliteRuVatRepo<'_> {
    async fn insert_invoice(&mut self, r: &RuVatInvoice) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "INSERT INTO ru_vat_invoice \
                 (id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
                  correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,\
                  ip_ogrnip,ip_ogrnip_date,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,\
                  line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,\
                  no_partial_split,created_at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)",
                params![
                    r.id.as_str(), r.org_id.as_str(), r.tax_event_id.as_str(),
                    dir_str(r.direction), kind_str(r.invoice_kind), r.number,
                    r.invoice_date.to_string(), i64::from(r.correction_no),
                    r.correction_date.map(|d| d.to_string()),
                    r.orig_vat_invoice_id.as_ref().map(TaxId::as_str),
                    r.tax_point_date_override.map(|d| d.to_string()),
                    r.counterparty_id.as_str(), r.ip_ogrnip.as_deref(),
                    r.ip_ogrnip_date.map(|d| d.to_string()),
                    r.line_5_payment_docs_jcs, r.line_5a_shipping_docs_jcs,
                    r.line_5b_advance_sf_jcs, r.gross.currency.as_str(),
                    r.net.minor, r.vat.minor, r.gross.minor,
                    i64::from(r.no_partial_split), r.created_at_ms,
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn load_invoice(&mut self, id: &TaxId) -> Result<Option<RuVatInvoice>, ProblemDetails> {
        let row = self
            .conn
            .query_row(
                "SELECT id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
                        correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,\
                        ip_ogrnip,ip_ogrnip_date,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,\
                        line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,\
                        no_partial_split,created_at_ms \
                 FROM ru_vat_invoice WHERE org_id=?1 AND id=?2",
                params![self.ctx.org_id.as_str(), id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>("id")?,
                        r.get::<_, String>("org_id")?,
                        r.get::<_, String>("tax_event_id")?,
                        r.get::<_, String>("direction")?,
                        r.get::<_, String>("invoice_kind")?,
                        r.get::<_, String>("number")?,
                        r.get::<_, String>("invoice_date")?,
                        r.get::<_, i64>("correction_no")?,
                        r.get::<_, Option<String>>("correction_date")?,
                        r.get::<_, Option<String>>("orig_vat_invoice_id")?,
                        r.get::<_, Option<String>>("tax_point_date_override")?,
                        r.get::<_, String>("counterparty_id")?,
                        r.get::<_, Option<String>>("ip_ogrnip")?,
                        r.get::<_, Option<String>>("ip_ogrnip_date")?,
                        r.get::<_, String>("line_5_payment_docs_jcs")?,
                        r.get::<_, String>("line_5a_shipping_docs_jcs")?,
                        r.get::<_, String>("line_5b_advance_sf_jcs")?,
                        r.get::<_, String>("currency_code")?,
                        r.get::<_, i64>("net_minor")?,
                        r.get::<_, i64>("vat_minor")?,
                        r.get::<_, i64>("gross_minor")?,
                        r.get::<_, i64>("no_partial_split")?,
                        r.get::<_, i64>("created_at_ms")?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some(t) = row else { return Ok(None) };
        Ok(Some(RuVatInvoice {
            id: TaxId::parse(&t.0).map_err(db_err)?,
            org_id: OrgId::parse(&t.1).map_err(db_err)?,
            tax_event_id: TaxId::parse(&t.2).map_err(db_err)?,
            direction: parse_dir(&t.3)?,
            invoice_kind: parse_kind(&t.4)?,
            number: t.5,
            invoice_date: BusinessDate::parse(&t.6).map_err(db_err)?,
            correction_no: i32::try_from(t.7).map_err(db_err)?,
            correction_date: opt_date(t.8)?,
            orig_vat_invoice_id: t.9.map(|s| TaxId::parse(&s).map_err(db_err)).transpose()?,
            tax_point_date_override: opt_date(t.10)?,
            counterparty_id: PartyId::parse(&t.11).map_err(db_err)?,
            ip_ogrnip: t.12,
            ip_ogrnip_date: opt_date(t.13)?,
            line_5_payment_docs_jcs: t.14,
            line_5a_shipping_docs_jcs: t.15,
            line_5b_advance_sf_jcs: t.16,
            net: mk_money(t.18, &t.17)?,
            vat: mk_money(t.19, &t.17)?,
            gross: mk_money(t.20, &t.17)?,
            no_partial_split: t.21 != 0,
            created_at_ms: t.22,
        }))
    }

    async fn insert_purchase_book_row(
        &mut self,
        r: &RuVatPurchaseBookRow,
    ) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "INSERT INTO ru_vat_purchase_book \
                 (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
                  col_7a_shipment_sf_ref,seller_party_id,accepted_on_date,currency_code,\
                  purchase_gross_minor,deductible_vat_minor,rnpt_trace_jcs,source_entry_id,\
                  allocation_key,corrects_row_id,created_at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
                params![
                    r.id.as_str(), r.org_id.as_str(), r.filing_unit_id.as_str(),
                    r.vat_period, sheet_str(r.sheet_kind), i64::from(r.supplement_no),
                    r.kvo_code, r.vat_invoice_id.as_str(), r.col_7a_shipment_sf_ref.as_deref(),
                    r.seller_party_id.as_str(), r.accepted_on_date.to_string(),
                    r.deductible_vat.currency.as_str(), r.purchase_gross.minor,
                    r.deductible_vat.minor, r.rnpt_trace_jcs, r.source_entry_id.as_str(),
                    r.allocation_key, r.corrects_row_id.as_ref().map(TaxId::as_str),
                    r.created_at_ms,
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn insert_sales_book_row(&mut self, r: &RuVatSalesBookRow) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "INSERT INTO ru_vat_sales_book \
                 (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
                  col_11a_advance_sf_line5b,buyer_party_id,currency_code,sales_gross_minor,\
                  base_22_minor,vat_22_minor,base_10_minor,vat_10_minor,base_7_minor,vat_7_minor,\
                  base_5_minor,vat_5_minor,base_0_minor,col_14a_pre2026_base_minor,\
                  col_17a_pre2026_vat20_minor,rnpt_trace_cost_minor,source_entry_id,allocation_key,\
                  corrects_row_id,created_at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28)",
                params![
                    r.id.as_str(), r.org_id.as_str(), r.filing_unit_id.as_str(),
                    r.vat_period, sheet_str(r.sheet_kind), i64::from(r.supplement_no),
                    r.kvo_code, r.vat_invoice_id.as_ref().map(TaxId::as_str),
                    r.col_11a_advance_sf_line5b.as_deref(),
                    r.buyer_party_id.as_ref().map(PartyId::as_str),
                    r.sales_gross.currency.as_str(), r.sales_gross.minor,
                    r.base_22.minor, r.vat_22.minor, r.base_10.minor, r.vat_10.minor,
                    r.base_7.minor, r.vat_7.minor, r.base_5.minor, r.vat_5.minor,
                    r.base_0.minor, r.col_14a_pre2026_base.minor,
                    r.col_17a_pre2026_vat20.minor, r.rnpt_trace_cost.minor,
                    r.source_entry_id.as_str(), r.allocation_key,
                    r.corrects_row_id.as_ref().map(TaxId::as_str), r.created_at_ms,
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn insert_book_line_rates(
        &mut self,
        rs: &[RuVatBookLineRate],
    ) -> Result<(), ProblemDetails> {
        for r in rs {
            let (s_id, p_id) = if r.book_kind == "SALES" {
                (Some(r.book_row_id.as_str()), None)
            } else {
                (None, Some(r.book_row_id.as_str()))
            };
            self.conn
                .execute(
                    "INSERT INTO ru_vat_book_line_rate \
                     (id,org_id,book_kind,sales_book_id,purchase_book_id,vat_rate_code,\
                      currency_code,base_minor,vat_minor,created_at_ms) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                    params![
                        r.id.as_str(),
                        r.org_id.as_str(),
                        r.book_kind,
                        s_id,
                        p_id,
                        r.vat_rate_code,
                        r.vat.currency.as_str(),
                        r.base.minor,
                        r.vat.minor,
                        r.created_at_ms,
                    ],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }

    async fn claim_deduction_cap(
        &mut self,
        inv_id: &TaxId,
        claim_minor: i64,
        updated_at_ms: i64,
    ) -> Result<RuVatDeductionCap, ProblemDetails> {
        claim_cap(self, inv_id, claim_minor, updated_at_ms).await
    }

    async fn upsert_advance_ledger(
        &mut self,
        r: &RuVatAdvanceLedgerRow,
    ) -> Result<(), ProblemDetails> {
        upsert_advance(self, r)
    }

    async fn insert_separate_prop(
        &mut self,
        r: &RuVatSeparatePropRow,
    ) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "INSERT INTO ru_vat_separate_prop \
                 (id,org_id,vat_period,stage_6v_snap_id,currency_code,exp_total_minor,exp_exempt_minor,\
                  ratio_exempt_ppm,is_within_5pct_barrier,deductible_share_nano,pool_19_total_minor,\
                  vat_deducted_minor,vat_to_cost_minor,adjustment_entry_id,created_at_ms) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                params![
                    r.id.as_str(), r.org_id.as_str(), r.vat_period,
                    r.stage_6v_snap_id.as_ref().map(PrefixedUlid::as_str),
                    r.pool_19_total.currency.as_str(), r.exp_total.minor, r.exp_exempt.minor,
                    r.ratio_exempt_ppm, i64::from(r.is_within_5pct_barrier),
                    r.deductible_share_nano, r.pool_19_total.minor, r.vat_deducted.minor,
                    r.vat_to_cost.minor, r.adjustment_entry_id.as_ref().map(|e| e.as_str()),
                    r.created_at_ms,
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn load_vat_period_lock(
        &mut self,
        fu: &TaxId,
        p: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails> {
        let st: Option<String> = self
            .conn
            .query_row(
                "SELECT lock_status FROM tax_period_lock \
                 WHERE org_id=?1 AND filing_unit_id=?2 AND reporting_period=?3",
                params![self.ctx.org_id.as_str(), fu.as_str(), p],
                |r| r.get("lock_status"),
            )
            .optional()
            .map_err(db_err)?;
        Ok(match st.as_deref() {
            Some("FILED_LOCKED") => TaxPeriodLockState::FiledLocked,
            _ => TaxPeriodLockState::Open,
        })
    }
}
