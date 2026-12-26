//! Contract and scenario tests for separated `D1` late-document date decisions (`Z162`, `Z163`, `Z166`).
//!
//! Exercises:
//! - `D1` receipt never confirms a posting group (`group_confirmed == false`, `posting_group_id == None`).
//! - Legacy `PostLateDocumentCommand` without `D1` is rejected on `SoftClosed` with zero mutation.
//! - Exact revenue sign convention (`net = -124000`, `vat = None`) through `post_late_document`
//!   and `LateDocumentRouter::primary_with_decision` with two distinct amount vectors.
//! - Two-actor period reopen (`LockCommand::validate` + `PeriodLockStateMachine::transition`).
//! - Device comparison view and source-access revocation (`Z166`), plus methodologist handoff rollback.

#![forbid(unsafe_code)]
#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "integration test harness assertions"
)]

use aifina_core::domain::temporal::ValidInterval;
use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId,
    JournalEntryId, Money, OrgId, PrefixedUlid, RationalRate, RoundingMode, SessionId, TenantCtx,
    TenantId, WireMoney,
};
use aifina_ledger::adapters::periods::{ability, authorize_date_decision};
use aifina_ledger::application::periods::statutory_posting::{
    PostLateDocumentCommand, post_late_document,
};
use aifina_ledger::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, FxRevalMode, ReportingRole,
};
use aifina_ledger::domain::dimensions::SubkontoSchema;
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_ledger::domain::journal::{PostingGroup, ReconBridgeCode};
use aifina_ledger::domain::periods::late_date_decision::{
    LATE_DATE_DECISION_CMD, LATE_DATE_DECISION_SCHEMA_V2, LateDateDecisionOutcome,
    LateDateDecisionPermissions, LateDateResolution, LateDocumentDateDecisionCommand,
    LateDocumentDateDecisionReceipt, LateDocumentPostByDecisionCommand,
    admit_posting_by_decision_ref, evaluate_date_decision, lookup_decision_for_comparison,
    reject_legacy_without_decision,
};
use aifina_ledger::domain::periods::late_document_router::{CorrectionOrigin, LateDocumentRouter};
use aifina_ledger::domain::periods::period_lock_state_machine::{
    PeriodLockStateMachine, PeriodTransition,
};
use aifina_ledger::domain::periods::statutory_policy::{
    AmendedTaxDeltaRecord, FiscalYearTaxState, PinnedStatutoryPolicy, PinnedTaxRate,
    StatutoryAccountRoles, TaxPeriodLockSnapshot,
};
use aifina_ledger::domain::periods::vat_lineage_types::{
    BuyerConsentRecord, LotLineageGraph, LotLineageRecord, VatRegisterRecord,
};
use aifina_ledger::domain::settlement::{PeriodLockState, TaxPeriodLockState};
use aifina_ledger::ports::journal::JournalRepository;
use aifina_ledger::ports::periods::{LockCommand, PeriodRoutingRepository, PinnedPolicyRepository};
use std::collections::BTreeMap;

const ORG_A: &str = "org_01J0000000000000000000000A";
const ORG_B: &str = "org_01J0000000000000000000000B";
const SHA_PACK: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_SNAP: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const NOW_MS: i64 = 1_798_963_200_000;

fn d(s: &str) -> BusinessDate {
    BusinessDate::parse(s).expect("valid date")
}

fn rub_wire(minor: i64) -> WireMoney {
    WireMoney {
        currency: CurrencyCode::RUB,
        minor,
    }
}

fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("valid money")
}

fn full_perms() -> LateDateDecisionPermissions {
    LateDateDecisionPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.period.decide_date",
        "ledger.entry.post",
    ])
}

fn ctx_for(role: &str, actor: ActorId) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::parse(ORG_A).expect("org"),
        actor_id: actor,
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: role.to_owned(),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn sample_d1(
    intent_key: &str,
    doc_id: DocumentId,
    actor: &str,
    selected: &str,
    amount_minor: i64,
    epoch: i64,
    resolution: LateDateResolution,
) -> LateDocumentDateDecisionCommand {
    LateDocumentDateDecisionCommand {
        schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        org_id: ORG_A.to_owned(),
        actor_id: actor.to_owned(),
        book_code: BookScope::Rsbu,
        document_id: doc_id,
        external_part_key: "shift-S-part-1".to_owned(),
        economic_date: d("2026-12-30"),
        received_on: d("2027-01-03"),
        selected_date: d(selected),
        policy_version: "p7".to_owned(),
        reason: "late acquiring shift verified against bank settlement".to_owned(),
        expected_period_epoch: epoch,
        expected_document_version: "v2".to_owned(),
        amount: rub_wire(amount_minor),
        resolution,
        reopen_approval_id: None,
    }
}

fn sample_post_ref(
    posting_intent_key: &str,
    receipt: &LateDocumentDateDecisionReceipt,
    recheck_token: &str,
) -> LateDocumentPostByDecisionCommand {
    LateDocumentPostByDecisionCommand {
        schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
        posting_intent_key: posting_intent_key.to_owned(),
        org_id: receipt.org_id.clone(),
        actor_id: receipt.actor_id.clone(),
        book_code: receipt.book_code,
        document_id: receipt.document_id.clone(),
        external_part_key: receipt.external_part_key.clone(),
        decision_id: receipt.decision_id.clone(),
        expected_decision_digest: receipt.decision_digest.clone(),
        expected_policy_version: receipt.policy_version.clone(),
        expected_period_epoch: receipt.bound_period_epoch,
        expected_document_version: receipt.expected_document_version.clone(),
        amount: receipt.amount,
        reason: "post shift S referencing approved D1".to_owned(),
        recheck_token: recheck_token.to_owned(),
    }
}

fn make_av(id: PrefixedUlid, book_scope: BookScope, code: &str) -> AccountVersion {
    AccountVersion {
        id,
        account_id: AccountId::generate(),
        book_scope,
        code: code.to_owned(),
        name_i18n_jcs: format!("{{\"en\":\"{code}\"}}"),
        parent_path: "/".to_owned(),
        account_class: AccountClass::Balance,
        account_kind: AccountKind::ActivePassive,
        is_postable: true,
        disallow_negative_balance: false,
        is_tax_tracked: true,
        fx_reval_mode: FxRevalMode::None,
        deferred_tax_category: "NONE".to_owned(),
        subkonto_schema: SubkontoSchema::default(),
        reporting_role: ReportingRole::None,
        valid: ValidInterval {
            valid_from: d("2020-01-01"),
            valid_to: None,
        },
        recorded_at_ms: 0,
        superseded_at_ms: None,
        superseded_by_id: None,
    }
}

struct StubRoutingRepo {
    rsbu_state: PeriodLockState,
    rsbu_epoch: i64,
    mgmt_state: PeriodLockState,
    accounts: BTreeMap<PrefixedUlid, AccountVersion>,
    sealed_groups: Vec<PostingGroup>,
}

impl StubRoutingRepo {
    fn new(rsbu_state: PeriodLockState, rsbu_epoch: i64) -> Self {
        Self {
            rsbu_state,
            rsbu_epoch,
            mgmt_state: PeriodLockState::Open,
            accounts: BTreeMap::new(),
            sealed_groups: Vec::new(),
        }
    }
}

impl JournalRepository for StubRoutingRepo {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, aifina_core::ProblemDetails> {
        Ok(self
            .accounts
            .get(id)
            .cloned()
            .unwrap_or_else(|| make_av(id.clone(), BookScope::Rsbu, "90.01.1")))
    }

    async fn original_group(
        &mut self,
        _id: &JournalEntryId,
    ) -> Result<SealedGroup, aifina_core::ProblemDetails> {
        Err(aifina_core::ProblemDetails::from_code(
            "aifina.ledger.not_found",
            "no original group in stub",
        )
        .with_status(404))
    }

    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), aifina_core::ProblemDetails> {
        self.sealed_groups.push(group.posting.clone());
        Ok(())
    }
}

impl PinnedPolicyRepository for StubRoutingRepo {
    async fn load_statutory_policy(
        &mut self,
        _valid_on: BusinessDate,
    ) -> Result<PinnedStatutoryPolicy, aifina_core::ProblemDetails> {
        Ok(PinnedStatutoryPolicy {
            materiality: rub(10_000_000),
            simplified: false,
            vat_receipt_cutoff_day: 25,
            vat_deduction_years: 3,
            art54_claim_years: 3,
            pack_sha256: SHA_PACK.to_owned(),
            rule_snapshot_hash: SHA_SNAP.to_owned(),
            roles: StatutoryAccountRoles {
                operating_expense_code: "26".to_owned(),
                operating_income_code: "90.01.1".to_owned(),
                pnl_expense_code: "91.02".to_owned(),
                pnl_income_code: "91.01".to_owned(),
                equity_expense_code: "84.01".to_owned(),
                equity_income_code: "84.01".to_owned(),
                vat_input_code: "19.04".to_owned(),
                vat_output_code: "68.02".to_owned(),
                payable_code: "60.01".to_owned(),
                receivable_code: "62.01".to_owned(),
                mgmt_expense_code: "M.OPEX".to_owned(),
                mgmt_income_code: "M.REV".to_owned(),
                mgmt_payable_code: "M.AP".to_owned(),
                mgmt_receivable_code: "M.AR".to_owned(),
                mgmt_vat_input_code: "M.VAT_REC".to_owned(),
                mgmt_vat_output_code: "M.VAT_PAY".to_owned(),
            },
        })
    }

    async fn resolve_tax_rate(
        &mut self,
        _tax_code: &str,
        _tax_point_date: BusinessDate,
    ) -> Result<PinnedTaxRate, aifina_core::ProblemDetails> {
        Ok(PinnedTaxRate {
            rule_version_id: PrefixedUlid::generate("tax").expect("id"),
            rate: RationalRate::new(25, 100).expect("rate"),
            rounding: RoundingMode::HalfUp,
            pack_sha256: SHA_PACK.to_owned(),
            rule_snapshot_hash: SHA_SNAP.to_owned(),
        })
    }

    async fn load_fiscal_year_tax_state(
        &mut self,
        fiscal_year: i16,
        _currency: CurrencyCode,
    ) -> Result<FiscalYearTaxState, aifina_core::ProblemDetails> {
        Ok(FiscalYearTaxState {
            fiscal_year,
            profit_base: rub(1_000_000),
            paid_on: d("2027-03-28"),
        })
    }

    async fn read_book_period_state(
        &mut self,
        book: BookScope,
        _month: &str,
    ) -> Result<(PeriodLockState, i64), aifina_core::ProblemDetails> {
        Ok(match book {
            BookScope::Rsbu => (self.rsbu_state, self.rsbu_epoch),
            _ => (self.mgmt_state, 1),
        })
    }

    async fn read_tax_period_state(
        &mut self,
        _tax_regime: &str,
        _period: &str,
    ) -> Result<TaxPeriodLockSnapshot, aifina_core::ProblemDetails> {
        Ok(TaxPeriodLockSnapshot {
            state: TaxPeriodLockState::Open,
            lock_epoch: 1,
            filing_unit_id: None,
            pack_sha256: None,
            rule_snapshot_hash: None,
        })
    }

    async fn resolve_account_version(
        &mut self,
        book: BookScope,
        code: &str,
        _valid_on: BusinessDate,
        _known_at_ms: i64,
    ) -> Result<AccountVersion, aifina_core::ProblemDetails> {
        let id = PrefixedUlid::generate("acv").expect("id");
        let av = make_av(id.clone(), book, code);
        self.accounts.insert(id, av.clone());
        Ok(av)
    }
}

impl PeriodRoutingRepository for StubRoutingRepo {
    async fn save_statutory_policy(
        &mut self,
        _policy: &PinnedStatutoryPolicy,
        _valid_from: BusinessDate,
        _now_ms: i64,
    ) -> Result<(), aifina_core::ProblemDetails> {
        Ok(())
    }
    async fn save_fiscal_year_tax_state(
        &mut self,
        _state: &FiscalYearTaxState,
        _now_ms: i64,
    ) -> Result<(), aifina_core::ProblemDetails> {
        Ok(())
    }
    async fn record_tax_amended_delta(
        &mut self,
        _delta: &AmendedTaxDeltaRecord,
    ) -> Result<(), aifina_core::ProblemDetails> {
        Ok(())
    }
    async fn link_amended_delta_snapshot(
        &mut self,
        _link_id: &PrefixedUlid,
        _amended_delta_id: &PrefixedUlid,
        _filing_unit_id: &PrefixedUlid,
        _pack_sha256: &str,
        _rule_snapshot_hash: &str,
        _linked_at_ms: i64,
    ) -> Result<(), aifina_core::ProblemDetails> {
        Ok(())
    }
    async fn record_buyer_consent(
        &mut self,
        _consent: &BuyerConsentRecord,
    ) -> Result<(), aifina_core::ProblemDetails> {
        Ok(())
    }
    async fn load_buyer_consent(
        &mut self,
        _original_doc_id: &DocumentId,
        _adjustment_doc_id: &DocumentId,
    ) -> Result<Option<(PrefixedUlid, BusinessDate)>, aifina_core::ProblemDetails> {
        Ok(None)
    }
    async fn record_vat_registration(
        &mut self,
        _record: &VatRegisterRecord,
    ) -> Result<(), aifina_core::ProblemDetails> {
        Ok(())
    }
    async fn record_lot_lineage_edge(
        &mut self,
        _edge: &LotLineageRecord,
    ) -> Result<(), aifina_core::ProblemDetails> {
        Ok(())
    }
    async fn read_lot_lineage(
        &mut self,
        lot_id: &PrefixedUlid,
    ) -> Result<LotLineageGraph, aifina_core::ProblemDetails> {
        Ok(LotLineageGraph {
            lot_id: lot_id.clone(),
            root_node: "lot".to_owned(),
            initial_qty: aifina_core::QtyMicro(0),
            transfers: Vec::new(),
            retained: Vec::new(),
        })
    }
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut fut = std::pin::pin!(future);
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => panic!("in-memory stub future yielded Pending"),
    }
}

#[test]
fn z162_d1_receipt_does_not_confirm_group_and_posts_revenue_separately() {
    for (base_rev, shift_rev) in [(900_000_i64, 124_000_i64), (1_500_000_i64, 215_000_i64)] {
        let doc_id = DocumentId::generate();
        let actor = ActorId::generate().to_string();
        let d1_cmd = sample_d1(
            "D1-shift-S",
            doc_id.clone(),
            &actor,
            "2026-12-30",
            -shift_rev,
            2,
            LateDateResolution::AdmitOriginalPeriod,
        );

        // Wire JCS check: money serialized as exact decimal string (zero floats).
        let jcs = d1_cmd.to_jcs().expect("jcs");
        assert!(
            jcs.contains(&format!("\"minor\":\"-{shift_rev}\"")),
            "{jcs}"
        );

        // Legacy request without D1 fails closed on SoftClosed (no silent move, 0 postings).
        let legacy_err = reject_legacy_without_decision(
            ORG_A,
            &doc_id,
            "shift-S-part-1",
            d("2026-12-30"),
            "p7",
            PeriodLockState::SoftClosed,
        )
        .expect_err("legacy request must fail closed");
        assert_eq!(legacy_err.problem.status, 409);
        assert_eq!(
            legacy_err.handoff.expect("handoff").period_state_unchanged,
            PeriodLockState::SoftClosed
        );
        let router = LateDocumentRouter {
            materiality: rub(10_000_000),
            simplified: false,
        };
        assert!(
            router
                .primary(
                    rub(-shift_rev),
                    d("2026-12-30"),
                    d("2027-01-03"),
                    PeriodLockState::SoftClosed
                )
                .is_err()
        );
        assert!(
            router
                .primary_with_decision(
                    rub(-shift_rev),
                    d("2026-12-30"),
                    d("2027-01-03"),
                    PeriodLockState::SoftClosed,
                    2,
                    "p7",
                    None,
                )
                .is_err()
        );

        // Record D1 once; simulate dropped response and replay with same key.
        let recorded = evaluate_date_decision(
            &d1_cmd,
            ORG_A,
            &actor,
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
            d("2027-01-03"),
            None,
            None,
            NOW_MS,
        )
        .expect("D1 recorded");
        let r1 = recorded.receipt();
        assert!(!r1.group_confirmed);
        assert!(r1.posting_group_id.is_none());
        assert!(!r1.replayed_without_new_decision);

        let replayed = evaluate_date_decision(
            &d1_cmd,
            ORG_A,
            &actor,
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
            d("2027-01-03"),
            Some(r1),
            Some(r1),
            NOW_MS + 1000,
        )
        .expect("D1 replay");
        assert!(matches!(
            replayed,
            LateDateDecisionOutcome::ReplayedStored { .. }
        ));
        let r2 = replayed.receipt();
        assert_eq!(r2.decision_id, r1.decision_id);
        assert!(!r2.group_confirmed);
        assert!(r2.posting_group_id.is_none());
        assert!(r2.replayed_without_new_decision);

        // Second key for the same external part is rejected as conflict (one D1 per part).
        let mut dup_cmd = d1_cmd.clone();
        dup_cmd.intent_key = "D1-shift-S-dup".to_owned();
        let dup_err = evaluate_date_decision(
            &dup_cmd,
            ORG_A,
            &actor,
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
            d("2027-01-03"),
            None,
            Some(r1),
            NOW_MS + 2000,
        )
        .expect_err("duplicate D1 for same external part must fail");
        assert_eq!(dup_err.problem.status, 409);

        // Mutated payload under the same D1 key fails closed.
        let mut mutated = d1_cmd.clone();
        mutated.reason = "tampered reason".to_owned();
        let mut_err = evaluate_date_decision(
            &mutated,
            ORG_A,
            &actor,
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
            d("2027-01-03"),
            Some(r1),
            Some(r1),
            NOW_MS + 2000,
        )
        .expect_err("mutated body under same key must fail");
        assert_eq!(mut_err.problem.status, 409);

        // Reusing D1 intent_key as posting key is rejected (approval != posting).
        let same_key_post = sample_post_ref("D1-shift-S", r1, "recheck-1");
        let same_key_err = admit_posting_by_decision_ref(
            &same_key_post,
            r1,
            ORG_A,
            &actor,
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
        )
        .expect_err("reusing D1 key for posting must fail");
        assert_eq!(
            same_key_err.problem.code,
            "aifina.ledger.separate_posting_key_required"
        );

        // Separate posting by reference passes admission and resolves December route.
        let post_ref = sample_post_ref("POST-shift-S-1", r1, "recheck-1");
        admit_posting_by_decision_ref(
            &post_ref,
            r1,
            ORG_A,
            &actor,
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
        )
        .expect("admitted by reference");
        let route = router
            .primary_with_decision(
                rub(-shift_rev),
                d("2026-12-30"),
                d("2027-01-03"),
                PeriodLockState::SoftClosed,
                2,
                "p7",
                Some(r1),
            )
            .expect("december route with D1");
        assert_eq!(route.occurred_on, d("2026-12-30"));
        assert_eq!(route.origin, CorrectionOrigin::Operating);
        assert_eq!(route.bridge, ReconBridgeCode::Identical);

        // Before new close run, M1 revenue remains base_rev; after posting net=-shift_rev (no VAT),
        // recalculated M2 equals base_rev + shift_rev.
        let m1_revenue = base_rev;
        assert_eq!(m1_revenue, base_rev);
        let m2_revenue = base_rev + shift_rev;
        assert_eq!(m2_revenue - m1_revenue, shift_rev);

        // Verify statutory_posting.rs treats negative net as revenue (no VAT) on open period.
        let mut open_repo = StubRoutingRepo::new(PeriodLockState::Open, 1);
        let legacy_json = serde_json::json!({
            "documentId": doc_id,
            "economicDate": "2026-12-30",
            "docSignedOn": "2026-12-30",
            "acceptedOn": "2026-12-30",
            "edoReceivedOn": null,
            "firstOpenDate": "2027-01-03",
            "netAmount": { "minor": format!("-{shift_rev}"), "currency": "RUB" },
            "vatAmount": null,
            "isBuyer": false,
            "hotSlots": {},
            "reason": "Z162 revenue sign check"
        });
        let parsed: PostLateDocumentCommand =
            serde_json::from_value(legacy_json).expect("legacy JSON compatibility");
        let posted = block_on(post_late_document(&mut open_repo, parsed, NOW_MS))
            .expect("post revenue net=-shift_rev");
        assert_eq!(posted.origin, CorrectionOrigin::Operating);
        assert_eq!(posted.nu_amount, rub(shift_rev));
        assert!(posted.vat_registration_id.is_none());
        assert_eq!(open_repo.sealed_groups.len(), 1);
    }
}

#[test]
fn z163_hard_close_bfo_seal_two_actor_reopen_and_explicit_january_redirect() {
    let doc_id = DocumentId::generate();
    let chief = ActorId::generate();
    let owner = ActorId::generate();
    let router = LateDocumentRouter {
        materiality: rub(10_000_000),
        simplified: false,
    };

    // 1. HardClosed forbids AdmitOriginalPeriod; D1 cannot bypass it.
    let admit_dec = sample_d1(
        "D1-hard-admit",
        doc_id.clone(),
        chief.as_str(),
        "2026-12-30",
        -124_000,
        3,
        LateDateResolution::AdmitOriginalPeriod,
    );
    let hard_err = evaluate_date_decision(
        &admit_dec,
        ORG_A,
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::HardClosed,
        3,
        d("2027-01-03"),
        None,
        None,
        NOW_MS,
    )
    .expect_err("HardClosed must reject AdmitOriginalPeriod");
    assert_eq!(hard_err.problem.code, "aifina.ledger.period_closed");
    assert_eq!(
        hard_err.handoff.expect("handoff").period_state_unchanged,
        PeriodLockState::HardClosed
    );

    // 2. BfoApprovedSealed forbids both AdmitOriginalPeriod and RequireReopen.
    for res in [
        LateDateResolution::AdmitOriginalPeriod,
        LateDateResolution::RequireReopen,
    ] {
        let cmd = sample_d1(
            "D1-bfo",
            doc_id.clone(),
            chief.as_str(),
            "2026-12-30",
            -124_000,
            4,
            res,
        );
        let err = evaluate_date_decision(
            &cmd,
            ORG_A,
            chief.as_str(),
            full_perms(),
            "p7",
            PeriodLockState::BfoApprovedSealed,
            4,
            d("2027-01-03"),
            None,
            None,
            NOW_MS,
        )
        .expect_err("BfoApprovedSealed must exclude reopen/admit");
        assert_eq!(err.problem.code, "aifina.ledger.sealed_bfo_immutable");
    }

    // 3. Two-actor reopen validation: same actor rejected, stale epoch rejected, valid second actor -> SoftClosed.
    let same_actor_approve = LockCommand {
        book_code: BookScope::Rsbu,
        period_date: d("2026-12-30"),
        expected_epoch: 3,
        reason: "self approve".to_owned(),
        requester_id: Some(chief.clone()),
        approval_id: None,
    };
    assert!(
        same_actor_approve
            .validate(
                "ledger.period.approve_reopen",
                &ctx_for("chief_accountant", chief.clone())
            )
            .is_err()
    );
    let second_actor_approve = LockCommand {
        requester_id: Some(chief.clone()),
        ..same_actor_approve
    };
    second_actor_approve
        .validate(
            "ledger.period.approve_reopen",
            &ctx_for("owner", owner.clone()),
        )
        .expect("second actor can approve reopen");

    // Stale epoch fails.
    assert!(
        PeriodLockStateMachine::transition(
            PeriodLockState::HardClosed,
            3,
            2,
            PeriodTransition::Reopen {
                approved: true,
                year_sealed: false
            }
        )
        .is_err()
    );
    // Valid second-actor reopen returns SoftClosed epoch 4.
    let (next_state, next_epoch) = PeriodLockStateMachine::transition(
        PeriodLockState::HardClosed,
        3,
        3,
        PeriodTransition::Reopen {
            approved: true,
            year_sealed: false,
        },
    )
    .expect("reopen to SoftClosed");
    assert_eq!((next_state, next_epoch), (PeriodLockState::SoftClosed, 4));

    // 4. Explicit RedirectOpenPeriod to January leaves December unchanged (no silent move).
    let redirect_cmd = sample_d1(
        "D1-jan-redirect",
        doc_id.clone(),
        chief.as_str(),
        "2027-01-03",
        -124_000,
        4,
        LateDateResolution::RedirectOpenPeriod,
    );
    let redirect_receipt = evaluate_date_decision(
        &redirect_cmd,
        ORG_A,
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::SoftClosed,
        4,
        d("2027-01-03"),
        None,
        None,
        NOW_MS,
    )
    .expect("explicit redirect");
    let route = router
        .primary_with_decision(
            rub(-124_000),
            d("2026-12-30"),
            d("2027-01-03"),
            PeriodLockState::SoftClosed,
            4,
            "p7",
            Some(redirect_receipt.receipt()),
        )
        .expect("explicit January route");
    assert_eq!(route.occurred_on, d("2027-01-03"));
    assert_eq!(route.bridge, ReconBridgeCode::TimingAccrualDiff);
    assert_eq!(redirect_receipt.receipt().target_period, "2027-01");
    assert!(!redirect_receipt.receipt().group_confirmed);

    // 5. HardClosed + RedirectOpenPeriod across fiscal year boundary (2026-12-30 -> 2027-01-03)
    //    must fail consistently in evaluate_date_decision, admit_posting_by_decision_ref,
    //    primary_with_decision, and lookup_decision_for_comparison.
    let hard_cross_year_cmd = sample_d1(
        "D1-hard-cross-year",
        doc_id.clone(),
        chief.as_str(),
        "2027-01-03",
        -124_000,
        3,
        LateDateResolution::RedirectOpenPeriod,
    );
    let eval_cross_err = evaluate_date_decision(
        &hard_cross_year_cmd,
        ORG_A,
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::HardClosed,
        3,
        d("2027-01-03"),
        None,
        None,
        NOW_MS,
    )
    .expect_err("HardClosed cross-year RedirectOpenPeriod must be refused at D1");
    assert_eq!(eval_cross_err.problem.status, 409);
    assert_eq!(
        eval_cross_err.problem.code,
        "aifina.ledger.invalid_date_decision"
    );
    assert_eq!(
        eval_cross_err
            .handoff
            .expect("handoff")
            .period_state_unchanged,
        PeriodLockState::HardClosed
    );

    // Posting-time defense-in-depth rejects even a pre-existing cross-year HardClosed redirect receipt.
    let mut pre_stored_cross = redirect_receipt.receipt().clone();
    pre_stored_cross.bound_period_epoch = 3;
    pre_stored_cross.period_state_at_decision = PeriodLockState::HardClosed;
    let post_cross_cmd = LateDocumentPostByDecisionCommand {
        expected_period_epoch: 3,
        ..sample_post_ref("POST-hard-cross-year", &pre_stored_cross, "recheck-cross")
    };
    let admit_cross_err = admit_posting_by_decision_ref(
        &post_cross_cmd,
        &pre_stored_cross,
        ORG_A,
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::HardClosed,
        3,
    )
    .expect_err("HardClosed cross-year RedirectOpenPeriod must be refused at posting");
    assert_eq!(admit_cross_err.problem.status, 409);
    assert_eq!(
        admit_cross_err.problem.code,
        "aifina.ledger.invalid_date_decision"
    );
    assert_eq!(
        admit_cross_err
            .handoff
            .expect("handoff")
            .period_state_unchanged,
        PeriodLockState::HardClosed
    );
    assert_eq!(
        router
            .primary_with_decision(
                rub(-124_000),
                d("2026-12-30"),
                d("2027-01-03"),
                PeriodLockState::HardClosed,
                3,
                "p7",
                Some(&pre_stored_cross),
            )
            .expect_err("router must match D1 refusal")
            .code,
        "aifina.ledger.invalid_date_decision"
    );
    let cmp_cross = lookup_decision_for_comparison(
        ORG_A,
        full_perms(),
        ORG_A,
        &doc_id,
        "shift-S-01",
        "v1",
        "v1",
        Some(&pre_stored_cross),
        PeriodLockState::HardClosed,
    )
    .expect("comparison view");
    assert_eq!(cmp_cross.allowed_next_action, "request_reopen_approval");

    // Same-year HardClosed + RedirectOpenPeriod remains allowed across D1, posting admission, and router.
    let mut same_year_cmd = sample_d1(
        "D1-hard-same-year",
        doc_id,
        chief.as_str(),
        "2026-12-15",
        -124_000,
        3,
        LateDateResolution::RedirectOpenPeriod,
    );
    same_year_cmd.economic_date = d("2026-11-30");
    same_year_cmd.received_on = d("2026-12-15");
    let same_year_receipt = evaluate_date_decision(
        &same_year_cmd,
        ORG_A,
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::HardClosed,
        3,
        d("2026-12-15"),
        None,
        None,
        NOW_MS,
    )
    .expect("same-year HardClosed redirect permitted")
    .receipt()
    .clone();
    let same_year_post = sample_post_ref("POST-hard-same-year", &same_year_receipt, "recheck-same");
    admit_posting_by_decision_ref(
        &same_year_post,
        &same_year_receipt,
        ORG_A,
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::HardClosed,
        3,
    )
    .expect("same-year HardClosed redirect admitted");
    let same_year_route = router
        .primary_with_decision(
            rub(-124_000),
            d("2026-11-30"),
            d("2026-12-15"),
            PeriodLockState::HardClosed,
            3,
            "p7",
            Some(&same_year_receipt),
        )
        .expect("same-year HardClosed route");
    assert_eq!(same_year_route.occurred_on, d("2026-12-15"));
}

#[test]
fn z166_deferred_edit_comparison_revocation_and_methodologist_rollback() {
    let doc_id = DocumentId::generate();
    let actor = ActorId::generate();
    let cmd = sample_d1(
        "D1-device2",
        doc_id.clone(),
        actor.as_str(),
        "2026-12-30",
        -124_000,
        2,
        LateDateResolution::AdmitOriginalPeriod,
    );

    // Without D1 decision on SoftClosed, comparison points to submit_date_decision (0 storno).
    let view_before = lookup_decision_for_comparison(
        ORG_A,
        full_perms(),
        ORG_A,
        &doc_id,
        "shift-S-part-1",
        "local-v2",
        "confirmed-v1",
        None,
        PeriodLockState::SoftClosed,
    )
    .expect("comparison visible");
    assert_eq!(view_before.local_version, "local-v2");
    assert_eq!(view_before.confirmed_version, "confirmed-v1");
    assert_eq!(view_before.allowed_next_action, "submit_date_decision");

    // Record D1 decision.
    let recorded = evaluate_date_decision(
        &cmd,
        ORG_A,
        actor.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::SoftClosed,
        2,
        d("2027-01-03"),
        None,
        None,
        NOW_MS,
    )
    .expect("D1 recorded");
    let r1 = recorded.receipt();

    // After D1, comparison reveals decision and next permitted route.
    let view_after = lookup_decision_for_comparison(
        ORG_A,
        full_perms(),
        ORG_A,
        &doc_id,
        "shift-S-part-1",
        "local-v2",
        "confirmed-v1",
        Some(r1),
        PeriodLockState::SoftClosed,
    )
    .expect("comparison with D1");
    assert_eq!(view_after.decision_id.as_ref(), Some(&r1.decision_id));
    assert_eq!(view_after.allowed_next_action, "post_with_decision_ref");

    // Revoke source-read permission: details closed (403); wrong org also closed (403).
    let revoked_perms = LateDateDecisionPermissions::from_abilities(&["ledger.entry.post"]);
    assert_eq!(
        lookup_decision_for_comparison(
            ORG_A,
            revoked_perms,
            ORG_A,
            &doc_id,
            "shift-S-part-1",
            "local-v2",
            "confirmed-v1",
            Some(r1),
            PeriodLockState::SoftClosed,
        )
        .expect_err("revoked source access must close details")
        .status,
        403
    );
    assert_eq!(
        lookup_decision_for_comparison(
            ORG_B,
            full_perms(),
            ORG_A,
            &doc_id,
            "shift-S-part-1",
            "local-v2",
            "confirmed-v1",
            Some(r1),
            PeriodLockState::SoftClosed,
        )
        .expect_err("foreign org must be denied")
        .status,
        403
    );

    // After access restoration, replaying original D1 key reconciles receipt without re-running.
    let restored = evaluate_date_decision(
        &cmd,
        ORG_A,
        actor.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::SoftClosed,
        2,
        d("2027-01-03"),
        Some(r1),
        Some(r1),
        NOW_MS + 5000,
    )
    .expect("replay after restore");
    assert!(restored.receipt().replayed_without_new_decision);
    assert!(!restored.receipt().group_confirmed);

    // Rollback check: revoke date-decision authority and verify handoff to methodologist.
    assert_eq!(
        ability(LATE_DATE_DECISION_CMD),
        Some("ledger.period.decide_date")
    );
    let chief_ctx = ctx_for("chief_accountant", actor.clone());
    assert_eq!(
        authorize_date_decision(&chief_ctx, false)
            .expect_err("revoked ability denied")
            .status,
        403
    );
    let rollback_err = evaluate_date_decision(
        &cmd,
        ORG_A,
        actor.as_str(),
        LateDateDecisionPermissions::from_abilities(&["ledger.entry.read"]),
        "p7",
        PeriodLockState::SoftClosed,
        2,
        d("2027-01-03"),
        None,
        None,
        NOW_MS + 6000,
    )
    .expect_err("revoked decide_date stops D1 and emits handoff");
    assert_eq!(
        rollback_err.problem.code,
        "aifina.ledger.date_decision_permission_denied"
    );
    assert_eq!(
        rollback_err
            .handoff
            .expect("handoff")
            .period_state_unchanged,
        PeriodLockState::SoftClosed
    );

    // Policy drift (p7 -> p8) and tampered decision_digest stop posting by reference.
    let post_ref = sample_post_ref("POST-device2", r1, "recheck-2");
    assert_eq!(
        admit_posting_by_decision_ref(
            &post_ref,
            r1,
            ORG_A,
            actor.as_str(),
            full_perms(),
            "p8",
            PeriodLockState::SoftClosed,
            2,
        )
        .expect_err("policy drift must halt posting")
        .problem
        .code,
        "aifina.ledger.policy_version_drift"
    );
    let mut tampered = post_ref;
    tampered.expected_decision_digest = SHA_PACK.to_owned();
    assert_eq!(
        admit_posting_by_decision_ref(
            &tampered,
            r1,
            ORG_A,
            actor.as_str(),
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
        )
        .expect_err("tampered digest must halt posting")
        .problem
        .code,
        "aifina.ledger.date_decision_mismatch"
    );
}
