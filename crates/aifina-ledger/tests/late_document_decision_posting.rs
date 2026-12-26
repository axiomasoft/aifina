//! Integration tests for decision-bound late-document posting, duplicate delivery refusal,
//! period-change refusal, and external-part reread (`Z162`, `Z163`, `Z166`).
#![forbid(unsafe_code)]
#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "integration test harness assertions"
)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use aifina_core::domain::temporal::ValidInterval;
use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId,
    JournalEntryId, Money, OrgId, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode,
    SessionId, TenantCtx, TenantId, WireMoney,
};
use aifina_ledger::adapters::periods::{
    ability, authorize_late_posting, dispatch_late_posting_by_decision,
};
use aifina_ledger::application::periods::late_posting_by_decision::{
    LateDocumentPostingOutcome, PostLateDocumentByDecisionCommand,
    post_late_document_with_decision, read_late_posting_by_external_part,
};
use aifina_ledger::application::periods::statutory_posting::{
    PostLateDocumentCommand, post_late_document,
};
use aifina_ledger::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, FxRevalMode, LegSide, ReportingRole,
};
use aifina_ledger::domain::dimensions::{HotDimensionSlots, SubkontoSchema};
use aifina_ledger::domain::journal::{ReconBridgeCode, sealed::SealedGroup};
use aifina_ledger::domain::periods::late_date_decision::{
    LATE_DATE_DECISION_SCHEMA_V2, LATE_DOC_POST_BY_DECISION_CMD, LateDateDecisionOutcome,
    LateDateDecisionPermissions, LateDateResolution, LateDocumentDateDecisionCommand,
    LateDocumentDateDecisionReceipt, LateDocumentPostByDecisionCommand, evaluate_date_decision,
    lookup_decision_for_comparison,
};
use aifina_ledger::domain::periods::late_document_router::CorrectionOrigin;
use aifina_ledger::domain::periods::late_posting_receipt::LateDocumentPostingByDecisionReceipt;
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
use aifina_ledger::ports::periods::{
    LateDocumentDecisionRepository, LockCommand, PeriodRoutingRepository, PinnedPolicyRepository,
};

const NOW_MS: i64 = 1_798_934_400_000; // 2027-01-03T00:00:00Z
const SHA64_PACK: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA64_RULE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn block_on<F: Future>(future: F) -> F::Output {
    let mut fut = Box::pin(future);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match Pin::as_mut(&mut fut).poll(&mut cx) {
        Poll::Ready(val) => val,
        Poll::Pending => panic!("in-memory repository future must not yield Pending"),
    }
}

fn d(iso: &str) -> BusinessDate {
    BusinessDate::parse(iso).expect("valid iso date")
}

fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("valid RUB money")
}

fn wire_rub(minor: i64) -> WireMoney {
    WireMoney::from(rub(minor))
}

fn ctx_for(org_id: OrgId, actor_id: ActorId, role: &str, actor_kind: ActorKind) -> TenantCtx {
    TenantCtx {
        org_id,
        actor_id,
        actor_kind,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: format!("builtin.{role}"),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn full_perms() -> LateDateDecisionPermissions {
    LateDateDecisionPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.period.decide_date",
        "ledger.entry.post",
    ])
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

fn sample_policy() -> PinnedStatutoryPolicy {
    PinnedStatutoryPolicy {
        materiality: rub(500_000),
        simplified: false,
        vat_receipt_cutoff_day: 25,
        vat_deduction_years: 3,
        art54_claim_years: 3,
        pack_sha256: SHA64_PACK.to_owned(),
        rule_snapshot_hash: SHA64_RULE.to_owned(),
        roles: StatutoryAccountRoles {
            operating_expense_code: "44.01".to_owned(),
            operating_income_code: "90.01".to_owned(),
            pnl_expense_code: "91.02".to_owned(),
            pnl_income_code: "91.01".to_owned(),
            equity_expense_code: "84.02".to_owned(),
            equity_income_code: "84.01".to_owned(),
            payable_code: "60.01".to_owned(),
            receivable_code: "62.01".to_owned(),
            vat_input_code: "19.04".to_owned(),
            vat_output_code: "68.02".to_owned(),
            mgmt_expense_code: "M.EXP".to_owned(),
            mgmt_income_code: "M.REV".to_owned(),
            mgmt_payable_code: "M.AP".to_owned(),
            mgmt_receivable_code: "M.AR".to_owned(),
            mgmt_vat_input_code: "M.VAT.IN".to_owned(),
            mgmt_vat_output_code: "M.VAT.OUT".to_owned(),
        },
    }
}

#[derive(Default)]
struct InMemoryLateDecisionRepo {
    book_states: BTreeMap<(BookScope, String), (PeriodLockState, i64)>,
    decisions: BTreeMap<String, LateDocumentDateDecisionReceipt>,
    postings_by_intent: BTreeMap<(String, String), LateDocumentPostingByDecisionReceipt>,
    postings_by_part: BTreeMap<(String, BookScope, String), LateDocumentPostingByDecisionReceipt>,
    committed_groups: Vec<SealedGroup>,
    accounts: BTreeMap<PrefixedUlid, AccountVersion>,
}

type BookStateEntry<'a> = ((BookScope, &'a str), (PeriodLockState, i64));

impl InMemoryLateDecisionRepo {
    fn with_states(states: &[BookStateEntry<'_>]) -> Self {
        let mut repo = Self::default();
        for ((book, month), state) in states {
            repo.book_states
                .insert((*book, (*month).to_owned()), *state);
        }
        repo
    }

    fn set_book_state(&mut self, book: BookScope, month: &str, state: PeriodLockState, epoch: i64) {
        self.book_states
            .insert((book, month.to_owned()), (state, epoch));
    }

    fn store_decision(&mut self, receipt: LateDocumentDateDecisionReceipt) {
        self.decisions
            .insert(receipt.decision_id.as_str().to_owned(), receipt);
    }

    fn reversal_count(&self) -> usize {
        self.committed_groups
            .iter()
            .flat_map(|g| g.identities.iter())
            .filter(|id| id.reversal.is_some())
            .count()
    }

    fn rsbu_revenue_for_month(&self, month: &str) -> i64 {
        let mut total = 0_i64;
        for group in &self.committed_groups {
            for entry in &group.posting.entries {
                if entry.book_code != BookScope::Rsbu {
                    continue;
                }
                let date = entry.occurred_on.unwrap_or(group.posting.occurred_on);
                let m = format!("{:04}-{:02}", date.inner().year(), date.inner().month());
                if m != month {
                    continue;
                }
                for line in &entry.lines {
                    let code = self
                        .accounts
                        .get(&line.leg.account_version_id)
                        .map(|av| av.code.as_str())
                        .unwrap_or("");
                    if code == "90.01" && line.leg.side == LegSide::Credit {
                        total += line.leg.amount.minor;
                    }
                }
            }
        }
        total
    }

    fn rsbu_entries_in_month(&self, month: &str) -> usize {
        self.committed_groups
            .iter()
            .flat_map(|g| {
                g.posting.entries.iter().filter(move |e| {
                    if e.book_code != BookScope::Rsbu {
                        return false;
                    }
                    let date = e.occurred_on.unwrap_or(g.posting.occurred_on);
                    format!("{:04}-{:02}", date.inner().year(), date.inner().month()) == month
                })
            })
            .count()
    }
}

impl JournalRepository for InMemoryLateDecisionRepo {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        Ok(self
            .accounts
            .get(id)
            .cloned()
            .unwrap_or_else(|| make_av(id.clone(), BookScope::Rsbu, "90.01")))
    }

    async fn original_group(
        &mut self,
        _id: &JournalEntryId,
    ) -> Result<SealedGroup, ProblemDetails> {
        Err(ProblemDetails::from_code("aifina.ledger.not_found", "not found").with_status(404))
    }

    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        self.committed_groups.push(group.clone());
        Ok(())
    }
}

impl PinnedPolicyRepository for InMemoryLateDecisionRepo {
    async fn load_statutory_policy(
        &mut self,
        _valid_on: BusinessDate,
    ) -> Result<PinnedStatutoryPolicy, ProblemDetails> {
        Ok(sample_policy())
    }

    async fn resolve_tax_rate(
        &mut self,
        _tax_code: &str,
        _tax_point_date: BusinessDate,
    ) -> Result<PinnedTaxRate, ProblemDetails> {
        Ok(PinnedTaxRate {
            rate: RationalRate::new(22, 100).expect("rate"),
            rounding: RoundingMode::HalfUp,
            rule_version_id: PrefixedUlid::generate("tax").expect("ulid"),
            pack_sha256: SHA64_PACK.to_owned(),
            rule_snapshot_hash: SHA64_RULE.to_owned(),
        })
    }

    async fn load_fiscal_year_tax_state(
        &mut self,
        fiscal_year: i16,
        currency: CurrencyCode,
    ) -> Result<FiscalYearTaxState, ProblemDetails> {
        Ok(FiscalYearTaxState {
            fiscal_year,
            profit_base: Money::new(5_000_000, currency).expect("money"),
            paid_on: d("2027-03-28"),
        })
    }

    async fn read_book_period_state(
        &mut self,
        book: BookScope,
        month: &str,
    ) -> Result<(PeriodLockState, i64), ProblemDetails> {
        Ok(self
            .book_states
            .get(&(book, month.to_owned()))
            .copied()
            .unwrap_or((PeriodLockState::Open, 1)))
    }

    async fn read_tax_period_state(
        &mut self,
        _tax_regime: &str,
        _period: &str,
    ) -> Result<TaxPeriodLockSnapshot, ProblemDetails> {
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
    ) -> Result<AccountVersion, ProblemDetails> {
        let av_id = PrefixedUlid::generate("acv").expect("av id");
        let av = make_av(av_id.clone(), book, code);
        self.accounts.insert(av_id, av.clone());
        Ok(av)
    }
}

impl PeriodRoutingRepository for InMemoryLateDecisionRepo {
    async fn save_statutory_policy(
        &mut self,
        _policy: &PinnedStatutoryPolicy,
        _valid_from: BusinessDate,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn save_fiscal_year_tax_state(
        &mut self,
        _state: &FiscalYearTaxState,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn record_tax_amended_delta(
        &mut self,
        _delta: &AmendedTaxDeltaRecord,
    ) -> Result<(), ProblemDetails> {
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
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn record_buyer_consent(
        &mut self,
        _consent: &BuyerConsentRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn load_buyer_consent(
        &mut self,
        _original_doc_id: &DocumentId,
        _adjustment_doc_id: &DocumentId,
    ) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails> {
        Ok(None)
    }

    async fn record_vat_registration(
        &mut self,
        _record: &VatRegisterRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn record_lot_lineage_edge(
        &mut self,
        _edge: &LotLineageRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn read_lot_lineage(
        &mut self,
        lot_id: &PrefixedUlid,
    ) -> Result<LotLineageGraph, ProblemDetails> {
        Ok(LotLineageGraph {
            lot_id: lot_id.clone(),
            root_node: "wh_root".to_owned(),
            initial_qty: aifina_core::QtyMicro(0),
            transfers: Vec::new(),
            retained: Vec::new(),
        })
    }
}

impl LateDocumentDecisionRepository for InMemoryLateDecisionRepo {
    async fn load_date_decision(
        &mut self,
        decision_id: &PrefixedUlid,
    ) -> Result<Option<LateDocumentDateDecisionReceipt>, ProblemDetails> {
        Ok(self.decisions.get(decision_id.as_str()).cloned())
    }

    async fn find_late_posting_by_intent_key(
        &mut self,
        org_id: &str,
        posting_intent_key: &str,
    ) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
        Ok(self
            .postings_by_intent
            .get(&(org_id.to_owned(), posting_intent_key.to_owned()))
            .cloned())
    }

    async fn find_late_posting_by_external_part(
        &mut self,
        org_id: &str,
        book_code: BookScope,
        external_part_key: &str,
    ) -> Result<Option<LateDocumentPostingByDecisionReceipt>, ProblemDetails> {
        Ok(self
            .postings_by_part
            .get(&(org_id.to_owned(), book_code, external_part_key.to_owned()))
            .cloned())
    }

    async fn record_late_posting_receipt(
        &mut self,
        receipt: &LateDocumentPostingByDecisionReceipt,
    ) -> Result<(), ProblemDetails> {
        self.postings_by_intent.insert(
            (receipt.org_id.clone(), receipt.posting_intent_key.clone()),
            receipt.clone(),
        );
        self.postings_by_part.insert(
            (
                receipt.org_id.clone(),
                receipt.book_code,
                receipt.external_part_key.clone(),
            ),
            receipt.clone(),
        );
        Ok(())
    }
}

fn build_post_cmd(
    posting_intent_key: &str,
    decision: &LateDocumentDateDecisionReceipt,
    recheck_token: &str,
) -> PostLateDocumentByDecisionCommand {
    PostLateDocumentByDecisionCommand {
        decision_cmd: LateDocumentPostByDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            posting_intent_key: posting_intent_key.to_owned(),
            org_id: decision.org_id.clone(),
            actor_id: decision.actor_id.clone(),
            book_code: decision.book_code,
            document_id: decision.document_id.clone(),
            external_part_key: decision.external_part_key.clone(),
            decision_id: decision.decision_id.clone(),
            expected_decision_digest: decision.decision_digest.clone(),
            expected_policy_version: decision.policy_version.clone(),
            expected_period_epoch: decision.bound_period_epoch,
            expected_document_version: decision.expected_document_version.clone(),
            amount: decision.amount,
            reason: decision.reason.clone(),
            recheck_token: recheck_token.to_owned(),
        },
        economic_date: decision.economic_date,
        doc_signed_on: decision.economic_date,
        accepted_on: decision.received_on,
        edo_received_on: None,
        first_open_date: d("2027-01-03"),
        vat_amount: None,
        is_buyer: false,
        hot_slots: HotDimensionSlots::default(),
    }
}

#[test]
fn z162_authorized_december_posting_replay_duplicate_refusal_and_period_change() {
    assert_eq!(
        ability(LATE_DOC_POST_BY_DECISION_CMD),
        Some("ledger.entry.post")
    );

    for (base_m1_revenue, shift_revenue) in [(900_000_i64, 124_000_i64), (1_500_000, 215_000)] {
        let org = OrgId::generate();
        let other_org = OrgId::generate();
        let chief = ActorId::generate();
        let ctx = ctx_for(
            org.clone(),
            chief.clone(),
            "chief_accountant",
            ActorKind::Human,
        );
        let doc_id = DocumentId::generate();
        let part_key = format!("shift-S-{shift_revenue}");

        let mut repo = InMemoryLateDecisionRepo::with_states(&[
            (
                (BookScope::Rsbu, "2026-12"),
                (PeriodLockState::SoftClosed, 2),
            ),
            (
                (BookScope::Mgmt, "2026-12"),
                (PeriodLockState::SoftClosed, 2),
            ),
            ((BookScope::Rsbu, "2027-01"), (PeriodLockState::Open, 1)),
            ((BookScope::Mgmt, "2027-01"), (PeriodLockState::Open, 1)),
        ]);

        // Legacy post_late_document without D1 must fail closed on SoftClosed (0 groups).
        let legacy_err = block_on(post_late_document(
            &mut repo,
            PostLateDocumentCommand {
                document_id: doc_id.clone(),
                economic_date: d("2026-12-30"),
                doc_signed_on: d("2026-12-30"),
                accepted_on: d("2027-01-03"),
                edo_received_on: None,
                first_open_date: d("2027-01-03"),
                net_amount: rub(-shift_revenue),
                vat_amount: None,
                is_buyer: false,
                hot_slots: HotDimensionSlots::default(),
                reason: "legacy without D1".to_owned(),
            },
            NOW_MS,
        ));
        assert!(legacy_err.is_err());
        assert_eq!(repo.committed_groups.len(), 0);

        // 1. Record D1 decision (revenue sign: negative net_amount, no VAT).
        let d1_cmd = LateDocumentDateDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            intent_key: format!("D1-S-{shift_revenue}"),
            org_id: org.as_str().to_owned(),
            actor_id: chief.as_str().to_owned(),
            book_code: BookScope::Rsbu,
            document_id: doc_id.clone(),
            external_part_key: part_key.clone(),
            economic_date: d("2026-12-30"),
            received_on: d("2027-01-03"),
            selected_date: d("2026-12-30"),
            policy_version: "p7".to_owned(),
            reason: "Shift S acquiring settlement confirmed for December".to_owned(),
            expected_period_epoch: 2,
            expected_document_version: "v1".to_owned(),
            amount: wire_rub(-shift_revenue),
            resolution: LateDateResolution::AdmitOriginalPeriod,
            reopen_approval_id: None,
        };
        let d1_out = evaluate_date_decision(
            &d1_cmd,
            org.as_str(),
            chief.as_str(),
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
        assert!(matches!(d1_out, LateDateDecisionOutcome::Recorded { .. }));
        let d1 = d1_out.receipt().clone();
        assert!(!d1.group_confirmed);
        assert!(d1.posting_group_id.is_none());
        repo.store_decision(d1.clone());

        // Before separate posting, M1 remains at base_m1_revenue and 0 late groups exist.
        assert_eq!(repo.committed_groups.len(), 0);
        assert_eq!(
            base_m1_revenue + repo.rsbu_revenue_for_month("2026-12"),
            base_m1_revenue
        );

        // 2. Non-human (AI / Service), unprivileged role, revoked ability, and cross-org callers -> 403.
        let post_cmd = build_post_cmd(&format!("POST-S-{shift_revenue}-1"), &d1, "recheck-1");
        for kind in [ActorKind::Ai, ActorKind::Service] {
            let non_human_ctx = ctx_for(org.clone(), chief.clone(), "chief_accountant", kind);
            assert!(authorize_late_posting(&non_human_ctx, true).is_err());
            let err = block_on(post_late_document_with_decision(
                &mut repo,
                &non_human_ctx,
                full_perms(),
                "p7",
                post_cmd.clone(),
                NOW_MS + 100,
            ))
            .expect_err("non-human must be refused");
            assert_eq!(err.problem.status, 403);
        }
        assert_eq!(repo.committed_groups.len(), 0);

        let viewer_ctx = ctx_for(org.clone(), chief.clone(), "viewer", ActorKind::Human);
        let viewer_err = block_on(post_late_document_with_decision(
            &mut repo,
            &viewer_ctx,
            full_perms(),
            "p7",
            post_cmd.clone(),
            NOW_MS + 100,
        ))
        .expect_err("viewer role must be refused");
        assert_eq!(viewer_err.problem.status, 403);

        let no_post_perms = LateDateDecisionPermissions::from_abilities(&[
            "ledger.entry.read",
            "ledger.period.decide_date",
        ]);
        let revoked_err = block_on(post_late_document_with_decision(
            &mut repo,
            &ctx,
            no_post_perms,
            "p7",
            post_cmd.clone(),
            NOW_MS + 100,
        ))
        .expect_err("missing ledger.entry.post must be refused");
        assert_eq!(revoked_err.problem.status, 403);

        let wrong_org_ctx = ctx_for(
            other_org,
            chief.clone(),
            "chief_accountant",
            ActorKind::Human,
        );
        let cross_org_err = block_on(post_late_document_with_decision(
            &mut repo,
            &wrong_org_ctx,
            full_perms(),
            "p7",
            post_cmd.clone(),
            NOW_MS + 100,
        ))
        .expect_err("cross-org caller must be refused");
        assert_eq!(cross_org_err.problem.status, 403);
        assert_eq!(repo.committed_groups.len(), 0);

        // 3. Authorized human posts via adapter dispatch (JCS wire boundary).
        let payload = serde_json::to_string(&post_cmd).expect("serialize post cmd");
        let (posted_outcome, jcs) = block_on(dispatch_late_posting_by_decision(
            &mut repo,
            &ctx,
            full_perms(),
            "p7",
            &payload,
            NOW_MS + 200,
        ))
        .expect("authorized posting succeeds");
        assert!(matches!(
            posted_outcome,
            LateDocumentPostingOutcome::Posted { .. }
        ));
        assert!(jcs.contains(&format!("\"minor\":\"-{shift_revenue}\"")));
        let r1 = posted_outcome.receipt().clone();
        assert!(r1.is_v2());
        assert_eq!(r1.occurred_on, d("2026-12-30"));
        assert_eq!(r1.target_period, "2026-12");
        assert_eq!(r1.origin, CorrectionOrigin::Operating);
        assert_eq!(r1.recon_bridge_code, ReconBridgeCode::Identical);
        assert_eq!(r1.net_amount, wire_rub(-shift_revenue));
        assert_eq!(r1.nu_amount, wire_rub(shift_revenue));
        assert!(r1.vat_registration_id.is_none());
        assert!(!r1.replayed_without_new_posting);
        assert_eq!(repo.committed_groups.len(), 1);
        assert_eq!(repo.rsbu_revenue_for_month("2026-12"), shift_revenue);

        // Recalculation C2 -> M2 = M1 + shift_revenue, delta = shift_revenue linked to S.
        let m2_revenue = base_m1_revenue + repo.rsbu_revenue_for_month("2026-12");
        assert_eq!(m2_revenue, base_m1_revenue + shift_revenue);
        assert_eq!(m2_revenue - base_m1_revenue, shift_revenue);

        // 4. Dropped response replay with SAME posting_intent_key -> ReplayedStored, 0 new groups.
        let replayed = block_on(post_late_document_with_decision(
            &mut repo,
            &ctx,
            full_perms(),
            "p7",
            post_cmd.clone(),
            NOW_MS + 300,
        ))
        .expect("same key replays stored receipt");
        assert!(matches!(
            replayed,
            LateDocumentPostingOutcome::ReplayedStored { .. }
        ));
        assert!(replayed.receipt().replayed_without_new_posting);
        assert_eq!(replayed.receipt().posting_group_id, r1.posting_group_id);
        assert_eq!(replayed.receipt().entry_id, r1.entry_id);
        assert_eq!(repo.committed_groups.len(), 1);

        // 5. Payload tamper on SAME posting_intent_key -> 409 payload_mismatch, 0 new groups.
        let mut tampered_cmd = post_cmd.clone();
        tampered_cmd.decision_cmd.reason = "tampered reason".to_owned();
        let tamper_err = block_on(post_late_document_with_decision(
            &mut repo,
            &ctx,
            full_perms(),
            "p7",
            tampered_cmd,
            NOW_MS + 350,
        ))
        .expect_err("payload mismatch must fail");
        assert_eq!(tamper_err.problem.status, 409);
        assert_eq!(
            tamper_err.problem.code,
            "aifina.idempotency.payload_mismatch"
        );
        assert_eq!(repo.committed_groups.len(), 1);

        // 6. Second delivery of shift S under a DIFFERENT posting_intent_key -> 409, 0 second sale!
        let second_delivery_cmd =
            build_post_cmd(&format!("POST-S-{shift_revenue}-2"), &d1, "recheck-2");
        let dup_err = block_on(post_late_document_with_decision(
            &mut repo,
            &ctx,
            full_perms(),
            "p7",
            second_delivery_cmd,
            NOW_MS + 400,
        ))
        .expect_err("second delivery under different key must be rejected");
        assert_eq!(dup_err.problem.status, 409);
        assert_eq!(
            dup_err.problem.code,
            "aifina.ledger.external_part_already_posted"
        );
        assert!(dup_err.handoff.is_some());
        assert_eq!(repo.committed_groups.len(), 1);
        assert_eq!(repo.rsbu_revenue_for_month("2026-12"), shift_revenue);

        // 7. Read group by external_part_key returns the exact original posting group.
        let read_back = block_on(read_late_posting_by_external_part(
            &mut repo,
            &ctx,
            full_perms(),
            org.as_str(),
            BookScope::Rsbu,
            &part_key,
        ))
        .expect("authorized reread")
        .expect("group exists for external part");
        assert_eq!(read_back.posting_group_id, r1.posting_group_id);
        assert_eq!(read_back.decision_id, d1.decision_id);
        assert_eq!(read_back.net_amount, wire_rub(-shift_revenue));

        // 8. Attempt to post a fresh shift S2 AFTER period changed (SoftClosed epoch 2 -> HardClosed epoch 3).
        let doc2 = DocumentId::generate();
        let d1_s2_cmd = LateDocumentDateDecisionCommand {
            intent_key: format!("D1-S2-{shift_revenue}"),
            document_id: doc2,
            external_part_key: format!("shift-S2-{shift_revenue}"),
            ..d1_cmd
        };
        let d1_s2 = evaluate_date_decision(
            &d1_s2_cmd,
            org.as_str(),
            chief.as_str(),
            full_perms(),
            "p7",
            PeriodLockState::SoftClosed,
            2,
            d("2027-01-03"),
            None,
            None,
            NOW_MS + 450,
        )
        .expect("D1 for S2 recorded")
        .receipt()
        .clone();
        repo.store_decision(d1_s2.clone());

        // Period changes to HardClosed epoch 3 before S2 is posted.
        repo.set_book_state(BookScope::Rsbu, "2026-12", PeriodLockState::HardClosed, 3);
        let post_s2_cmd = build_post_cmd(&format!("POST-S2-{shift_revenue}"), &d1_s2, "recheck-s2");
        let moved_err = block_on(post_late_document_with_decision(
            &mut repo,
            &ctx,
            full_perms(),
            "p7",
            post_s2_cmd,
            NOW_MS + 500,
        ))
        .expect_err("posting after period change must be rejected");
        assert_eq!(moved_err.problem.status, 409);
        assert_eq!(
            moved_err.problem.code,
            "aifina.ledger.invalid_period_transition"
        );
        let handoff = moved_err.handoff.expect("methodologist handoff");
        assert_eq!(handoff.period_state_unchanged, PeriodLockState::HardClosed);
        assert_eq!(repo.committed_groups.len(), 1);
        assert_eq!(repo.reversal_count(), 0);
    }
}

#[test]
fn z163_hard_close_bfo_seal_two_actor_reopen_and_january_redirect_posting() {
    let org = OrgId::generate();
    let chief = ActorId::generate();
    let owner = ActorId::generate();
    let chief_ctx = ctx_for(
        org.clone(),
        chief.clone(),
        "chief_accountant",
        ActorKind::Human,
    );
    let owner_ctx = ctx_for(org.clone(), owner.clone(), "owner", ActorKind::Human);
    let doc_id = DocumentId::generate();

    // 1. HardClosed on year boundary (Dec 2026 -> Jan 2027): unreopened RedirectOpenPeriod
    //    fails closed with 0 entries written.
    let mut hard_repo = InMemoryLateDecisionRepo::with_states(&[
        (
            (BookScope::Rsbu, "2026-12"),
            (PeriodLockState::HardClosed, 3),
        ),
        (
            (BookScope::Mgmt, "2026-12"),
            (PeriodLockState::HardClosed, 3),
        ),
        ((BookScope::Rsbu, "2027-01"), (PeriodLockState::Open, 1)),
        ((BookScope::Mgmt, "2027-01"), (PeriodLockState::Open, 1)),
    ]);

    let hard_d1_err = evaluate_date_decision(
        &LateDocumentDateDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            intent_key: "D1-hard-jan".to_owned(),
            org_id: org.as_str().to_owned(),
            actor_id: chief.as_str().to_owned(),
            book_code: BookScope::Rsbu,
            document_id: doc_id.clone(),
            external_part_key: "shift-S-hard".to_owned(),
            economic_date: d("2026-12-30"),
            received_on: d("2027-01-03"),
            selected_date: d("2027-01-03"),
            policy_version: "p7".to_owned(),
            reason: "Attempt year-boundary redirect on HardClosed".to_owned(),
            expected_period_epoch: 3,
            expected_document_version: "v1".to_owned(),
            amount: wire_rub(-124_000),
            resolution: LateDateResolution::RedirectOpenPeriod,
            reopen_approval_id: None,
        },
        org.as_str(),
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
    .expect_err("HardClosed year-boundary redirect must be refused at D1");
    assert_eq!(hard_d1_err.problem.status, 409);
    assert_eq!(
        hard_d1_err.problem.code,
        "aifina.ledger.invalid_date_decision"
    );
    assert_eq!(
        hard_d1_err.handoff.expect("handoff").period_state_unchanged,
        PeriodLockState::HardClosed
    );

    // Defense-in-depth: even if a D1 RedirectOpenPeriod receipt was recorded while SoftClosed,
    // posting it after period transitions to HardClosed epoch 3 is refused with 0 entries written.
    let mut d1_redirect_hard = evaluate_date_decision(
        &LateDocumentDateDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            intent_key: "D1-hard-jan-pre".to_owned(),
            org_id: org.as_str().to_owned(),
            actor_id: chief.as_str().to_owned(),
            book_code: BookScope::Rsbu,
            document_id: doc_id.clone(),
            external_part_key: "shift-S-hard".to_owned(),
            economic_date: d("2026-12-30"),
            received_on: d("2027-01-03"),
            selected_date: d("2027-01-03"),
            policy_version: "p7".to_owned(),
            reason: "Recorded while SoftClosed before HardClosed".to_owned(),
            expected_period_epoch: 2,
            expected_document_version: "v1".to_owned(),
            amount: wire_rub(-124_000),
            resolution: LateDateResolution::RedirectOpenPeriod,
            reopen_approval_id: None,
        },
        org.as_str(),
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::SoftClosed,
        2,
        d("2027-01-03"),
        None,
        None,
        NOW_MS,
    )
    .expect("SoftClosed D1 recorded")
    .receipt()
    .clone();
    d1_redirect_hard.bound_period_epoch = 3;
    d1_redirect_hard.period_state_at_decision = PeriodLockState::HardClosed;
    hard_repo.store_decision(d1_redirect_hard.clone());

    let hard_year_boundary_err = block_on(post_late_document_with_decision(
        &mut hard_repo,
        &chief_ctx,
        full_perms(),
        "p7",
        build_post_cmd("POST-hard-jan", &d1_redirect_hard, "recheck-hard"),
        NOW_MS + 100,
    ))
    .expect_err("HardClosed year-boundary redirect without reopen must be refused");
    assert_eq!(hard_year_boundary_err.problem.status, 409);
    assert_eq!(
        hard_year_boundary_err.problem.code,
        "aifina.ledger.invalid_date_decision"
    );
    assert_eq!(hard_repo.committed_groups.len(), 0);
    assert_eq!(hard_repo.rsbu_entries_in_month("2026-12"), 0);

    // 2. BfoApprovedSealed excludes reopening and original-period admission.
    let bfo_err = PeriodLockStateMachine::transition(
        PeriodLockState::BfoApprovedSealed,
        4,
        4,
        PeriodTransition::Reopen {
            approved: true,
            year_sealed: true,
        },
    )
    .expect_err("BfoApprovedSealed must exclude reopen");
    assert_eq!(bfo_err.status, 409);

    // 3. Two-actor reopen: same actor refused, stale epoch refused, valid second actor -> SoftClosed epoch 4.
    let same_actor = LockCommand {
        book_code: BookScope::Rsbu,
        period_date: d("2026-12-30"),
        expected_epoch: 3,
        reason: "Self reopen attempt".to_owned(),
        requester_id: Some(chief.clone()),
        approval_id: None,
    };
    assert!(
        same_actor
            .validate("ledger.period.approve_reopen", &chief_ctx)
            .is_err()
    );

    let second_actor = LockCommand {
        requester_id: Some(chief.clone()),
        ..same_actor
    };
    second_actor
        .validate("ledger.period.approve_reopen", &owner_ctx)
        .expect("second actor approved");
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
    let (reopened_state, reopened_epoch) = PeriodLockStateMachine::transition(
        PeriodLockState::HardClosed,
        3,
        3,
        PeriodTransition::Reopen {
            approved: true,
            year_sealed: false,
        },
    )
    .expect("valid reopen");
    assert_eq!(
        (reopened_state, reopened_epoch),
        (PeriodLockState::SoftClosed, 4)
    );
    hard_repo.set_book_state(BookScope::Rsbu, "2026-12", reopened_state, reopened_epoch);

    // 4. On reopened SoftClosed copy (epoch 4), explicit RedirectOpenPeriod to 2027-01-03 posts
    //    strictly in January and leaves December completely untouched (0 entries in 2026-12).
    let d1_jan_soft = evaluate_date_decision(
        &LateDocumentDateDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            intent_key: "D1-soft-jan".to_owned(),
            org_id: org.as_str().to_owned(),
            actor_id: chief.as_str().to_owned(),
            book_code: BookScope::Rsbu,
            document_id: doc_id,
            external_part_key: "shift-S-jan-copy".to_owned(),
            economic_date: d("2026-12-30"),
            received_on: d("2027-01-03"),
            selected_date: d("2027-01-03"),
            policy_version: "p7".to_owned(),
            reason: "Explicit methodologist route to open January period".to_owned(),
            expected_period_epoch: 4,
            expected_document_version: "v1".to_owned(),
            amount: wire_rub(-124_000),
            resolution: LateDateResolution::RedirectOpenPeriod,
            reopen_approval_id: None,
        },
        org.as_str(),
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::SoftClosed,
        4,
        d("2027-01-03"),
        None,
        None,
        NOW_MS + 200,
    )
    .expect("D1 redirect in SoftClosed recorded")
    .receipt()
    .clone();
    hard_repo.store_decision(d1_jan_soft.clone());

    let jan_posted = block_on(post_late_document_with_decision(
        &mut hard_repo,
        &chief_ctx,
        full_perms(),
        "p7",
        build_post_cmd("POST-soft-jan", &d1_jan_soft, "recheck-jan"),
        NOW_MS + 300,
    ))
    .expect("explicit January redirect posts");
    assert_eq!(jan_posted.receipt().occurred_on, d("2027-01-03"));
    assert_eq!(jan_posted.receipt().target_period, "2027-01");
    assert_eq!(
        jan_posted.receipt().recon_bridge_code,
        ReconBridgeCode::TimingAccrualDiff
    );
    assert_eq!(hard_repo.rsbu_entries_in_month("2026-12"), 0);
    assert_eq!(hard_repo.rsbu_entries_in_month("2027-01"), 1);
    assert_eq!(hard_repo.rsbu_revenue_for_month("2027-01"), 124_000);
}

#[test]
fn z166_deferred_edit_revocation_reread_and_rollback_without_storno() {
    let org = OrgId::generate();
    let chief = ActorId::generate();
    let ctx = ctx_for(
        org.clone(),
        chief.clone(),
        "chief_accountant",
        ActorKind::Human,
    );
    let doc_id = DocumentId::generate();
    let part_key = "device2-shift-S";

    let mut repo = InMemoryLateDecisionRepo::with_states(&[
        (
            (BookScope::Rsbu, "2026-12"),
            (PeriodLockState::SoftClosed, 2),
        ),
        (
            (BookScope::Mgmt, "2026-12"),
            (PeriodLockState::SoftClosed, 2),
        ),
        ((BookScope::Rsbu, "2027-01"), (PeriodLockState::Open, 1)),
        ((BookScope::Mgmt, "2027-01"), (PeriodLockState::Open, 1)),
    ]);

    // Before D1/posting: comparison shows local-v2 vs confirmed-v1, 0 storno.
    let cmp_before = lookup_decision_for_comparison(
        org.as_str(),
        full_perms(),
        org.as_str(),
        &doc_id,
        part_key,
        "local-v2",
        "confirmed-v1",
        None,
        PeriodLockState::SoftClosed,
    )
    .expect("comparison available");
    assert_eq!(cmp_before.local_version, "local-v2");
    assert_eq!(cmp_before.confirmed_version, "confirmed-v1");
    assert_eq!(cmp_before.allowed_next_action, "submit_date_decision");
    assert_eq!(repo.reversal_count(), 0);

    // Record D1 and post once.
    let d1 = evaluate_date_decision(
        &LateDocumentDateDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            intent_key: "D1-device2".to_owned(),
            org_id: org.as_str().to_owned(),
            actor_id: chief.as_str().to_owned(),
            book_code: BookScope::Rsbu,
            document_id: doc_id.clone(),
            external_part_key: part_key.to_owned(),
            economic_date: d("2026-12-30"),
            received_on: d("2027-01-03"),
            selected_date: d("2026-12-30"),
            policy_version: "p7".to_owned(),
            reason: "Deferred edit reconciled after restart".to_owned(),
            expected_period_epoch: 2,
            expected_document_version: "local-v2".to_owned(),
            amount: wire_rub(-124_000),
            resolution: LateDateResolution::AdmitOriginalPeriod,
            reopen_approval_id: None,
        },
        org.as_str(),
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::SoftClosed,
        2,
        d("2027-01-03"),
        None,
        None,
        NOW_MS,
    )
    .expect("D1 recorded")
    .receipt()
    .clone();
    repo.store_decision(d1.clone());

    let post_cmd = build_post_cmd("POST-device2-1", &d1, "recheck-device2");
    let first_post = block_on(post_late_document_with_decision(
        &mut repo,
        &ctx,
        full_perms(),
        "p7",
        post_cmd.clone(),
        NOW_MS + 100,
    ))
    .expect("initial posting succeeds");
    assert_eq!(repo.committed_groups.len(), 1);
    assert_eq!(repo.reversal_count(), 0);

    // Revoke source access -> both comparison and external-part reread close details with 403.
    let revoked_read = LateDateDecisionPermissions::from_abilities(&[
        "ledger.period.decide_date",
        "ledger.entry.post",
    ]);
    let cmp_err = lookup_decision_for_comparison(
        org.as_str(),
        revoked_read,
        org.as_str(),
        &doc_id,
        part_key,
        "local-v2",
        "confirmed-v1",
        Some(&d1),
        PeriodLockState::SoftClosed,
    )
    .expect_err("revoked source access must close comparison");
    assert_eq!(cmp_err.status, 403);

    let read_err = block_on(read_late_posting_by_external_part(
        &mut repo,
        &ctx,
        revoked_read,
        org.as_str(),
        BookScope::Rsbu,
        part_key,
    ))
    .expect_err("revoked source access must close posting group details");
    assert_eq!(read_err.status, 403);
    assert_eq!(read_err.code, "aifina.ledger.source_access_revoked");

    // Restore source access -> reread and replay verify receipt without re-executing posting.
    let reread = block_on(read_late_posting_by_external_part(
        &mut repo,
        &ctx,
        full_perms(),
        org.as_str(),
        BookScope::Rsbu,
        part_key,
    ))
    .expect("restored access can reread")
    .expect("receipt present");
    assert_eq!(
        reread.posting_group_id,
        first_post.receipt().posting_group_id
    );

    let replayed = block_on(post_late_document_with_decision(
        &mut repo,
        &ctx,
        full_perms(),
        "p7",
        post_cmd,
        NOW_MS + 200,
    ))
    .expect("replay after restore returns stored receipt");
    assert!(replayed.receipt().replayed_without_new_posting);
    assert_eq!(repo.committed_groups.len(), 1);
    assert_eq!(repo.reversal_count(), 0);

    // Rollback check: stop a subsequent posting when policy changes (p7 -> p8), verify original
    // document remains intact and ZERO automatic storno entries are added.
    let doc_rollback = DocumentId::generate();
    let d1_rb = evaluate_date_decision(
        &LateDocumentDateDecisionCommand {
            schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
            intent_key: "D1-rollback".to_owned(),
            org_id: org.as_str().to_owned(),
            actor_id: chief.as_str().to_owned(),
            book_code: BookScope::Rsbu,
            document_id: doc_rollback,
            external_part_key: "device2-shift-rollback".to_owned(),
            economic_date: d("2026-12-30"),
            received_on: d("2027-01-03"),
            selected_date: d("2026-12-30"),
            policy_version: "p7".to_owned(),
            reason: "Will be halted by policy p8".to_owned(),
            expected_period_epoch: 2,
            expected_document_version: "local-v3".to_owned(),
            amount: wire_rub(-124_000),
            resolution: LateDateResolution::AdmitOriginalPeriod,
            reopen_approval_id: None,
        },
        org.as_str(),
        chief.as_str(),
        full_perms(),
        "p7",
        PeriodLockState::SoftClosed,
        2,
        d("2027-01-03"),
        None,
        None,
        NOW_MS + 250,
    )
    .expect("D1 recorded")
    .receipt()
    .clone();
    repo.store_decision(d1_rb.clone());

    let halted = block_on(post_late_document_with_decision(
        &mut repo,
        &ctx,
        full_perms(),
        "p8",
        build_post_cmd("POST-rollback", &d1_rb, "recheck-rb"),
        NOW_MS + 300,
    ))
    .expect_err("policy drift p7->p8 must halt posting");
    assert_eq!(halted.problem.status, 409);
    assert_eq!(halted.problem.code, "aifina.ledger.policy_version_drift");
    assert_eq!(
        halted.handoff.expect("handoff").period_state_unchanged,
        PeriodLockState::SoftClosed
    );
    assert_eq!(repo.committed_groups.len(), 1);
    assert_eq!(repo.reversal_count(), 0);

    // Original document S is still intact on reread.
    let still_intact = block_on(read_late_posting_by_external_part(
        &mut repo,
        &ctx,
        full_perms(),
        org.as_str(),
        BookScope::Rsbu,
        part_key,
    ))
    .expect("original reread")
    .expect("original still present");
    assert_eq!(
        still_intact.posting_group_id,
        first_post.receipt().posting_group_id
    );
    // Halted shift was never persisted.
    let halted_absent = block_on(read_late_posting_by_external_part(
        &mut repo,
        &ctx,
        full_perms(),
        org.as_str(),
        BookScope::Rsbu,
        "device2-shift-rollback",
    ))
    .expect("absent reread");
    assert!(halted_absent.is_none());
}
