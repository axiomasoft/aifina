use super::*;

struct GenericBridgeTx {
    scope: AccountingScope,
    state: PostingState,
}
impl UnitOfWork for GenericBridgeTx {
    fn commit(self) -> Result<(), ProblemDetails> {
        Ok(())
    }
    fn rollback(self) -> Result<(), ProblemDetails> {
        Ok(())
    }
}
impl PostingReadPort for GenericBridgeTx {
    fn scope(&self) -> &AccountingScope {
        &self.scope
    }
    fn applied(&self, _: &str) -> Result<Option<AppliedReceipt>, ProjectionError> {
        Ok(None)
    }
    fn original(&self, _: &str) -> Result<Option<OriginalEffect>, ProjectionError> {
        Ok(None)
    }
    fn advance_rule(&self, _: &SettledAdvance) -> Result<Option<VatRule>, ProjectionError> {
        Ok(None)
    }
    fn posting_state(&self, _: &ValidatedFact) -> Result<PostingState, ProjectionError> {
        Ok(self.state.clone())
    }
}

pub(super) fn run_f14() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let validator = FactValidator::for_profile(&FinBridgeProducerProfile::generic())?;
    let org_id = OrgId::parse("org_01J00000000000000000000014")?;
    let key = SigningKey::from_bytes(&[0x14u8; 32]);
    let source = TrustedSource {
        org_id: org_id.clone(),
        installation_ref: "inst_subledger_01".into(),
        environment: "prod".into(),
        seller_ref: "seller_generic_01".into(),
        keys: BTreeMap::from([("subledger".into(), key.verifying_key())]),
    };
    let econ = BusinessDate::parse("2026-04-12")?;
    let tx = GenericBridgeTx {
        scope: AccountingScope {
            tenant_id: TenantId::parse("ten_01J00000000000000000000014")?,
            org_id,
        },
        state: PostingState {
            dimensions: PostingDimensions {
                buyer: PartyId::parse("pty_01J00000000000000000000014")?,
                contract: Some(PrefixedUlid::parse("cnt_01J00000000000000000000014")?),
                legal_document: Some(DocumentId::parse("doc_01J00000000000000000000014")?),
            },
            currency: CurrencyCode::RUB,
            vat: VatRule {
                pinned: PinnedTaxRate {
                    rule_version_id: PrefixedUlid::parse("tax_01J00000000000000000000014")?,
                    pack_sha256: jcs_sha256_hex(&json!("generic-pack"))?,
                    rule_snapshot_hash: jcs_sha256_hex(&json!(["VAT_22_122", 22, 122]))?,
                    rate: RationalRate::new(22, 122)?,
                    rounding: RoundingMode::HalfUp,
                },
                hint_codes: vec!["VAT_22_122".into()],
            },
            target_period: Period {
                lock_epoch: 1,
                dates: DateRange::new(
                    BusinessDate::parse("2026-04-01")?,
                    BusinessDate::parse("2026-06-30")?,
                )?,
                state: PeriodLockState::Open,
            },
            posting_date: econ,
            bank_credit_date: Some(econ),
            simplified_tax: false,
            individual_buyer: false,
            use_reserve: false,
            discrepancy: None,
            lot: None,
        },
    };
    let (mut planned, mut quarantined_v2) = (0usize, 0usize);
    for i in 0..100usize {
        let schema = if i == 99 {
            "finbridge.accounting.fact.v2"
        } else {
            "finbridge.accounting.fact.v1"
        };
        let agg = format!("pay_01J0000000000000000000{i:03}");
        let ident = json!({"aggregateRef": agg, "environment": "prod", "factType": "payment.captured", "installationRef": "inst_subledger_01", "revision": 1, "sellerRef": "seller_generic_01"});
        let sref = format!("sha256:{}", jcs_sha256_hex(&ident)?);
        let mut wire = json!({
            "advancePaymentRefs": [], "aggregateRef": agg, "buyerPartyRef": "party_01J00000000000000000000014",
            "contractRef": "contract_generic_001", "cursorSeq": (10_000 + i).to_string(), "economicDate": "2026-04-12",
            "environment": "prod", "externalLegalDocId": (9_007_199_254_741_200u64 + u64::try_from(i).unwrap_or(0)).to_string(), "factType": "payment.captured",
            "installationRef": "inst_subledger_01", "money": {"amount": "1220.00", "currency": "RUB"},
            "occurredAt": "2026-04-12T09:00:00Z", "originalFactRef": null, "revenueRecognitionPolicy": "NOT_APPLICABLE",
            "revision": 1, "schema": schema, "sellerRef": "seller_generic_01", "servicePeriod": null,
            "settledAdvanceRefs": [], "settlementChannel": "bank_wire", "sourceFactRef": sref, "specRevision": "2026-12",
            "taxContext": {"priceIncludesVat": true, "taxabilityClass": "STANDARD_TAXABLE", "vatRateCode": "VAT_22_122"},
        });
        wire["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&wire)?));
        let raw = canonicalize_jcs_bytes(&wire)?;
        let sig = format!(
            "ed25519;kid=subledger;sig={}",
            URL_SAFE_NO_PAD.encode(key.sign(&raw).to_bytes())
        );
        match project_envelope(&validator, &source, &raw, &sig, &tx)? {
            ProjectionDecision::Planned(_) => planned += 1,
            ProjectionDecision::Quarantine(QuarantineReason::UnknownSchemaVersion) => {
                quarantined_v2 += 1
            }
            other => return Err(format!("unexpected FinBridge decision: {other:?}").into()),
        }
    }
    let blocked = PeriodLockStateMachine::transition(
        PeriodLockState::SoftClosed,
        2,
        2,
        PeriodTransition::HardClose {
            quarantined: quarantined_v2 > 0,
        },
    );
    if planned != 99
        || quarantined_v2 != 1
        || blocked.err().map(|p| p.code)
            != Some("aifina.ledger.period_close_blocked_by_quarantine".into())
    {
        return Err(format!("F14 mismatch planned={planned} quarantined={quarantined_v2}").into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F14,
        m,
        "generic FinBridge quarantined 1 v2 fact, planned 99 v1, blocked Hard Close",
    ))
}
