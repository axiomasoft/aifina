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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finbridge::{
        AccountingScope, AppliedReceipt, OriginalEffect, Period, PostingDimensions, PostingState,
        VatRule, billium,
    };
    use aifina_core::{
        BusinessDate, CurrencyCode, DateRange, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails,
        RationalRate, RoundingMode, TenantId, UnitOfWork, canonicalize_jcs_bytes, jcs_sha256_hex,
    };
    use aifina_ledger::domain::{
        periods::statutory_policy::PinnedTaxRate, settlement::PeriodLockState,
    };
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{Value, json};
    use std::{
        cell::Cell,
        collections::{BTreeMap, BTreeSet},
    };

    struct SpyTx {
        scope: AccountingScope,
        state: PostingState,
        receipts: BTreeMap<(OrgId, String), AppliedReceipt>,
        reads: Cell<usize>,
    }
    impl UnitOfWork for SpyTx {
        fn commit(self) -> Result<(), ProblemDetails> {
            unreachable!()
        }
        fn rollback(self) -> Result<(), ProblemDetails> {
            unreachable!()
        }
    }
    impl PostingReadPort for SpyTx {
        fn scope(&self) -> &AccountingScope {
            &self.scope
        }
        fn applied(&self, r: &str) -> Result<Option<AppliedReceipt>, ProjectionError> {
            self.reads.set(self.reads.get() + 1);
            Ok(self
                .receipts
                .get(&(self.scope.org_id.clone(), r.into()))
                .cloned())
        }
        fn original(&self, _: &str) -> Result<Option<OriginalEffect>, ProjectionError> {
            self.reads.set(self.reads.get() + 1);
            Ok(None)
        }
        fn advance_rule(&self, _: &SettledAdvance) -> Result<Option<VatRule>, ProjectionError> {
            self.reads.set(self.reads.get() + 1);
            Ok(None)
        }
        fn posting_state(&self, _: &ValidatedFact) -> Result<PostingState, ProjectionError> {
            self.reads.set(self.reads.get() + 1);
            Ok(self.state.clone())
        }
    }

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[13; 32])
    }
    fn src(org: &str, inst: &str, env: &str, seller: &str) -> TrustedSource {
        TrustedSource {
            org_id: OrgId::parse(org).unwrap(),
            installation_ref: inst.into(),
            environment: env.into(),
            seller_ref: seller.into(),
            keys: BTreeMap::from([("billing".into(), key().verifying_key())]),
        }
    }
    fn donor() -> TrustedSource {
        src(
            "org_01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "inst_cloud_ru1",
            "prod",
            "seller_example_ooo",
        )
    }
    fn seal(mut w: Value, rehash_id: bool) -> Value {
        if rehash_id {
            let id = json!({
                "aggregateRef": w["aggregateRef"], "environment": w["environment"],
                "factType": w["factType"], "installationRef": w["installationRef"],
                "revision": w["revision"], "sellerRef": w["sellerRef"],
            });
            w["sourceFactRef"] = json!(format!("sha256:{}", jcs_sha256_hex(&id).unwrap()));
        }
        w.as_object_mut().unwrap().remove("digest");
        w["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&w).unwrap()));
        w
    }
    fn sign(raw: &[u8]) -> String {
        format!(
            "ed25519;kid=billing;sig={}",
            URL_SAFE_NO_PAD.encode(key().sign(raw).to_bytes())
        )
    }
    fn payment(agg: &str, amount: &str) -> Value {
        seal(
            json!({
                "schema": "billium.accounting.fact.v1", "specRevision": "2026-12", "cursorSeq": "10401",
                "installationRef": "inst_cloud_ru1", "environment": "prod", "sellerRef": "seller_example_ooo",
                "buyerPartyRef": "party_01", "contractRef": null, "billiumLegalDocId": null,
                "factType": "payment.captured", "aggregateRef": agg, "originalFactRef": null,
                "advancePaymentRefs": [], "settledAdvanceRefs": [], "revision": 1,
                "economicDate": "2026-04-12", "occurredAt": "2026-04-12T09:00:00Z",
                "money": { "amount": amount, "currency": "RUB" }, "settlementChannel": "bank_wire",
                "revenueRecognitionPolicy": "NOT_APPLICABLE", "servicePeriod": null,
                "taxContext": { "taxabilityClass": "STANDARD_TAXABLE", "priceIncludesVat": true, "vatRateCode": "VAT_22_122" }
            }),
            true,
        )
    }
    fn make_tx(state: PeriodLockState) -> SpyTx {
        let date: BusinessDate = "2026-04-12".parse().unwrap();
        let vat = VatRule {
            pinned: PinnedTaxRate {
                rule_version_id: PrefixedUlid::parse("tax_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                pack_sha256: jcs_sha256_hex(&json!("offline test policy")).unwrap(),
                rule_snapshot_hash: jcs_sha256_hex(&json!(["VAT_22_122", 22, 122])).unwrap(),
                rate: RationalRate::new(22, 122).unwrap(),
                rounding: RoundingMode::HalfUp,
            },
            hint_codes: vec!["VAT_22_122".into()],
        };
        SpyTx {
            scope: AccountingScope {
                tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                org_id: donor().org_id,
            },
            state: PostingState {
                dimensions: PostingDimensions {
                    buyer: PartyId::parse("pty_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                    contract: None,
                    legal_document: None,
                },
                currency: CurrencyCode::RUB,
                vat,
                target_period: Period {
                    lock_epoch: 1,
                    dates: DateRange::new(
                        "2026-04-01".parse().unwrap(),
                        "2026-06-30".parse().unwrap(),
                    )
                    .unwrap(),
                    state,
                },
                posting_date: date,
                lot: None,
                bank_credit_date: Some(date),
                simplified_tax: false,
                individual_buyer: false,
                use_reserve: true,
                discrepancy: None,
            },
            receipts: BTreeMap::new(),
            reads: Cell::new(0),
        }
    }

    #[test]
    fn admission_rejection_and_future_schema_quarantine_are_distinct_without_reads() {
        let v = FactValidator::for_profile(&billium::profile()).unwrap();
        let tx = make_tx(PeriodLockState::Open);
        let codes: BTreeSet<_> = [
            QuarantineReason::UnknownSchemaVersion,
            QuarantineReason::MissingOriginalFactRef,
            QuarantineReason::PayloadConflictSameFactRef,
            QuarantineReason::VatHintMismatch,
        ]
        .into_iter()
        .map(QuarantineReason::as_str)
        .collect();
        assert_eq!(codes.len(), 4);

        // Confirmed future schema (even with a new factType) quarantines under UNKNOWN_SCHEMA_VERSION.
        let mut future = payment("pay_future", "100.00");
        future["schema"] = json!("billium.accounting.fact.v2");
        future["factType"] = json!("custom.future_event");
        let fb = canonicalize_jcs_bytes(&seal(future, true)).unwrap();
        let fs = sign(&fb);
        for _ in 0..2 {
            assert!(matches!(
                project_envelope(&v, &donor(), &fb, &fs, &tx),
                Ok(ProjectionDecision::Quarantine(
                    QuarantineReason::UnknownSchemaVersion
                ))
            ));
        }

        // Arbitrary unknown factType under v1 is hard-rejected (must not quarantine or advance Q).
        let mut unk = payment("pay_unknown_type", "100.00");
        unk["factType"] = json!("mystery.custom");
        let ub = canonicalize_jcs_bytes(&seal(unk, true)).unwrap();
        let us = sign(&ub);
        for _ in 0..2 {
            assert!(matches!(
                project_envelope(&v, &donor(), &ub, &us, &tx),
                Err(ProjectionError::Wire(FactError::Contract(ref msg))) if msg.contains("factType")
            ));
        }

        // Malformed / non-future schema versions fail contract validation, never quarantined.
        for bad_schema in [
            "billium.accounting.fact.v0",
            "billium.accounting.fact.v02",
            "billium.accounting.fact.v",
            "other.accounting.fact.v2",
        ] {
            let mut bad = payment("pay_bad_schema", "100.00");
            bad["schema"] = json!(bad_schema);
            let b = canonicalize_jcs_bytes(&seal(bad, false)).unwrap();
            assert!(matches!(
                project_envelope(&v, &donor(), &b, &sign(&b), &tx),
                Err(ProjectionError::Wire(FactError::Contract(_)))
            ));
        }

        // Unverified envelopes (scope, header, signature, source tuple, digest, identity) fail before any read.
        let ok_b = canonicalize_jcs_bytes(&payment("pay_auth", "100.00")).unwrap();
        let ok_s = sign(&ok_b);
        let wrong_org = src(
            "org_01ARZ3NDEKTSV4RRFFQ69G5FAW",
            "inst_cloud_ru1",
            "prod",
            "seller_example_ooo",
        );
        assert!(matches!(
            project_envelope(&v, &wrong_org, &ok_b, &ok_s, &tx),
            Err(ProjectionError::Scope)
        ));
        assert!(matches!(
            project_envelope(&v, &donor(), &ok_b, "bad-header", &tx),
            Err(ProjectionError::Wire(FactError::Header))
        ));
        assert!(matches!(
            project_envelope(&v, &donor(), &ok_b, &sign(b"other"), &tx),
            Err(ProjectionError::Wire(FactError::Signature))
        ));
        for (i, e, s) in [
            ("other", "prod", "seller_example_ooo"),
            ("inst_cloud_ru1", "stage", "seller_example_ooo"),
            ("inst_cloud_ru1", "prod", "other"),
        ] {
            let o = src("org_01ARZ3NDEKTSV4RRFFQ69G5FAV", i, e, s);
            assert!(matches!(
                project_envelope(&v, &o, &ok_b, &ok_s, &tx),
                Err(ProjectionError::Wire(FactError::Untrusted))
            ));
        }
        let mut bd = payment("pay_digest", "100.00");
        bd["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
        let bdb = canonicalize_jcs_bytes(&bd).unwrap();
        assert!(matches!(
            project_envelope(&v, &donor(), &bdb, &sign(&bdb), &tx),
            Err(ProjectionError::Wire(FactError::Digest))
        ));
        let mut bi = payment("pay_id", "100.00");
        bi["sourceFactRef"] = json!(format!("sha256:{}", "1".repeat(64)));
        let bib = canonicalize_jcs_bytes(&seal(bi, false)).unwrap();
        assert!(matches!(
            project_envelope(&v, &donor(), &bib, &sign(&bib), &tx),
            Err(ProjectionError::Wire(FactError::Identity))
        ));
        assert_eq!(tx.reads.get(), 0);

        // Authenticated linked fact missing its base quarantines under MISSING_ORIGINAL_FACT_REF.
        let mut orphan = payment("ref_orphan", "50.00");
        orphan["factType"] = json!("refund.succeeded");
        orphan["originalFactRef"] = json!(format!("sha256:{}", "a".repeat(64)));
        let ob = canonicalize_jcs_bytes(&seal(orphan, true)).unwrap();
        assert!(matches!(
            project_envelope(&v, &donor(), &ob, &sign(&ob), &tx),
            Ok(ProjectionDecision::Quarantine(
                QuarantineReason::MissingOriginalFactRef
            ))
        ));
        assert_eq!(tx.reads.get(), 2); // applied() + original()
    }

    #[test]
    fn conflict_and_vat_hint_decisions_persist_without_reposting_in_closed_period() {
        let v = FactValidator::for_profile(&billium::profile()).unwrap();
        let mut tx = make_tx(PeriodLockState::Open);
        let apply = |tx: &mut SpyTx, agg: &str, amt: &str| {
            let b = canonicalize_jcs_bytes(&payment(agg, amt)).unwrap();
            let ProjectionDecision::Planned(p) =
                project_envelope(&v, &donor(), &b, &sign(&b), tx).unwrap()
            else {
                panic!("expected plan for {agg}");
            };
            assert_eq!(
                p.movements[0].amount,
                Money::new(amt.replace('.', "").parse().unwrap(), CurrencyCode::RUB).unwrap()
            );
            tx.receipts.insert(
                (tx.scope.org_id.clone(), p.source_fact_ref.clone()),
                AppliedReceipt::from(p.as_ref()),
            );
            b
        };
        let pay_a_b = apply(&mut tx, "pay_a", "1000.00");
        let _pay_b_b = apply(&mut tx, "pay_b", "2000.00");

        let cb = canonicalize_jcs_bytes(&seal(payment("pay_a", "1000.01"), true)).unwrap();
        let cs = sign(&cb);
        let mut hw = payment("pay_b", "2000.00");
        hw["taxContext"]["vatRateCode"] = json!("VAT_10_110");
        let hb = canonicalize_jcs_bytes(&seal(hw, true)).unwrap();
        let hs = sign(&hb);

        for state in [PeriodLockState::Open, PeriodLockState::HardClosed] {
            tx.state.target_period.state = state;
            assert!(matches!(
                project_envelope(&v, &donor(), &cb, &cs, &tx),
                Ok(ProjectionDecision::Quarantine(
                    QuarantineReason::PayloadConflictSameFactRef
                ))
            ));
            assert!(matches!(
                project_envelope(&v, &donor(), &hb, &hs, &tx),
                Ok(ProjectionDecision::Quarantine(
                    QuarantineReason::VatHintMismatch
                ))
            ));
            assert!(matches!(
                project_envelope(&v, &donor(), &pay_a_b, &sign(&pay_a_b), &tx),
                Ok(ProjectionDecision::NoopAlreadyApplied)
            ));
        }
        let fresh = canonicalize_jcs_bytes(&payment("pay_fresh", "500.00")).unwrap();
        assert!(matches!(
            project_envelope(&v, &donor(), &fresh, &sign(&fresh), &tx),
            Err(ProjectionError::State(_))
        ));
    }
}
