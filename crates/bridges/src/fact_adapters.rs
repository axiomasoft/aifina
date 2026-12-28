//! Thin Layer-1 adapters projecting external vertical profiles (`airesto`, `flexcrm`,
//! `finbridge`/`billium`, `sibling::attendance`, `construction`, `procurement`) onto
//! canonical `erp_sdk_integrations::facts` envelopes (`urn:axioma:fact:*@v1`).

use erp_sdk_integrations::facts::{
    BillingCaptureAdmittedFact, CanonicalFactEnvelope, CanonicalFactPayload,
    CrmDealMilestoneReachedFact, ExternalIdentityRef, HrAttendanceApprovedFact,
    InventoryConsumptionCommittedFact, InventoryConsumptionLine, OperationalShiftClosedFact,
};
use aifina_core::{
    BusinessDate, DocumentId, OrgId, PrefixedUlid, ProblemDetails, WireMoney, jcs_sha256_hex,
};

use crate::{
    airesto::kitchen::Consumption,
    construction::KsPackageEnvelope,
    finbridge::ValidatedFact,
    shift_close::Shift,
    sibling::attendance::{AttendanceBatch, Mode},
};

fn invalid_adapter(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

/// Projects an operational [`Shift`] part onto `urn:axioma:fact:operational.shift.closed@v1`.
pub fn shift_to_canonical_fact(
    shift: &Shift,
    org_id: OrgId,
    direction_id: Option<PrefixedUlid>,
    fact_id: PrefixedUlid,
    economic_date: BusinessDate,
    closed_at_utc_ms: i64,
) -> Result<CanonicalFactEnvelope, ProblemDetails> {
    let receipts = shift
        .parts
        .get(&economic_date)
        .ok_or_else(|| invalid_adapter("economic_date not present in shift parts"))?;

    let (mut gross, mut refunds, mut cash, mut card, mut instant) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64);
    for r in receipts {
        for s in r.sales {
            gross = gross
                .checked_add(s)
                .ok_or_else(|| invalid_adapter("shift gross overflow"))?;
        }
        for rf in &r.refunds {
            refunds = refunds
                .checked_add(rf.gross_minor)
                .ok_or_else(|| invalid_adapter("shift refund overflow"))?;
        }
        cash = cash
            .checked_add(r.net[0])
            .ok_or_else(|| invalid_adapter("shift cash overflow"))?;
        card = card
            .checked_add(r.net[1])
            .ok_or_else(|| invalid_adapter("shift card overflow"))?;
        instant = instant
            .checked_add(r.net[2])
            .ok_or_else(|| invalid_adapter("shift instant pay overflow"))?;
    }

    let ccy = shift.currency;
    let payload = CanonicalFactPayload::OperationalShiftClosed(OperationalShiftClosedFact {
        shift_id: shift.id.clone(),
        register_code: format!(
            "{}:{}:{}",
            shift.register.0, shift.register.1, shift.register.2
        ),
        economic_date,
        closed_at_utc_ms,
        gross_sales: WireMoney::new(gross, ccy),
        refunds_total: WireMoney::new(refunds, ccy),
        net_cash: WireMoney::new(cash, ccy),
        net_card: WireMoney::new(card, ccy),
        net_instant_pay: WireMoney::new(instant, ccy),
        source_digest_sha256: shift.digest.clone(),
    });
    CanonicalFactEnvelope::new(
        fact_id,
        org_id,
        "pos_shift_adapter",
        shift.id.as_str(),
        closed_at_utc_ms,
        payload,
    )?
    .with_direction(direction_id)
    .with_external_link(Some(ExternalIdentityRef {
        external_system: "POS_SHIFT".into(),
        external_id: shift.id.as_str().to_owned(),
    }))
}

/// Projects natural-quantity kitchen/warehouse [`Consumption`] onto
/// `urn:axioma:fact:inventory.consumption.committed@v1`.
pub fn consumption_to_canonical_fact(
    doc: &Consumption,
    org_id: OrgId,
    direction_id: Option<PrefixedUlid>,
    fact_id: PrefixedUlid,
    committed_on: BusinessDate,
    occurred_at_utc_ms: i64,
) -> Result<CanonicalFactEnvelope, ProblemDetails> {
    let lines = doc
        .lines
        .iter()
        .map(|l| InventoryConsumptionLine {
            item_id: l.item_id.clone(),
            qty_micro: l.qty_micro,
        })
        .collect();
    let payload =
        CanonicalFactPayload::InventoryConsumptionCommitted(InventoryConsumptionCommittedFact {
            warehouse_id: doc.warehouse_id.clone(),
            original_doc_ref: doc.original_doc_ref.clone(),
            committed_on,
            lines,
        });
    Ok(CanonicalFactEnvelope::new(
        fact_id,
        org_id,
        "inventory_consumption_adapter",
        doc.original_doc_ref.as_str(),
        occurred_at_utc_ms,
        payload,
    )?
    .with_direction(direction_id))
}

/// Projects a validated external billing/subledger [`ValidatedFact`] onto
/// `urn:axioma:fact:billing.capture.admitted@v1`.
pub fn billing_capture_to_canonical_fact(
    external_system: &str,
    fact: &ValidatedFact,
    org_id: OrgId,
    fact_id: PrefixedUlid,
    occurred_at_utc_ms: i64,
) -> Result<CanonicalFactEnvelope, ProblemDetails> {
    let d = fact.details();
    let payload = CanonicalFactPayload::BillingCaptureAdmitted(BillingCaptureAdmittedFact {
        external_system: external_system.to_owned(),
        capture_ref: d.source_fact_ref.clone(),
        cursor_seq: d.cursor_seq,
        economic_date: d.economic_date,
        gross_amount: d.money,
        tax_amount: None,
        source_digest_sha256: d.digest.clone(),
    });
    CanonicalFactEnvelope::new(
        fact_id,
        org_id,
        "billing_feed_adapter",
        d.aggregate_ref.as_str(),
        occurred_at_utc_ms,
        payload,
    )?
    .with_external_link(Some(ExternalIdentityRef {
        external_system: external_system.to_owned(),
        external_id: d.source_fact_ref.clone(),
    }))
}

/// Context required to project an approved attendance batch onto `hr.attendance.approved@v1`.
#[derive(Debug, Clone, Copy)]
pub struct AttendanceFactContext<'a> {
    /// Provisioned external system namespace.
    pub external_system: &'a str,
    /// Source batch identifier.
    pub batch_id: &'a str,
    /// SHA-256 hex digest of the original signed envelope.
    pub source_digest_sha256: &'a str,
    /// Occurrence timestamp (`Unix epoch milliseconds`).
    pub occurred_at_utc_ms: i64,
}

/// Projects an approved [`AttendanceBatch`] onto `urn:axioma:fact:hr.attendance.approved@v1`.
pub fn attendance_to_canonical_fact(
    batch: &AttendanceBatch,
    ctx: &AttendanceFactContext<'_>,
    org_id: OrgId,
    fact_id: PrefixedUlid,
) -> Result<CanonicalFactEnvelope, ProblemDetails> {
    let mode = match batch.payload {
        crate::sibling::attendance::Payload::Summary(_) => Mode::SummaryGlPostings,
        crate::sibling::attendance::Payload::Timesheet(_) => Mode::RawTimesheetT13,
    };
    let mode_tag = match mode {
        Mode::SummaryGlPostings => "SUMMARY_GL_POSTINGS",
        Mode::RawTimesheetT13 => "RAW_TIMESHEET_T13",
    };
    let payload = CanonicalFactPayload::HrAttendanceApproved(HrAttendanceApprovedFact {
        external_system: ctx.external_system.to_owned(),
        batch_id: ctx.batch_id.to_owned(),
        period_month: batch.period_month.clone(),
        revision_no: batch.revision_no,
        mode: mode_tag.to_owned(),
        period_end: batch.period_end,
        source_digest_sha256: ctx.source_digest_sha256.to_owned(),
    });
    CanonicalFactEnvelope::new(
        fact_id,
        org_id,
        "attendance_bridge_adapter",
        ctx.batch_id,
        ctx.occurred_at_utc_ms,
        payload,
    )?
    .with_external_link(Some(ExternalIdentityRef {
        external_system: ctx.external_system.to_owned(),
        external_id: ctx.batch_id.to_owned(),
    }))
}

/// Inputs for projecting a CRM/deal milestone onto `urn:axioma:fact:crm.deal.milestone_reached@v1`.
#[derive(Debug, Clone)]
pub struct DealMilestoneInput<'a> {
    /// Provisioned external CRM system namespace.
    pub external_system: &'a str,
    /// External deal or contract reference.
    pub deal_ref: &'a str,
    /// Milestone classification code.
    pub milestone_code: &'a str,
    /// Effective date of the milestone.
    pub effective_on: BusinessDate,
    /// Optional monetary amount associated with the milestone.
    pub amount: Option<WireMoney>,
    /// Optional local document identifier.
    pub linked_document_id: Option<DocumentId>,
    /// Occurrence timestamp (`Unix epoch milliseconds`).
    pub occurred_at_utc_ms: i64,
}

/// Projects a CRM deal milestone onto `urn:axioma:fact:crm.deal.milestone_reached@v1`.
pub fn deal_milestone_to_canonical_fact(
    input: &DealMilestoneInput<'_>,
    org_id: OrgId,
    fact_id: PrefixedUlid,
) -> Result<CanonicalFactEnvelope, ProblemDetails> {
    let source_digest_sha256 = jcs_sha256_hex(&(
        input.external_system,
        input.deal_ref,
        input.milestone_code,
        input.effective_on,
        input.amount,
    ))
    .map_err(invalid_adapter)?;
    let payload = CanonicalFactPayload::CrmDealMilestoneReached(CrmDealMilestoneReachedFact {
        external_system: input.external_system.to_owned(),
        deal_ref: input.deal_ref.to_owned(),
        milestone_code: input.milestone_code.to_owned(),
        effective_on: input.effective_on,
        amount: input.amount,
        linked_document_id: input.linked_document_id.clone(),
        source_digest_sha256,
    });
    CanonicalFactEnvelope::new(
        fact_id,
        org_id,
        "crm_deal_adapter",
        input.deal_ref,
        input.occurred_at_utc_ms,
        payload,
    )?
    .with_external_link(Some(ExternalIdentityRef {
        external_system: input.external_system.to_owned(),
        external_id: input.deal_ref.to_owned(),
    }))
}

/// Projects a signed construction [`KsPackageEnvelope`] onto
/// `urn:axioma:fact:crm.deal.milestone_reached@v1`.
pub fn ks_package_to_canonical_fact(
    pkg: &KsPackageEnvelope,
    org_id: OrgId,
    fact_id: PrefixedUlid,
    occurred_at_utc_ms: i64,
) -> Result<CanonicalFactEnvelope, ProblemDetails> {
    let milestone_code = format!("KS_STAGE_{}_{}", pkg.stage_number, pkg.acceptance_kind);
    let payload = CanonicalFactPayload::CrmDealMilestoneReached(CrmDealMilestoneReachedFact {
        external_system: "CONSTRUCTION".into(),
        deal_ref: pkg.contract_uuid.clone(),
        milestone_code,
        effective_on: pkg.accepted_on,
        amount: Some(pkg.ks2_total_gross),
        linked_document_id: None,
        source_digest_sha256: pkg.smeta421_digest.clone(),
    });
    CanonicalFactEnvelope::new(
        fact_id,
        org_id,
        "construction_bridge_adapter",
        pkg.contract_uuid.as_str(),
        occurred_at_utc_ms,
        payload,
    )?
    .with_external_link(Some(ExternalIdentityRef {
        external_system: "CONSTRUCTION".into(),
        external_id: pkg.contract_uuid.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk_integrations::facts::FactTopic;
    use aifina_core::{CurrencyCode, OrgTimeZone};

    #[test]
    fn projects_vertical_envelopes_into_canonical_jcs_facts()
    -> Result<(), Box<dyn std::error::Error>> {
        let org = OrgId::generate();
        let shift = crate::airesto::shift::project(
            include_bytes!("airesto/shift_close.json"),
            "2026-04-15T06:00:00Z".parse()?,
            &OrgTimeZone::parse("Europe/Moscow")?,
            CurrencyCode::RUB,
        )?;
        let first_date = *shift.parts.keys().next().ok_or("missing shift date")?;
        let fact = shift_to_canonical_fact(
            &shift,
            org.clone(),
            None,
            PrefixedUlid::generate("evt")?,
            first_date,
            1_776_280_000_000,
        )?;
        assert_eq!(fact.schema, FactTopic::OperationalShiftClosed);
        let jcs = fact.to_jcs_bytes()?;
        assert_eq!(CanonicalFactEnvelope::from_jcs_bytes(&jcs)?, fact);

        let deal_fact = deal_milestone_to_canonical_fact(
            &DealMilestoneInput {
                external_system: crate::flexcrm::EXTERNAL_SYSTEM,
                deal_ref: "01963a80-7c10-7000-8000-112233445566",
                milestone_code: "INVOICE_CREATED",
                effective_on: BusinessDate::new(2026, 5, 1)?,
                amount: Some(WireMoney::new(50_000, CurrencyCode::RUB)),
                linked_document_id: None,
                occurred_at_utc_ms: 1_776_280_000_100,
            },
            org,
            PrefixedUlid::generate("evt")?,
        )?;
        assert_eq!(deal_fact.schema, FactTopic::CrmDealMilestoneReached);
        assert_eq!(
            CanonicalFactEnvelope::from_jcs_bytes(&deal_fact.to_jcs_bytes()?)?,
            deal_fact
        );
        Ok(())
    }
}
