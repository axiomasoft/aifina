//! PostgreSQL 19 transaction-bound `RuVatRepository` (invoices, books, rates, separate prop, locks).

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
use sqlx::{PgConnection, Row};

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
    } else if d.contains("duplicate key") || d.contains("unique constraint") {
        ("aifina.tax.duplicate_record", 409)
    } else if d.contains("foreign key constraint") {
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

pub(crate) struct PgRuVatRepo<'a> {
    pub(crate) conn: &'a mut PgConnection,
    pub(crate) ctx: &'a TenantCtx,
}

impl RuVatRepository for PgRuVatRepo<'_> {
    async fn insert_invoice(&mut self, r: &RuVatInvoice) -> Result<(), ProblemDetails> {
        sqlx::query(
            "INSERT INTO public.ru_vat_invoice \
             (id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
              correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,\
              ip_ogrnip,ip_ogrnip_date,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,\
              line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,\
              no_partial_split,created_at_ms) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23)",
        )
        .bind(r.id.as_str()).bind(r.org_id.as_str()).bind(r.tax_event_id.as_str())
        .bind(dir_str(r.direction)).bind(kind_str(r.invoice_kind)).bind(&r.number)
        .bind(r.invoice_date.to_string()).bind(i64::from(r.correction_no))
        .bind(r.correction_date.map(|d| d.to_string()))
        .bind(r.orig_vat_invoice_id.as_ref().map(TaxId::as_str))
        .bind(r.tax_point_date_override.map(|d| d.to_string()))
        .bind(r.counterparty_id.as_str()).bind(r.ip_ogrnip.as_deref())
        .bind(r.ip_ogrnip_date.map(|d| d.to_string()))
        .bind(&r.line_5_payment_docs_jcs).bind(&r.line_5a_shipping_docs_jcs)
        .bind(&r.line_5b_advance_sf_jcs).bind(r.gross.currency.as_str())
        .bind(r.net.minor).bind(r.vat.minor).bind(r.gross.minor)
        .bind(r.no_partial_split).bind(r.created_at_ms)
        .execute(&mut *self.conn).await.map_err(db_err)?;
        Ok(())
    }

    async fn load_invoice(&mut self, id: &TaxId) -> Result<Option<RuVatInvoice>, ProblemDetails> {
        let row = sqlx::query(
            "SELECT id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
                    correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,\
                    ip_ogrnip,ip_ogrnip_date,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,\
                    line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,\
                    no_partial_split,created_at_ms \
             FROM public.ru_vat_invoice WHERE org_id=$1 AND id=$2",
        )
        .bind(self.ctx.org_id.as_str()).bind(id.as_str())
        .fetch_optional(&mut *self.conn).await.map_err(db_err)?;
        let Some(r) = row else { return Ok(None) };
        let ccy: String = r.try_get("currency_code").map_err(db_err)?;
        let orig_id: Option<String> = r.try_get("orig_vat_invoice_id").map_err(db_err)?;
        Ok(Some(RuVatInvoice {
            id: TaxId::parse(&r.try_get::<String, _>("id").map_err(db_err)?).map_err(db_err)?,
            org_id: OrgId::parse(&r.try_get::<String, _>("org_id").map_err(db_err)?)
                .map_err(db_err)?,
            tax_event_id: TaxId::parse(&r.try_get::<String, _>("tax_event_id").map_err(db_err)?)
                .map_err(db_err)?,
            direction: parse_dir(&r.try_get::<String, _>("direction").map_err(db_err)?)?,
            invoice_kind: parse_kind(&r.try_get::<String, _>("invoice_kind").map_err(db_err)?)?,
            number: r.try_get("number").map_err(db_err)?,
            invoice_date: BusinessDate::parse(
                &r.try_get::<String, _>("invoice_date").map_err(db_err)?,
            )
            .map_err(db_err)?,
            correction_no: i32::try_from(r.try_get::<i64, _>("correction_no").map_err(db_err)?)
                .map_err(db_err)?,
            correction_date: opt_date(r.try_get("correction_date").map_err(db_err)?)?,
            orig_vat_invoice_id: orig_id
                .map(|s| TaxId::parse(&s).map_err(db_err))
                .transpose()?,
            tax_point_date_override: opt_date(
                r.try_get("tax_point_date_override").map_err(db_err)?,
            )?,
            counterparty_id: PartyId::parse(
                &r.try_get::<String, _>("counterparty_id").map_err(db_err)?,
            )
            .map_err(db_err)?,
            ip_ogrnip: r.try_get("ip_ogrnip").map_err(db_err)?,
            ip_ogrnip_date: opt_date(r.try_get("ip_ogrnip_date").map_err(db_err)?)?,
            line_5_payment_docs_jcs: r.try_get("line_5_payment_docs_jcs").map_err(db_err)?,
            line_5a_shipping_docs_jcs: r.try_get("line_5a_shipping_docs_jcs").map_err(db_err)?,
            line_5b_advance_sf_jcs: r.try_get("line_5b_advance_sf_jcs").map_err(db_err)?,
            net: mk_money(r.try_get("net_minor").map_err(db_err)?, &ccy)?,
            vat: mk_money(r.try_get("vat_minor").map_err(db_err)?, &ccy)?,
            gross: mk_money(r.try_get("gross_minor").map_err(db_err)?, &ccy)?,
            no_partial_split: r.try_get("no_partial_split").map_err(db_err)?,
            created_at_ms: r.try_get("created_at_ms").map_err(db_err)?,
        }))
    }

    async fn insert_purchase_book_row(
        &mut self,
        r: &RuVatPurchaseBookRow,
    ) -> Result<(), ProblemDetails> {
        sqlx::query(
            "INSERT INTO public.ru_vat_purchase_book \
             (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
              col_7a_shipment_sf_ref,seller_party_id,accepted_on_date,currency_code,\
              purchase_gross_minor,deductible_vat_minor,rnpt_trace_jcs,source_entry_id,\
              allocation_key,corrects_row_id,created_at_ms) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
        )
        .bind(r.id.as_str())
        .bind(r.org_id.as_str())
        .bind(r.filing_unit_id.as_str())
        .bind(&r.vat_period)
        .bind(sheet_str(r.sheet_kind))
        .bind(i64::from(r.supplement_no))
        .bind(&r.kvo_code)
        .bind(r.vat_invoice_id.as_str())
        .bind(r.col_7a_shipment_sf_ref.as_deref())
        .bind(r.seller_party_id.as_str())
        .bind(r.accepted_on_date.to_string())
        .bind(r.deductible_vat.currency.as_str())
        .bind(r.purchase_gross.minor)
        .bind(r.deductible_vat.minor)
        .bind(&r.rnpt_trace_jcs)
        .bind(r.source_entry_id.as_str())
        .bind(&r.allocation_key)
        .bind(r.corrects_row_id.as_ref().map(TaxId::as_str))
        .bind(r.created_at_ms)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn insert_sales_book_row(&mut self, r: &RuVatSalesBookRow) -> Result<(), ProblemDetails> {
        sqlx::query(
            "INSERT INTO public.ru_vat_sales_book \
             (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
              col_11a_advance_sf_line5b,buyer_party_id,currency_code,sales_gross_minor,\
              base_22_minor,vat_22_minor,base_10_minor,vat_10_minor,base_7_minor,vat_7_minor,\
              base_5_minor,vat_5_minor,base_0_minor,col_14a_pre2026_base_minor,\
              col_17a_pre2026_vat20_minor,rnpt_trace_cost_minor,source_entry_id,allocation_key,\
              corrects_row_id,created_at_ms) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,$28)",
        )
        .bind(r.id.as_str()).bind(r.org_id.as_str()).bind(r.filing_unit_id.as_str())
        .bind(&r.vat_period).bind(sheet_str(r.sheet_kind)).bind(i64::from(r.supplement_no))
        .bind(&r.kvo_code).bind(r.vat_invoice_id.as_ref().map(TaxId::as_str))
        .bind(r.col_11a_advance_sf_line5b.as_deref())
        .bind(r.buyer_party_id.as_ref().map(PartyId::as_str))
        .bind(r.sales_gross.currency.as_str()).bind(r.sales_gross.minor)
        .bind(r.base_22.minor).bind(r.vat_22.minor).bind(r.base_10.minor).bind(r.vat_10.minor)
        .bind(r.base_7.minor).bind(r.vat_7.minor).bind(r.base_5.minor).bind(r.vat_5.minor)
        .bind(r.base_0.minor).bind(r.col_14a_pre2026_base.minor)
        .bind(r.col_17a_pre2026_vat20.minor).bind(r.rnpt_trace_cost.minor)
        .bind(r.source_entry_id.as_str()).bind(&r.allocation_key)
        .bind(r.corrects_row_id.as_ref().map(TaxId::as_str)).bind(r.created_at_ms)
        .execute(&mut *self.conn).await.map_err(db_err)?;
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
            sqlx::query(
                "INSERT INTO public.ru_vat_book_line_rate \
                 (id,org_id,book_kind,sales_book_id,purchase_book_id,vat_rate_code,currency_code,\
                  base_minor,vat_minor,created_at_ms) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(r.id.as_str())
            .bind(r.org_id.as_str())
            .bind(&r.book_kind)
            .bind(s_id)
            .bind(p_id)
            .bind(&r.vat_rate_code)
            .bind(r.vat.currency.as_str())
            .bind(r.base.minor)
            .bind(r.vat.minor)
            .bind(r.created_at_ms)
            .execute(&mut *self.conn)
            .await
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
        upsert_advance(self, r).await
    }

    async fn insert_separate_prop(
        &mut self,
        r: &RuVatSeparatePropRow,
    ) -> Result<(), ProblemDetails> {
        sqlx::query(
            "INSERT INTO public.ru_vat_separate_prop \
             (id,org_id,vat_period,stage_6v_snap_id,currency_code,exp_total_minor,exp_exempt_minor,\
              ratio_exempt_ppm,is_within_5pct_barrier,deductible_share_nano,pool_19_total_minor,\
              vat_deducted_minor,vat_to_cost_minor,adjustment_entry_id,created_at_ms) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
        )
        .bind(r.id.as_str())
        .bind(r.org_id.as_str())
        .bind(&r.vat_period)
        .bind(r.stage_6v_snap_id.as_ref().map(PrefixedUlid::as_str))
        .bind(r.pool_19_total.currency.as_str())
        .bind(r.exp_total.minor)
        .bind(r.exp_exempt.minor)
        .bind(r.ratio_exempt_ppm)
        .bind(r.is_within_5pct_barrier)
        .bind(r.deductible_share_nano)
        .bind(r.pool_19_total.minor)
        .bind(r.vat_deducted.minor)
        .bind(r.vat_to_cost.minor)
        .bind(r.adjustment_entry_id.as_ref().map(|e| e.as_str()))
        .bind(r.created_at_ms)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn load_vat_period_lock(
        &mut self,
        fu: &TaxId,
        p: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails> {
        let st: Option<String> = sqlx::query_scalar(
            "SELECT lock_status FROM public.tax_period_lock \
             WHERE org_id=$1 AND filing_unit_id=$2 AND reporting_period=$3",
        )
        .bind(self.ctx.org_id.as_str())
        .bind(fu.as_str())
        .bind(p)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(match st.as_deref() {
            Some("FILED_LOCKED") => TaxPeriodLockState::FiledLocked,
            _ => TaxPeriodLockState::Open,
        })
    }
}
