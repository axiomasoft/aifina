//! Deterministic categorization of settled bank statement lines.
pub mod morning_post_hoc_review_digest;
pub mod payment_purpose_extractor;
pub mod tenant_categorization_memory_rrf;
pub mod tier3_nine_gates_evaluator;

#[test]
fn scenario_runner_tier3_nine_gates_table_and_vat_math() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_authz::{TrustedMfaEvidence, xpia::FrozenPlanBounds};
    use aifina_core::{
        ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
        PrefixedUlid, RationalRate, RoundingMode, SessionId, TenantCtx, TenantId,
        canonicalize_jcs_bytes,
    };
    use aifina_ledger::domain::settlement::PeriodLockState;
    use aifina_ports::{
        BankStatementEntryStatus, HumanActorProof, Proposal, RawBankStatementEntry,
        StructuredDiffPreview, scenario::*,
    };
    use aifina_treasury::dedup::{StatementRow, StatementScope};
    use tier3_nine_gates_evaluator::*;
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "treasurer".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let account = PrefixedUlid::generate("acc")?;
    let amount = Money::new(12200, CurrencyCode::RUB)?;
    let date = BusinessDate::parse("2026-01-02")?;
    let grant = StandingAuthorization {
        org_id: ctx.org_id.clone(),
        account_id: account.clone(),
        id: PrefixedUlid::generate("grt")?,
        grantor_id: ctx.actor_id.clone(),
        max_amount: amount,
        minimum_confirmations: 3,
        minimum_confidence_nano: 990_000_000,
        maximum_z_nano: 3_500_000_000,
        starts_at: 100,
        expires_at: 1000,
    };
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "verified-session-token".into(),
        issued_at_epoch_seconds: 100,
        max_age_seconds: 300,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "totp".into(),
        verified: true,
        issued_at_epoch_seconds: 100,
        bound_operation: Some(VerifiedAuthorization::challenge(&grant)?),
        bound_account: None,
        bound_amount_minor: None,
        payment_scope: None,
    };
    assert!(VerifiedAuthorization::issue(&grant, &ctx, None, &evidence, 100).is_err());
    let verified = VerifiedAuthorization::issue(&grant, &ctx, Some(&proof), &evidence, 100)?;
    let row = StatementRow {
        scope: StatementScope {
            org: ctx.org_id.clone(),
            account: account.clone(),
        },
        id: PrefixedUlid::generate("txn")?,
        journal_entry_id: None,
        entry: RawBankStatementEntry {
            external_entry_id: "17".into(),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PostedSettled,
            booking_date: date,
            amount,
            is_credit: true,
            counterparty_name: String::new(),
            counterparty_inn: String::new(),
            purpose: String::new(),
            occurrence_seq: 0,
        },
        econ_fp_sha256: "a".repeat(64),
        dedup_slot_key: "receipt:0".into(),
        expired: false,
    };
    let proposal = Proposal {
        org_id: ctx.org_id.clone(),
        plan_id: PrefixedUlid::generate("pln")?,
        initiator_actor_id: ActorId::generate(),
        source_session_id: SessionId::generate(),
        ability_key: "bank.statement.post".into(),
        target_id: row.id.clone(),
        revision: 1,
        preview: StructuredDiffPreview {
            before: Money::zero(amount.currency),
            after: amount,
            rate: None,
            rounding_mode: RoundingMode::HalfUp,
        },
    };
    const POST: &str = "aifina_bank_post_tx_categorization";
    for gate in 0..=9 {
        let mut row = row.clone();
        let mut p = proposal.clone();
        if gate == 2 {
            p.target_id = PrefixedUlid::generate("txn")?;
        }
        if gate == 3 {
            row.entry.status = BankStatementEntryStatus::PendingHold;
        }
        if gate == 6 {
            row.entry.amount = Money::new(amount.minor + 1, amount.currency)?;
            p.preview.after = row.entry.amount;
        }
        let plan = FrozenPlanBounds::freeze(p)?;
        let facts = || PostingEvidence {
            row: &row,
            plan: &plan,
            grant: (gate != 1).then_some(&verified),
            period: if gate == 4 {
                PeriodLockState::HardClosed
            } else {
                PeriodLockState::Open
            },
            counterparty_green: gate != 5,
            history: CategoryHistory {
                confirmations: if gate == 7 { 2 } else { 3 },
                confidence_rate_nano: if gate == 8 { 989_999_999 } else { 990_000_000 },
                median_minor: if gate == 9 { 0 } else { amount.minor },
                mad_minor: 1,
            },
        };
        let expected = if gate == 0 {
            PostingDecision::Tier3
        } else {
            PostingDecision::Tier2(gate)
        };
        assert_eq!(
            Tier3NineGatesEvaluator::evaluate(POST, facts(), 999),
            expected
        );
        if gate == 0 {
            assert_eq!(
                Tier3NineGatesEvaluator::evaluate(POST, facts(), 1000),
                PostingDecision::Tier2(1)
            );
            for human_only in [
                "aifina_bank_push_payment_draft",
                "aifina_bank_execute_payment_direct",
                "aifina_tax_submit_tks_signed",
            ] {
                assert_eq!(
                    Tier3NineGatesEvaluator::evaluate(human_only, facts(), 999),
                    PostingDecision::Forbidden
                );
            }
        }
    }
    for (a, b) in [(i64::MAX, i64::MIN), (i64::MIN, i64::MAX)] {
        assert!(!Tier3NineGatesEvaluator::within_mad(
            a,
            b,
            1,
            grant.maximum_z_nano
        ));
    }
    let extractor = payment_purpose_extractor::PaymentPurposeExtractor::from_pack(include_bytes!(
        "../../../../../packs/ru/atcp/rules/bank_payment_purpose_patterns.json"
    ))?;
    for (label, num, den, minor, expected) in [
        ("НДС 22%", 22, 122, 12200, 2200),
        ("НДС 10%", 10, 110, 11000, 1000),
        ("НДС 7%", 7, 107, 10700, 700),
        ("НДС 5%", 5, 105, 10500, 500),
        ("Без НДС", 0, 1, 12200, 0),
        ("НДС 22%", 22, 122, -3, -1),
    ] {
        let memo = format!("По счету №A-1, договору №42, {label}");
        let data = extractor.extract(&memo, Money::new(minor, amount.currency)?)?;
        assert_eq!(data.invoice.as_deref(), Some("A-1"));
        assert_eq!(data.contract.as_deref(), Some("42"));
        assert_eq!(
            data.vat,
            Some((
                RationalRate::new(num, den)?,
                Money::new(expected, amount.currency)?
            ))
        );
    }
    let half = payment_purpose_extractor::PaymentPurposeExtractor::from_pack(
        br#"{"invoice_prefixes":[],"contract_prefixes":[],"vat_rules":[{"rounding":"HALF_UP","patterns":["vat"],"rate":{"num":1,"den":2}}]}"#
    )?;
    for minor in [-1, 1] {
        let gross = Money::new(minor, amount.currency)?;
        assert_eq!(
            half.extract("VAT", gross)?.vat,
            Some((RationalRate::new(1, 2)?, gross))
        );
    }
    assert!(extractor.extract("без НДС, НДС 22%", amount).is_err());
    assert_eq!(extractor.extract("unknown", amount)?.vat, None);
    assert_eq!(
        canonicalize_jcs_bytes(&amount)?,
        br#"{"currency":"RUB","minor":"12200"}"#
    );
    let party = PartyId::generate();
    let memory = CategorizationMemory {
        org_id: ctx.org_id.clone(),
        account_id: account.clone(),
        party_id: party.clone(),
        purpose_key: "rent".into(),
        category: "lease".into(),
        confirmed_count: 3,
    };
    let mut foreign = memory.clone();
    foreign.org_id = OrgId::generate();
    foreign.category = "foreign".into();
    let rows = [memory, foreign];
    assert_eq!(
        tenant_categorization_memory_rrf::TenantCategorizationMemoryRrf::rank(
            &ctx.org_id,
            &account,
            &party,
            "rent",
            &rows
        ),
        vec![("lease", 32_786_884)]
    );
    let posting = ReviewedPosting {
        org_id: ctx.org_id.clone(),
        receipt_id: CommandReceiptId::generate(),
        posted_on: date,
        amount,
        category: "lease".into(),
    };
    let mut foreign = posting.clone();
    foreign.org_id = OrgId::generate();
    let digest = morning_post_hoc_review_digest::morning_post_hoc_review_digest(
        &ctx.org_id,
        ReviewDigestQuery { posted_on: date },
        [posting.clone(), posting.clone(), foreign],
    )?;
    assert_eq!(digest.postings, [posting]);
    Ok(())
}
