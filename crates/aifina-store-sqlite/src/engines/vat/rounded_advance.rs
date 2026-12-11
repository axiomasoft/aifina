//! Register a rounded-zero advance from an admitted capture and its actual cash posting.
use super::{
    codec::map_db_error as db_err,
    dispatch::{rej, require_open_main, write_advance_books},
    dispatch_dto::{CommittedTaxSource, OpenAdvanceVatCommand, RuVatDispatchPort},
    row_codec::SqlRow,
    settlement_pins::{AdvanceEvidence, AdvancePosition, VatSettlementPort},
    sql_repo::{Args, SqlRuVatRepo, VatSqlDriver},
    vat_books_1137_service::vat_period_for_date,
};
use crate::engines::ports::RuVatInvoiceKind;
use aifina_bridges::finbridge::{AppliedReceipt, FactType, ValidatedFact};
use aifina_core::{
    DocumentId, JournalEntryId, PartyId, PrefixedUlid, ProblemDetails, TaxId, TenantCtx,
    apply_rational_rate, canonicalize_jcs_string,
};
use aifina_ledger::adapters::periods::storage::decode_tax_rate;
use aifina_tax::adapters::dispatch::authorize;
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, ProblemDetails>;

/// Transaction-local inputs from authentication, projection and journal sealing.
pub struct RoundedAdvanceCapture<'a> {
    /// Authenticated capture bytes and source identity.
    pub fact: &'a ValidatedFact,
    /// Projector's economic digest, historical rate version and accepted hints.
    pub receipt: &'a AppliedReceipt,
    /// Statutory filing unit selected for the advance.
    pub unit: &'a TaxId,
    /// Exact settlement item, cash group and statutory entry returned by the writer.
    pub item: &'a PrefixedUlid,
    /// Ordinary cash posting group.
    pub group: &'a JournalEntryId,
    /// RSBU entry in the cash group.
    pub entry: &'a JournalEntryId,
}

/// Verified payment document referenced on the ASCHF and subsequent shipment.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentDocument {
    pub(super) document_id: DocumentId,
    pub(super) number: String,
    pub(super) date: aifina_core::BusinessDate,
    pub(super) source_fact_ref: String,
}
impl PaymentDocument {
    pub(super) fn jcs(&self) -> Result<String> {
        canonicalize_jcs_string(&[self]).map_err(db_err)
    }
}

/// Durable register identities returned for a newly opened or previously verified lot.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredAdvance {
    /// Issued ASCHF.
    pub invoice_id: TaxId,
    /// Immutable tax snapshot.
    pub tax_event_id: TaxId,
    /// Sales book source (cash for a rounded-zero capture).
    pub source_entry_id: JournalEntryId,
    /// KVO 02 row.
    pub sales_book_row_id: TaxId,
    /// Received advance balance.
    pub advance_ledger_id: TaxId,
}

pub(super) fn mismatch(detail: &str) -> ProblemDetails {
    rej("aifina.tax.settlement_allocation_mismatch", detail)
}

pub(super) fn single(rows: &[SqlRow]) -> Result<&SqlRow> {
    match rows {
        [one] => Ok(one),
        _ => Err(mismatch("expected one scoped source")),
    }
}

impl<D: VatSqlDriver> SqlRuVatRepo<D> {
    /// Called within the posting writer transaction. All errors roll back with that transaction.
    pub async fn register_rounded_advance(
        &mut self,
        ctx: &TenantCtx,
        cap: &RoundedAdvanceCapture<'_>,
        now: i64,
        standalone: bool,
    ) -> Result<RegisteredAdvance> {
        authorize(ctx, Some("tax.calculation.run"), standalone)?;
        let org = ctx.org_id.as_str();
        let fact = cap.fact.details();
        let reference = &fact.source_fact_ref;
        let gross = fact.ledger_money().map_err(db_err)?;

        if cap.fact.org_id() != &ctx.org_id
            || self.0.org_id() != &ctx.org_id
            || cap.receipt.economic_digest != cap.fact.economic_content_sha256()
            || fact.fact_type != FactType::PaymentCaptured
            || fact.tax_context.taxability_class != "STANDARD_TAXABLE"
            || !fact.tax_context.price_includes_vat
            || gross.minor <= 0
            || fact
                .tax_context
                .vat_rate_code
                .as_ref()
                .is_some_and(|h| !cap.receipt.vat_rule.hint_codes.contains(h))
        {
            return Err(mismatch(
                "capture scope, digest or taxable classification differs",
            ));
        }
        let date = fact.economic_date;
        let mut identity = async |kind, external: Option<&str>| -> Result<String> {
            let args = Args::default()
                .ts(&[
                    ctx.tenant_id.as_str(),
                    org,
                    kind,
                    external.ok_or_else(|| mismatch("missing capture identity"))?,
                ])
                .i(date.to_utc_midnight_ms().map_err(db_err)?)
                .ts(&[cap.fact.external_system()])
                .0;
            single(
                &self
                    .0
                    .fetch_all(include_str!("sql/capture_identity.sql"), args)
                    .await?,
            )?
            .s("internal_id")
        };
        let doc =
            DocumentId::parse(&identity("document", fact.external_legal_doc_id.as_deref()).await?)
                .map_err(db_err)?;
        let party = PartyId::parse(&identity("counterparty", Some(&fact.buyer_party_ref)).await?)
            .map_err(db_err)?;
        let contract = identity("contract", fact.contract_ref.as_deref())
            .await?
            .parse()
            .map_err(db_err)?;
        self.lock_advance_contract(&party, &contract).await?;
        let existing = self
            .0
            .fetch_all(
                include_str!("sql/registered_advance.sql"),
                Args::default().ts(&[org, cap.item.as_str()]).0,
            )
            .await?;
        let src = if existing.is_empty() {
            self.commit_tax_event(cap.unit, &doc, None, &format!("{reference}:tax"), now)
                .await?
        } else {
            CommittedTaxSource::from_event(single(&existing)?)?
        };
        if src.source_doc_id != doc || src.filing_unit_id != *cap.unit {
            return Err(mismatch("registered source differs"));
        }
        let position = self
            .advance_position(
                &src,
                &party,
                &contract,
                AdvanceEvidence::Capture(cap, ctx, now),
            )
            .await?;
        let position = position.ok_or_else(|| mismatch("missing cash pin"))?;
        let AdvancePosition::RoundedCash(_, _, payment) = &position else {
            return Err(mismatch("expected rounded cash pin"));
        };
        let number = payment.number.clone();
        if let Some(r) = existing.first() {
            if r.text("payment_docs")? != payment.jcs()?
                || r.text("number")? != number
                || r.text("rate_code")? != src.vat_rate_code
                || r.text("source_entry_id")? != cap.entry.as_str()
                || r.text("buyer")? != party.as_str()
            {
                return Err(mismatch(
                    "registered invoice differs from authenticated capture",
                ));
            }
            return Ok(RegisteredAdvance {
                invoice_id: TaxId::parse(r.text("invoice")?).map_err(db_err)?,
                tax_event_id: src.tax_event_id,
                source_entry_id: cap.entry.clone(),
                sales_book_row_id: TaxId::parse(r.text("sales")?).map_err(db_err)?,
                advance_ledger_id: TaxId::parse(r.text("ledger")?).map_err(db_err)?,
            });
        }
        require_open_main(self, cap.unit, &vat_period_for_date(date)).await?;
        let pack = self.load_active_ru_pack().await?;
        let cmd = OpenAdvanceVatCommand {
            filing_unit_id: cap.unit.clone(),
            source_doc_id: doc,
            reporting_period: None,
            buyer_party_id: party,
            contract_id: contract,
            open_item_id: Some(cap.item.clone()),
            invoice_kind: RuVatInvoiceKind::AdvanceAschf,
            number,
            orig_vat_invoice_id: None,
            kvo_code: "02".into(),
            allocation_key: Some(reference.clone()),
            ip_ogrnip: None,
            ip_ogrnip_date: None,
        };
        let result =
            write_advance_books(self, &ctx.org_id, cmd, &pack, &src, position, now).await?;
        serde_json::from_value(result).map_err(db_err)
    }
    pub(super) async fn rounded_position(
        &mut self,
        src: &CommittedTaxSource,
        party: &PartyId,
        contract: &PrefixedUlid,
        cap: &RoundedAdvanceCapture<'_>,
        ctx: &TenantCtx,
        now: i64,
    ) -> Result<AdvancePosition> {
        let org = ctx.org_id.as_str();
        let fact = cap.fact.details();
        let reference = &fact.source_fact_ref;
        let gross = fact.ledger_money().map_err(db_err)?;
        let date = fact.economic_date;
        let doc = &src.source_doc_id;
        let pin = &cap.receipt.vat_rule.pinned;
        let debit = match fact.settlement_channel.as_deref() {
            Some("bank_wire") => "51",
            Some("card_acquiring" | "sbp") => "57.03",
            _ => return Err(mismatch("capture has no cash settlement channel")),
        };
        let rows = self
            .0
            .fetch_all(
                include_str!("sql/rounded_cash.sql"),
                Args::default()
                    .ts(&[org, doc.as_str(), party.as_str(), contract.as_str()])
                    .i(gross.minor)
                    .ts(&[gross.currency.as_str(), &date.to_string()])
                    .i(now)
                    .ts(&[reference, cap.group.as_str(), cap.entry.as_str(), debit])
                    .0,
            )
            .await?;
        let cash = single(&rows)?;
        if cash.text("id")? != cap.item.as_str() {
            return Err(mismatch("wrong advance item"));
        }
        if src.economic_date != date
            || src.filing_unit_id != *cap.unit
            || src.gross != gross
            || src.vat.minor != 0
            || src.reporting_vat.minor != 0
            || src.reporting_vat.currency.as_str() != cash.text("functional_currency")?
        {
            return Err(mismatch("committed advance valuations differ"));
        }
        let rows = self
            .0
            .fetch_all(
                include_str!("sql/rounded_rule.sql"),
                Args::default()
                    .ts(&[
                        org,
                        ctx.tenant_id.as_str(),
                        src.tax_event_id.as_str(),
                        pin.rule_version_id.as_str(),
                    ])
                    .i(now)
                    .0,
            )
            .await?;
        let r = single(&rows)?;
        let dated = decode_tax_rate(
            Some((
                pin.rule_version_id.to_string(),
                r.i("rate_num")?,
                r.i("rate_den")?,
                r.s("rounding_mode")?,
                r.s("content_sha256")?,
                r.s("rule_key")?,
                r.s("since")?,
                r.os("until")?,
            )),
            r.text("tax_code")?,
            date,
        )?;
        if dated != *pin
            || cash.i("vat_rate_num")? != pin.rate.num()
            || cash.i("vat_rate_den")? != pin.rate.den()
            || cash.text("vat_rounding_mode")? != r.text("rounding_mode")?
            || cash
                .os("vat_rate_code")?
                .is_some_and(|c| c != src.vat_rate_code)
            || apply_rational_rate(gross.minor, pin.rate, pin.rounding).map_err(db_err)? != 0
            || apply_rational_rate(cash.i("reporting_gross")?, pin.rate, pin.rounding)
                .map_err(db_err)?
                != 0
        {
            return Err(mismatch("historical rate or item rounding differs"));
        }
        src.verify_rounded_quote(r, pin, cash.i("reporting_gross")?)?;
        let number = cash.s("number")?;
        Ok(AdvancePosition::RoundedCash(
            cap.item.clone(),
            cap.entry.clone(),
            PaymentDocument {
                document_id: doc.clone(),
                number,
                date,
                source_fact_ref: reference.clone(),
            },
        ))
    }
}
