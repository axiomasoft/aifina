//! Offline replay and quarantine decisions over a single scoped read view.
use crate::finbridge::{
    AdvanceVatHints, FactError, FactValidator, PostingPlan, PostingReadPort, ProjectionError,
    SettledAdvance, TrustedSource, ValidatedFact, VatRule, domain::accounting,
};

/// Stable reasons consumed by the quarantine writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuarantineReason {
    /// Full signature and source tuple verified under a future schema.
    UnknownSchemaVersion,
    /// Missing linked posting or settled advance.
    MissingOriginalFactRef,
    /// Same identity previously applied with different economics.
    PayloadConflictSameFactRef,
    /// A signed hint contradicts the authoritative pinned rule.
    VatHintMismatch,
}
impl QuarantineReason {
    /// Durable contract code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownSchemaVersion => "UNKNOWN_SCHEMA_VERSION",
            Self::MissingOriginalFactRef => "MISSING_ORIGINAL_FACT_REF",
            Self::PayloadConflictSameFactRef => "PAYLOAD_CONFLICT_SAME_FACT_REF",
            Self::VatHintMismatch => "VAT_HINT_MISMATCH",
        }
    }
}

/// Decision only. The caller owns durable application.
#[derive(Debug)]
pub enum ProjectionDecision {
    /// Concrete movements for a fresh fact.
    Planned(Box<PostingPlan>),
    /// Matching receipt exists in this organization.
    NoopAlreadyApplied,
    /// Authenticated fact should be parked.
    Quarantine(QuarantineReason),
}

/// Authenticate the wire before any accounting lookup, including quarantine decisions.
pub fn project_envelope(
    validator: &FactValidator,
    source: &TrustedSource,
    raw: &[u8],
    signature: &str,
    tx: &impl PostingReadPort,
) -> Result<ProjectionDecision, ProjectionError> {
    if source.org_id != tx.scope().org_id {
        return Err(ProjectionError::Scope);
    }
    match validator.decode(source, raw, signature) {
        Ok(fact) => project(&fact, tx),
        Err(FactError::UnsupportedVersion(_)) => Ok(ProjectionDecision::Quarantine(
            QuarantineReason::UnknownSchemaVersion,
        )),
        Err(error) => Err(error.into()),
    }
}

fn check_hints(
    fact: &ValidatedFact,
    vat: &VatRule,
    mut accepts_advance: impl FnMut(&SettledAdvance) -> Result<Option<bool>, ProjectionError>,
) -> Result<Option<QuarantineReason>, ProjectionError> {
    let details = fact.details();
    if let Some(code) = &details.tax_context.vat_rate_code
        && !vat.hint_codes.contains(code)
    {
        return Ok(Some(QuarantineReason::VatHintMismatch));
    }
    for advance in &details.settled_advance_refs {
        let Some(accepted) = accepts_advance(advance)? else {
            return Ok(Some(QuarantineReason::MissingOriginalFactRef));
        };
        if !accepted {
            return Ok(Some(QuarantineReason::VatHintMismatch));
        }
    }
    Ok(None)
}

/// Plan a verified fact against its organization's pinned accounting state.
pub fn project(
    fact: &ValidatedFact,
    tx: &impl PostingReadPort,
) -> Result<ProjectionDecision, ProjectionError> {
    use ProjectionDecision::*;
    use QuarantineReason::*;
    if fact.org_id() != &tx.scope().org_id {
        return Err(ProjectionError::Scope);
    }
    let details = fact.details();
    details.ledger_money()?;
    for advance in &details.settled_advance_refs {
        aifina_core::Money::new(advance.settled_gross_minor, details.money.currency)?;
    }
    if let Some(receipt) = tx.applied(&details.source_fact_ref)? {
        if receipt.economic_digest != fact.economic_content_sha256() {
            return Ok(Quarantine(PayloadConflictSameFactRef));
        }
        let reason = check_hints(fact, &receipt.vat_rule, |advance| {
            let codes = receipt
                .advance_vat_hints
                .get(&advance.document_key())
                .ok_or(ProjectionError::State(
                    "missing applied advance VAT evidence",
                ))?;
            Ok(Some(codes.contains(&advance.vat_rate_code)))
        })?;
        return Ok(reason.map_or(NoopAlreadyApplied, Quarantine));
    }
    let original = match &details.original_fact_ref {
        Some(reference) => match tx.original(reference)? {
            Some(original) => Some(original),
            None => return Ok(Quarantine(MissingOriginalFactRef)),
        },
        None if details.missing_original() => return Ok(Quarantine(MissingOriginalFactRef)),
        None => None,
    };
    let state = tx.posting_state(fact)?;
    let rule = accounting::vat_basis(details, &state, original.as_ref())?;
    let mut hints = AdvanceVatHints::new();
    if let Some(reason) = check_hints(fact, rule, |advance| {
        Ok(tx.advance_rule(advance)?.map(|rule| {
            let accepted = rule.hint_codes.contains(&advance.vat_rate_code);
            hints.insert(advance.document_key(), rule.hint_codes);
            accepted
        }))
    })? {
        return Ok(Quarantine(reason));
    }
    Ok(Planned(Box::new(accounting::plan(
        fact,
        tx.scope(),
        &state,
        original.as_ref(),
        rule,
        hints,
    )?)))
}
