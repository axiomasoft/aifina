//! Provenance and locked settlement positions for individually admitted facts.
use super::{
    service::{Service, SignedDelivery},
    *,
};
use aifina_bridges::finbridge::*;
use aifina_core::{BusinessDate, DocumentId, JournalEntryId, Money, TaxId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PaymentLink {
    pub document_id: DocumentId,
    pub number: String,
    pub date: BusinessDate,
    pub source_fact_ref: String,
    pub advance_invoice_id: TaxId,
    pub gross: Money,
}

pub(super) struct Advance {
    pub source_entry: JournalEntryId,
    pub item: PrefixedUlid,
    pub unit: TaxId,
    pub payment: PaymentLink,
}

pub(super) enum Settlement {
    Credit(super::credit::CreditSource),
    Other,
    Invoice {
        unit: TaxId,
        number: String,
        payments: Vec<PaymentLink>,
    },
    Allocation {
        advance: Advance,
        shipment: TaxId,
        debt: String,
    },
    Refund {
        advance: Advance,
    },
    Reversal {
        advance: Advance,
        debt: String,
        batch: String,
        entry: JournalEntryId,
    },
}
impl Settlement {
    pub(super) fn original_entry(&self) -> Option<&JournalEntryId> {
        if let Self::Reversal { entry, .. } = self {
            Some(entry)
        } else {
            None
        }
    }
}
pub(super) fn contract(p: &PostingPlan) -> Result<&PrefixedUlid> {
    p.dimensions
        .contract
        .as_ref()
        .ok_or_else(|| invalid("missing settlement contract"))
}
pub(super) fn document(p: &PostingPlan) -> Result<&DocumentId> {
    p.dimensions
        .legal_document
        .as_ref()
        .ok_or_else(|| invalid("missing settlement document"))
}
pub(super) fn unique(mut rows: Vec<Row>, what: &str) -> Result<Row> {
    if rows.len() != 1 {
        return Err(invalid(format!("missing or ambiguous {what}")));
    }
    Ok(rows.remove(0))
}

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn advance(
        &mut self,
        p: &PostingPlan,
        reference: Option<&str>,
        hint: Option<&SettledAdvance>,
        gross: Money,
        source: &Service,
    ) -> Result<Advance> {
        let row = unique(
            self.rows(
                include_str!("../../../sql/finbridge/settlement_advance.sql"),
                [
                    reference.unwrap_or("").into(),
                    hint.map_or("", |h| h.doc_no.as_str()).into(),
                    hint.map(|h| h.doc_date.to_string())
                        .unwrap_or_default()
                        .into(),
                    p.dimensions.buyer.as_str().into(),
                    contract(p)?.as_str().into(),
                    gross.currency.as_str().into(),
                ],
            )
            .await?,
            "original scoped advance",
        )?;
        let reference = &row["source_fact_ref"];
        let proof: SignedDelivery =
            serde_json::from_str(&row["signature_evidence_jcs"]).map_err(invalid)?;
        let delivery = proof
            .admit_indexed(&source.source)
            .map_err(service::admission_error)?;
        let DeliveryRecord::Known(fact) = delivery.record() else {
            return Err(invalid("invalid capture evidence"));
        };
        let receipt = self
            .receipt(reference)
            .await?
            .ok_or_else(|| invalid("missing capture receipt"))?;
        if fact.details().economic_date > p.posting_date
            || fact.details().source_fact_ref != *reference
            || fact.details().fact_type != FactType::PaymentCaptured
        {
            return Err(invalid("original fact does not identify this capture"));
        }
        let registered = self.verify_capture(fact, &receipt).await?;
        let balance = self
            .lot_balance(BalanceKind::Lot, reference)
            .await?
            .ok_or_else(|| invalid("missing advance residual"))?;
        if registered.invoice_id.as_str() != row["invoice"]
            || balance.gross.minor.to_string() != row["gross"]
            || balance.vat.minor.to_string() != row["vat"]
            || balance.gross.currency != gross.currency
        {
            return Err(invalid(
                "original position differs from its capture residual",
            ));
        }
        Ok(Advance {
            source_entry: JournalEntryId::parse(&row["entry"]).map_err(invalid)?,
            item: row["item"].parse().map_err(invalid)?,
            unit: TaxId::parse(&row["unit"]).map_err(invalid)?,
            payment: PaymentLink {
                document_id: DocumentId::parse(&row["document"]).map_err(invalid)?,
                number: row["number"].clone(),
                date: BusinessDate::parse(&row["day"]).map_err(invalid)?,
                source_fact_ref: reference.clone(),
                advance_invoice_id: registered.invoice_id,
                gross,
            },
        })
    }

    pub(super) async fn prepare_settlement(
        &mut self,
        ctx: &TenantCtx,
        f: &ValidatedFact,
        p: &mut PostingPlan,
        source: &Service,
        now: i64,
    ) -> Result<Settlement> {
        let d = f.details();
        let gross = d.ledger_money().map_err(invalid)?;
        use FactType::*;
        let ability = match d.fact_type {
            CreditNoteIssued => {
                return self
                    .prepare_credit(ctx, f, p, now)
                    .await
                    .map(Settlement::Credit);
            }
            AllocationReversed => "settlement.batch.unallocate",
            InvoiceIssued => "settlement.invoice.post",
            AllocationApplied | RefundSucceeded => "settlement.payment.post",
            PaymentCaptured | WriteOffRecorded | ExposureOverRefund | ExposureOverCapture
            | ExposureDiscrepancy => return Ok(Settlement::Other),
        };
        for ability in [
            aifina_ledger::adapters::settlement::ability(ability),
            aifina_pack_ru_connector::vat::dispatch::command_ability("ru.vat.sales_book.record"),
        ] {
            aifina_tax::adapters::dispatch::authorize(ctx, ability, D::STANDALONE)?;
        }
        if d.fact_type == InvoiceIssued {
            let unit = unique(
                self.rows(
                    include_str!("../../../sql/finbridge/capture_unit.sql"),
                    [
                        document(p)?.as_str().into(),
                        p.vat_rule.pinned.rule_version_id.as_str().into(),
                        now.into(),
                    ],
                )
                .await?,
                "shipment filing unit",
            )?;
            let mut payments = BTreeMap::new();
            let mut total = Money::zero(gross.currency);
            for h in &p.settled_advances {
                let amount = Money::new(h.settled_gross_minor, gross.currency).map_err(invalid)?;
                let a = self
                    .advance(p, h.source_fact_ref.as_deref(), Some(h), amount, source)
                    .await?;
                let available = self
                    .lot_balance(BalanceKind::Lot, &a.payment.source_fact_ref)
                    .await?
                    .ok_or_else(|| invalid("missing invoice advance"))?;
                if amount.minor <= 0
                    || amount.minor > available.gross.minor
                    || a.unit.as_str() != unit["unit"]
                    || payments
                        .insert(a.payment.source_fact_ref.clone(), a.payment)
                        .is_some()
                {
                    return Err(invalid("invalid advance on shipment"));
                }
                total = total.checked_add(amount).map_err(invalid)?;
            }
            if total.minor > gross.minor
                || d.advance_payment_refs
                    .iter()
                    .any(|r| !payments.contains_key(r))
            {
                return Err(invalid("inconsistent signed shipment advances"));
            }
            return Ok(Settlement::Invoice {
                unit: TaxId::parse(&unit["unit"]).map_err(invalid)?,
                number: unit["number"].clone(),
                payments: payments.into_values().collect(),
            });
        }
        let change = p
            .lot
            .as_ref()
            .ok_or_else(|| invalid("missing settlement delta"))?;
        let advance = self
            .advance(p, Some(&change.payment_ref), None, gross, source)
            .await?;
        if d.advance_payment_refs
            .iter()
            .any(|r| r != &change.payment_ref)
        {
            return Err(invalid("allocation must identify its payment leg"));
        }
        if d.fact_type == RefundSucceeded {
            return Ok(Settlement::Refund { advance });
        }
        if d.fact_type == AllocationReversed {
            let row = unique(
                self.rows(
                    include_str!("../../../sql/finbridge/settlement_original_allocation.sql"),
                    [
                        d.original_fact_ref.as_deref().unwrap_or("").into(),
                        advance.item.as_str().into(),
                        gross.minor.into(),
                        change.vat.minor.into(),
                        p.posting_date.to_string().into(),
                    ],
                )
                .await?,
                "unreversed allocation",
            )?;
            let doc = DocumentId::parse(&row["document"]).map_err(invalid)?;
            if p.dimensions
                .legal_document
                .as_ref()
                .is_some_and(|id| id != &doc)
            {
                return Err(invalid("reversal document differs from allocation"));
            }
            p.dimensions.legal_document = Some(doc);
            return Ok(Settlement::Reversal {
                advance,
                debt: row["debt"].clone(),
                batch: row["batch"].clone(),
                entry: JournalEntryId::parse(&row["entry"]).map_err(invalid)?,
            });
        }
        let parent = d
            .original_fact_ref
            .as_deref()
            .filter(|r| r != &change.payment_ref);
        if parent.is_none() && p.dimensions.legal_document.is_none() {
            return Err(invalid("missing shipment identity"));
        }
        let row = unique(
            self.rows(
                include_str!("../../../sql/finbridge/settlement_shipment.sql"),
                [
                    parent.unwrap_or("").into(),
                    p.dimensions
                        .legal_document
                        .as_ref()
                        .map_or("", DocumentId::as_str)
                        .into(),
                    p.dimensions.buyer.as_str().into(),
                    contract(p)?.as_str().into(),
                    gross.currency.as_str().into(),
                    gross.minor.into(),
                ],
            )
            .await?,
            "shipment obligation",
        )?;
        let payments: Vec<PaymentLink> = serde_json::from_str(&row["payments"]).map_err(invalid)?;
        let used = unique(
            self.rows(
                include_str!("../../../sql/finbridge/advance_allocated_to_shipment.sql"),
                [advance.item.as_str().into(), row["item"].as_str().into()],
            )
            .await?,
            "shipment consumption",
        )?;
        let total = gross
            .checked_add(
                Money::new(used["used"].parse().map_err(invalid)?, gross.currency)
                    .map_err(invalid)?,
            )
            .map_err(invalid)?;
        if BusinessDate::parse(&row["day"]).map_err(invalid)? > p.posting_date
            || advance.unit.as_str() != row["unit"]
            || !payments.iter().any(|l| {
                l.advance_invoice_id == advance.payment.advance_invoice_id
                    && l.source_fact_ref == change.payment_ref
                    && l.gross.currency == gross.currency
                    && total.minor <= l.gross.minor
            })
        {
            return Err(invalid("shipment does not cover this advance and gross"));
        }
        p.dimensions.legal_document = Some(DocumentId::parse(&row["document"]).map_err(invalid)?);
        Ok(Settlement::Allocation {
            advance,
            debt: row["item"].clone(),
            shipment: TaxId::parse(&row["invoice"]).map_err(invalid)?,
        })
    }
}
