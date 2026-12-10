//! Independent shipment and clearing facts reference the same immutable shipment invoice.
use super::{
    settlement::{Advance, PaymentLink, contract, document},
    *,
};
use aifina_bridges::finbridge::PostingPlan;
use aifina_core::{JournalEntryId, Money, TaxId, canonicalize_jcs_string};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use aifina_pack_ru_connector::{
    ports::*,
    vat::{
        advance_vat_76_coordinator::{build_col_7a_shipment_ref, build_line_5b_and_col_11a},
        dispatch_dto::RuVatDispatchPort,
        row_codec::SqlParam,
        settlement_pins::VatSettlementPort,
        sql_repo::{SqlRuVatRepo, VatSqlDriver},
    },
};

pub(super) enum BookOperation<'a> {
    Shipment {
        unit: &'a TaxId,
        number: &'a str,
        payments: &'a [PaymentLink],
        obligation: &'a JournalEntryId,
    },
    Credit {
        unit: &'a TaxId,
        shipment: &'a TaxId,
        number: &'a str,
        date: aifina_core::BusinessDate,
    },
    Change {
        advance: &'a Advance,
        shipment: Option<&'a TaxId>,
        batch: &'a PrefixedUlid,
        leg: &'a PrefixedUlid,
        restore: bool,
    },
}

/// Register inputs resolved under the contract lock in the caller's transaction.
pub struct SettlementRegister<'a> {
    pub(super) shipment_event: Option<TaxId>,
    pub(super) op: BookOperation<'a>,
    pub(super) plan: &'a PostingPlan,
    pub(super) gross: Money,
    pub(super) entry: &'a JournalEntryId,
}
impl SettlementRegister<'_> {
    /// Stable key shared by both database drivers.
    pub fn reference(&self) -> &str {
        &self.plan.source_fact_ref
    }
    /// Post only the book effects of the current signed fact, using its verified sealed journal.
    pub async fn write(&self, driver: impl VatSqlDriver, ctx: &TenantCtx, now: i64) -> Result<()> {
        let p = self.plan;
        let book = p
            .vat_entry
            .as_ref()
            .ok_or_else(|| invalid("missing VAT plan"))?;

        let unit = match &self.op {
            BookOperation::Shipment { unit, .. } | BookOperation::Credit { unit, .. } => unit,
            BookOperation::Change { advance, .. } => &advance.unit,
        };
        let mut repo = SqlRuVatRepo(super::advance_register::PostedDriver {
            inner: driver,
            unit,
            document: document(p)?,
            reference: self.reference(),
            event: self.shipment_event.as_ref(),
            now,
        });
        repo.0.lock_tax_unit(unit).await?;
        if repo.load_vat_period_lock(unit, &book.quarter).await? == TaxPeriodLockState::FiledLocked
        {
            return Err(ProblemDetails::from_code(
                "aifina.tax.period_locked",
                "settlement VAT period filed",
            )
            .with_status(409));
        }
        let rows=repo.0.fetch_all("SELECT pack_data_jcs,manifest_jcs FROM tax_pack_install WHERE tenant_id=$1 AND org_id=$2 AND content_sha256=$3 AND activated_at_ms<=$4 AND status IN ('ACTIVE','SUPERSEDED')",vec![SqlParam::Text(ctx.tenant_id.to_string()),SqlParam::Text(ctx.org_id.to_string()),SqlParam::Text(p.vat_rule.pinned.pack_sha256.clone()),SqlParam::Int(now)]).await?;
        let [installed] = rows.as_slice() else {
            return Err(invalid("missing signed statutory configuration"));
        };
        let pack = RuVatPackConfig::from_installed_pack_data(
            &installed.s("pack_data_jcs")?,
            &installed.s("manifest_jcs")?,
        )?;
        pack.require_kvo(book.kvo)?;
        match self.op {
            BookOperation::Credit {
                unit,
                shipment,
                number,
                date,
            } => self.ukd(&mut repo, unit, shipment, number, date, now).await,
            BookOperation::Shipment {
                unit,
                number,
                payments,
                obligation,
            } => {
                let doc = document(p)?;
                let src = repo
                    .commit_tax_event(unit, doc, None, &format!("{}:tax", self.reference()), now)
                    .await?;
                let pin = &p.vat_rule.pinned;
                let rows=repo.0.fetch_all("SELECT context_snapshot_jcs,pack_sha256,rule_snapshot_hash FROM tax_event WHERE tenant_id=$1 AND org_id=$2 AND id=$3 AND event_status='COMMITTED' AND taxability_reason='TAXABLE'",
                    [ctx.tenant_id.as_str(),ctx.org_id.as_str(),src.tax_event_id.as_str()].map(|s|SqlParam::Text(s.into())).into()).await?;
                let [r] = rows.as_slice() else {
                    return Err(invalid("missing committed shipment assessment"));
                };
                use aifina_tax::domain::{
                    entry_kind::EntryKind,
                    quote::{Quote, Rule},
                };
                let (input, _, terms, quote): (
                    aifina_tax::adapters::records::TaxContext,
                    serde::de::IgnoredAny,
                    BTreeMap<TaxId, Rule>,
                    Quote,
                ) = serde_json::from_str(&r.s("context_snapshot_jcs")?).map_err(invalid)?;
                let signed =
                    serde_json::from_str(&installed.s("pack_data_jcs")?).map_err(invalid)?;
                let (leg, rule) = super::signed_quote::matched_rule(
                    &signed,
                    p.posting_date,
                    &terms,
                    &quote,
                    &r.s("rule_snapshot_hash")?,
                )?;
                let installed_rules = repo
                    .0
                    .fetch_all(
                        include_str!("../../../sql/finbridge/shipment_quote_rule.sql"),
                        [
                            ctx.tenant_id.as_str(),
                            ctx.org_id.as_str(),
                            src.tax_event_id.as_str(),
                            &rule.rule_code,
                        ]
                        .map(|s| SqlParam::Text(s.into()))
                        .into(),
                    )
                    .await?;
                let [output] = installed_rules.as_slice() else {
                    return Err(invalid("missing or ambiguous dated shipment rule"));
                };
                let gross_rule = terms
                    .get(&TaxId::parse(pin.rule_version_id.as_str()).map_err(invalid)?)
                    .ok_or_else(|| invalid("missing committed gross VAT terms"))?;
                if output.s("id")? != leg.rule_id.as_str()
                    || input.filing_unit_id != *unit
                    || input.source_doc_id != *doc
                    || gross_rule.entry_kind != EntryKind::TaxAdvance
                    || (
                        gross_rule.rate_num,
                        gross_rule.rate_den,
                        gross_rule.rounding_mode,
                    ) != (pin.rate.num(), pin.rate.den(), pin.rounding)
                    || r.s("pack_sha256")? != pin.pack_sha256
                    || rule.rounding_mode != pin.rounding
                    || rule.rate_den != 100
                    || rule.rate_num <= 0
                    || rule.rate_num != gross_rule.rate_num
                    || rule.rate_num.checked_add(rule.rate_den) != Some(gross_rule.rate_den)
                    || rule.entry_kind != EntryKind::TaxOutput
                    || leg.entry_kind != EntryKind::TaxOutput
                    || quote.basis.amount != src.net
                    || quote.basis.reporting_amount != src.net
                    || leg.base != src.net
                    || leg.reporting_base != src.net
                    || leg.tax != book.amount
                    || leg.reporting_tax != book.amount
                    || src.filing_unit_id != *unit
                    || src.source_doc_id != *doc
                    || src.economic_date != p.posting_date
                    || src.gross != self.gross
                    || src.vat != book.amount
                    || src.reporting_vat != book.amount
                {
                    return Err(invalid("shipment source differs from dated posting terms"));
                }
                if src.vat.minor == 0
                    && obligation_entry(&mut repo, &src, p, now).await? != *obligation
                {
                    return Err(invalid("wrong sealed shipment obligation"));
                }
                let refs = payments
                    .iter()
                    .map(|l| AdvanceSfLink {
                        advance_sf_no: l.number.clone(),
                        advance_sf_date: l.date,
                    })
                    .collect::<Vec<_>>();
                let (line, col) = build_line_5b_and_col_11a(&refs)?;
                let invoice = RuVatInvoice {
                    id: TaxId::generate(),
                    org_id: ctx.org_id.clone(),
                    tax_event_id: src.tax_event_id,
                    direction: RuVatInvoiceDirection::Issued,
                    invoice_kind: RuVatInvoiceKind::ShipmentUpd1,
                    number: number.into(),
                    invoice_date: p.posting_date,
                    correction_no: 0,
                    correction_date: None,
                    orig_vat_invoice_id: None,
                    tax_point_date_override: None,
                    counterparty_id: p.dimensions.buyer.clone(),
                    ip_ogrnip: None,
                    ip_ogrnip_date: None,
                    line_5_payment_docs_jcs: canonicalize_jcs_string(&payments).map_err(invalid)?,
                    line_5a_shipping_docs_jcs: canonicalize_jcs_string(&[
                        serde_json::json!({"documentId":doc,"number":number,"date":p.posting_date}),
                    ])
                    .map_err(invalid)?,
                    line_5b_advance_sf_jcs: line,
                    net: src.net,
                    vat: src.vat,
                    gross: src.gross,
                    no_partial_split: false,
                    created_at_ms: now,
                };
                repo.insert_invoice(&invoice).await?;
                self.sales(&mut repo, unit, &invoice.id, &src.vat_rate_code, col, now)
                    .await
            }
            BookOperation::Change {
                advance,
                shipment,
                batch,
                leg,
                restore,
            } => {
                let id = &advance.payment.advance_invoice_id;
                let kind = RuVatAdvanceLedgerKind::Received76Av;
                let (inv, src) = repo
                    .load_invoice_with_meta(id)
                    .await?
                    .ok_or_else(|| invalid("missing advance invoice"))?;
                if src.filing_unit_id != advance.unit
                    || inv.counterparty_id != p.dimensions.buyer
                    || inv.invoice_kind != RuVatInvoiceKind::AdvanceAschf
                {
                    return Err(invalid("invalid advance for settlement"));
                }
                let mut col = None;
                if let Some(shipment) = shipment {
                    let (inv, ship) = repo
                        .load_invoice_with_meta(shipment)
                        .await?
                        .ok_or_else(|| invalid("missing issued shipment"))?;
                    if inv.invoice_kind != RuVatInvoiceKind::ShipmentUpd1
                        || ship.source_doc_id != *document(p)?
                        || ship.filing_unit_id != advance.unit
                    {
                        return Err(invalid("wrong shipment"));
                    }
                    if src.vat.minor == 0 {
                        verify_gross(&mut repo, advance, batch, leg, &ship, p, self.gross, now)
                            .await?;
                    } else if book.amount.minor > 0 {
                        let proof = repo
                            .pinned_settlement(
                                batch,
                                &advance.item,
                                &p.dimensions.buyer,
                                contract(p)?,
                                document(p)?,
                            )
                            .await?;
                        if proof.leg_id != *leg
                            || proof.entry_id != *self.entry
                            || proof.advance_vat != book.amount
                            || proof.functional_vat != book.amount
                            || proof.gross != self.gross
                            || proof.functional_gross != self.gross
                        {
                            return Err(invalid("deduction differs from actual settlement"));
                        }
                    }
                    col = Some(build_col_7a_shipment_ref(&inv.number, inv.invoice_date));
                }
                if book.amount.minor == 0 {
                    return Ok(());
                }
                if restore {
                    let args = vec![
                        SqlParam::Text(ctx.org_id.to_string()),
                        SqlParam::Text(advance.item.to_string()),
                        SqlParam::Text(id.to_string()),
                        SqlParam::Int(book.amount.minor),
                        SqlParam::Int(now),
                    ];
                    if repo.0.exec("UPDATE ru_vat_advance_ledger SET open_vat_minor=open_vat_minor+$4,updated_at_ms=$5 WHERE org_id=$1 AND open_item_id=$2 AND vat_invoice_id=$3 AND ledger_kind='RECEIVED_76AV' AND orig_vat_minor-open_vat_minor >= $4",args).await?!=1{return Err(invalid("stale advance restoration"))}
                    return self
                        .sales(&mut repo, unit, id, &src.vat_rate_code, None, now)
                        .await;
                }
                repo.clear_advance_ledger(kind, id, &p.dimensions.buyer, book.amount, now)
                    .await?;
                let purchase = RuVatPurchaseBookRow {
                    id: TaxId::generate(),
                    org_id: ctx.org_id.clone(),
                    filing_unit_id: advance.unit.clone(),
                    vat_period: book.quarter.clone(),
                    sheet_kind: RuVatSheetKind::Main,
                    supplement_no: 0,
                    kvo_code: book.kvo.into(),
                    vat_invoice_id: id.clone(),
                    col_7a_shipment_sf_ref: col,
                    seller_party_id: p.dimensions.buyer.clone(),
                    accepted_on_date: p.posting_date,
                    purchase_gross: self.gross,
                    deductible_vat: book.amount,
                    rnpt_trace_jcs: "[]".into(),
                    source_entry_id: self.entry.clone(),
                    allocation_key: leg.to_string(),
                    corrects_row_id: None,
                    created_at_ms: now,
                };
                repo.insert_purchase_book_row(&purchase).await?;
                repo.insert_book_line_rates(&[self.rate(
                    "PURCHASE",
                    &purchase.id,
                    &src.vat_rate_code,
                    book.amount,
                    now,
                )?])
                .await?;
                repo.record_settlement_deduction(leg, &purchase.id).await
            }
        }
    }

    pub(super) fn rate(
        &self,
        kind: &str,
        row: &TaxId,
        rate: &str,
        vat: Money,
        now: i64,
    ) -> Result<RuVatBookLineRate> {
        Ok(RuVatBookLineRate {
            id: TaxId::generate(),
            org_id: self.plan.scope.org_id.clone(),
            book_kind: kind.into(),
            book_row_id: row.clone(),
            vat_rate_code: rate.into(),
            base: self.gross.checked_sub(vat).map_err(invalid)?,
            vat,
            created_at_ms: now,
        })
    }
    async fn sales(
        &self,
        repo: &mut impl RuVatDispatchPort,
        unit: &TaxId,
        invoice: &TaxId,
        rate: &str,
        col: Option<String>,
        now: i64,
    ) -> Result<()> {
        let p = self.plan;
        let book = p
            .vat_entry
            .as_ref()
            .ok_or_else(|| invalid("missing sales plan"))?;
        let z = Money::zero(self.gross.currency);
        let mut row = RuVatSalesBookRow {
            id: TaxId::generate(),
            org_id: p.scope.org_id.clone(),
            filing_unit_id: unit.clone(),
            vat_period: book.quarter.clone(),
            sheet_kind: RuVatSheetKind::Main,
            supplement_no: 0,
            kvo_code: book.kvo.into(),
            vat_invoice_id: Some(invoice.clone()),
            col_11a_advance_sf_line5b: col,
            buyer_party_id: Some(p.dimensions.buyer.clone()),
            sales_gross: self.gross,
            base_22: z,
            vat_22: z,
            base_10: z,
            vat_10: z,
            base_7: z,
            vat_7: z,
            base_5: z,
            vat_5: z,
            base_0: z,
            col_14a_pre2026_base: z,
            col_17a_pre2026_vat20: z,
            rnpt_trace_cost: z,
            source_entry_id: self.entry.clone(),
            allocation_key: self.reference().into(),
            corrects_row_id: None,
            created_at_ms: now,
        };
        let detail = self.rate("SALES", &row.id, rate, book.amount, now)?;
        let (base, vat) = match rate.split('/').next() {
            Some("22") => (&mut row.base_22, &mut row.vat_22),
            Some("10") => (&mut row.base_10, &mut row.vat_10),
            Some("7") => (&mut row.base_7, &mut row.vat_7),
            Some("5") => (&mut row.base_5, &mut row.vat_5),
            Some("20") => (
                &mut row.col_14a_pre2026_base,
                &mut row.col_17a_pre2026_vat20,
            ),
            _ => return Err(invalid("unsupported taxable sales rate")),
        };
        *base = detail.base;
        *vat = detail.vat;
        repo.insert_sales_book_row(&row).await?;
        repo.insert_book_line_rates(&[detail]).await
    }
}

use aifina_pack_ru_connector::vat::dispatch_dto::CommittedTaxSource;
async fn obligation_entry(
    repo: &mut impl RuVatDispatchPort,
    src: &CommittedTaxSource,
    p: &PostingPlan,
    now: i64,
) -> Result<JournalEntryId> {
    Ok(repo
        .shipment_obligation(src, (&p.dimensions.buyer, contract(p)?), now)
        .await?
        .0)
}
#[expect(
    clippy::too_many_arguments,
    reason = "proof compares the independently resolved lot, batch, leg and shipment"
)]
async fn verify_gross(
    repo: &mut impl RuVatDispatchPort,
    advance: &Advance,
    batch: &PrefixedUlid,
    leg: &PrefixedUlid,
    ship: &CommittedTaxSource,
    p: &PostingPlan,
    gross: Money,
    now: i64,
) -> Result<()> {
    let proof = repo
        .gross_allocation(
            batch,
            &advance.item,
            &advance.payment.advance_invoice_id,
            (&p.dimensions.buyer, contract(p)?),
            ship,
            now,
        )
        .await?;
    let link = serde_json::to_value(proof).map_err(invalid)?;
    if link["settlementLegId"] != leg.as_str()
        || link["gross"] != serde_json::json!(gross)
        || p.vat_entry.as_ref().is_none_or(|v| v.amount.minor != 0)
    {
        return Err(invalid(
            "gross-only settlement proof differs from posted leg",
        ));
    }
    repo.verify_batch_credits(batch, &[leg.clone()].into())
        .await
}
