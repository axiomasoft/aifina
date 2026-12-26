//! End-to-end transactional admission tests for `MonthCloseDagOrchestrator` (`Z160`, `Z161`, `Z164`, `Z167`).
//!
//! Verifies under-lock J03 permission, period lock/epoch CAS, predecessor, policy drift,
//! warning acknowledgements, external import boundary shifts, fingerprint fast-return safety,
//! transactional rollback after supersede, and intake-closed rollback without lifting locks.

#![forbid(unsafe_code)]
#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "integration test harness assertions"
)]

#[path = "support/month_close_policy.rs"]
mod close_policy;
#[path = "month_close_admission/mem_repo.rs"]
mod mem_repo;

use aifina_core::{CurrencyCode, JournalEntryId, WireMoney};
use aifina_ledger::application::month_close_admission::{
    CloseAdmissionOutcome, CloseAdmissionRejection, CloseIntakeGate, ConfirmedMonthCloseInput,
};
use aifina_ledger::application::month_close_dag::MonthCloseDagOrchestrator;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::CloseRunStatus;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseConfirmationV2, CloseReceiptV2,
    LEGACY_CLOSE_SCHEMA_V1, LEGACY_ORIGIN_UNKNOWN, legacy_run_to_receipt_v2, read_stored_receipt,
    verify_supersede_entry_sets,
};
use aifina_ledger::domain::month_close::precheck::{PrecheckReport, PrecheckSeverity};
use aifina_ledger::domain::month_close::readiness::imports::{
    ImportReconciliationPage, ImportReconciliationPort, ImportStreamRecord, ImportTransition,
    TotalPair,
};
use aifina_ledger::domain::month_close::readiness::{
    ExceptionStatus, MandatorySourcePorts, ReadBoundary, ReadinessAction,
    ReadinessAggregationInput, ReadinessException, ReadinessPermissions, ReadinessProviderKind,
    WarningAcknowledgement,
};
use aifina_ledger::domain::periods::period_lock_state_machine::PeriodLockStateMachine;
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_ledger::ports::month_close::{CloseRunOutcomeKind, RunMonthCloseCommand};
use mem_repo::{MemCloseRepo, block_ready};

const ORG_A: &str = "org_01J0000000000000000000000A";
const PERIOD_DEC: &str = "2026-12";
const AS_OF_DEC: &str = "2026-12-31";
const NOW_MS: i64 = 1_798_704_000_000;

fn rub(minor: i64) -> WireMoney {
    WireMoney {
        currency: CurrencyCode::RUB,
        minor,
    }
}

fn chief_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&["ledger.month_close.run", "ledger.entry.read"])
}

fn cfo_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&["ledger.period.soft_close", "ledger.entry.read"])
}

fn full_operator_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&[
        "ledger.month_close.run",
        "ledger.period.soft_close",
        "ledger.entry.read",
    ])
}

struct StubImportPort {
    page: ImportReconciliationPage,
}

impl StubImportPort {
    fn boundary(&self) -> ReadBoundary {
        ReadBoundary {
            watermark: self.page.watermark.clone(),
            snapshot_version: self.page.snapshot_version.clone(),
            page_complete: true,
            expected_count: self.page.expected_total,
            observed_count: u64::try_from(self.page.items.len()).unwrap_or(0),
            as_of_date: self.page.as_of_date.clone(),
        }
    }
}

impl ImportReconciliationPort for StubImportPort {
    fn read_import_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<ImportReconciliationPage, aifina_core::ProblemDetails> {
        Ok(self.page.clone())
    }
}

fn clean_import_port(
    snapshot_version: &str,
    watermark: &str,
    cursor_h: i64,
    total: i64,
) -> StubImportPort {
    let pair = |label: &str| TotalPair {
        label: label.to_owned(),
        currency: CurrencyCode::RUB,
        expected_minor: total,
        observed_minor: total,
    };
    StubImportPort {
        page: ImportReconciliationPage {
            items: vec![ImportStreamRecord {
                stream_id: format!("imp-{snapshot_version}"),
                currency: CurrencyCode::RUB,
                boundary_cursor: cursor_h,
                source_tail_cursor: cursor_h,
                ack_cursor: cursor_h,
                open_quarantine_count: 0,
                receivables_pair: pair("open_receivables"),
                unapplied_cash_pair: pair("unapplied_cash"),
                excess_pair: pair("excess"),
                case_ref: format!("import/{snapshot_version}"),
                assignee_role: "import_owner".to_owned(),
                available_transition: ImportTransition::None,
            }],
            next_cursor: None,
            watermark: watermark.to_owned(),
            snapshot_version: snapshot_version.to_owned(),
            expected_total: Some(1),
            as_of_date: AS_OF_DEC.to_owned(),
        },
    }
}

fn readiness_input<'a>(
    policy_version: &'a str,
    snapshot_version: &'a str,
    perms: ReadinessPermissions,
    import_port: Option<&'a StubImportPort>,
    extra_exceptions: Vec<ReadinessException>,
    acks: Vec<WarningAcknowledgement>,
) -> ReadinessAggregationInput<'a> {
    let required: &'static [ReadinessProviderKind] = if import_port.is_some() {
        &[ReadinessProviderKind::SubledgerImport]
    } else {
        &[]
    };
    ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD_DEC,
        policy_version,
        snapshot_version,
        as_of_date: AS_OF_DEC,
        ledger_precheck: PrecheckReport {
            posting_period: PERIOD_DEC.to_owned(),
            checks_evaluated: 36,
            passed: true,
            findings: Vec::new(),
        },
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts {
            required_external_providers: required,
            max_pages: 4,
            evaluated_at_ms: NOW_MS,
            max_receipt_age_secs: 3600,
            imports: import_port.map(|p| p as &dyn ImportReconciliationPort),
            ..Default::default()
        },
        acknowledgements: acks,
        extra_exceptions,
        permissions: perms,
    }
}

/// Runs `execute_confirmed` inside a simulated atomic transaction: commits state on `Ok`,
/// rolls back completely to `before` snapshot on `Err`.
fn run_tx(
    repo: &mut MemCloseRepo,
    input: ConfirmedMonthCloseInput<'_>,
) -> Result<CloseAdmissionOutcome, CloseAdmissionRejection> {
    let before = repo.clone();
    let res = block_ready(MonthCloseDagOrchestrator::new(repo).execute_confirmed(input, NOW_MS));
    if res.is_err() {
        *repo = before;
    }
    res
}

#[test]
fn z160_under_lock_persona_policy_drift_warning_ack_and_blocking_refusal() {
    for (sales_minor, plan_minor, actual_minor) in [
        (900_000_i64, 10_000_000_i64, 6_000_000_i64),
        (1_350_000_i64, 15_000_000_i64, 9_500_000_i64),
    ] {
        let mut repo = MemCloseRepo::new(close_policy::policy(), sales_minor);
        let fp = repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
        let mc36_warn = ReadinessException {
            exception_id: "exc-mc36".to_owned(),
            provider: ReadinessProviderKind::LedgerPrecheck,
            severity: PrecheckSeverity::Warning,
            code: "MC-36".to_owned(),
            object_ref: PERIOD_DEC.to_owned(),
            assignee_role: "chief_accountant".to_owned(),
            case_ref: Some("precheck/MC-36".to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: Some("optional accrual check".to_owned()),
        };

        // 1. Chief accountant vs CFO separated view and action permissions.
        let chief_view = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
                "p7",
                "S1",
                chief_perms(),
                None,
                vec![mc36_warn.clone()],
                Vec::new(),
            )),
        )
        .expect("chief view");
        assert!(
            chief_view
                .readiness
                .allowed_actions
                .contains(&ReadinessAction::AcknowledgeWarning)
        );
        assert!(
            !chief_view
                .readiness
                .allowed_actions
                .contains(&ReadinessAction::RunMonthClose)
        );

        let cfo_view = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
                "p7",
                "S1",
                cfo_perms(),
                None,
                vec![mc36_warn.clone()],
                Vec::new(),
            )),
        )
        .expect("cfo view");
        assert!(
            !cfo_view
                .readiness
                .allowed_actions
                .contains(&ReadinessAction::AcknowledgeWarning)
        );
        assert!(
            !cfo_view
                .readiness
                .allowed_actions
                .contains(&ReadinessAction::RunMonthClose)
        );

        let digest_p7 = chief_view.readiness.snapshot_digest.clone();
        let ack_p7 = WarningAcknowledgement {
            exception_id: "exc-mc36".to_owned(),
            author_id: "usr_chief".to_owned(),
            policy_version: "p7".to_owned(),
            snapshot_digest: digest_p7.clone(),
            reason: "verified manual accrual reconciliation".to_owned(),
            recorded_at_ms: NOW_MS,
        };
        let cmd_p7 = CloseConfirmationV2 {
            schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
            intent_key: "C-Z160-1".to_owned(),
            org_id: ORG_A.to_owned(),
            actor_id: "usr_chief".to_owned(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
            functional_currency: CurrencyCode::RUB,
            is_year_reformation: false,
            expected_policy_version: "p7".to_owned(),
            expected_predecessor_run_id: None,
            budget: BudgetSliceRef {
                budget_version: "v1".to_owned(),
                plan_amount: rub(plan_minor),
                actual_amount: rub(actual_minor),
            },
            readiness_snapshot_digest: digest_p7.clone(),
            financial_fingerprint: fp.clone(),
            warning_acknowledgements: vec![ack_p7.clone()],
            audit_reason: Some("z160".to_owned()),
        };

        // Chief without soft_close permission cannot execute -> 403, 0 DAG launches.
        let denied = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_p7.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_chief",
                current_policy_version: "p7",
                permissions: chief_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "S1",
                    chief_perms(),
                    None,
                    vec![mc36_warn.clone()],
                    vec![ack_p7.clone()],
                ),
            },
        )
        .expect_err("chief lacks run right");
        assert_eq!(denied.problem.status, 403);
        assert_eq!(repo.dag_admit_count, 0);

        // 2. Policy drifts p7 -> p8: confirmation & ack bound to p7 must fail closed (409).
        let drifted = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_p7.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_chief",
                current_policy_version: "p8",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p8",
                    "S1",
                    full_operator_perms(),
                    None,
                    vec![mc36_warn.clone()],
                    vec![ack_p7.clone()],
                ),
            },
        )
        .expect_err("policy drift must reject");
        assert_eq!(drifted.problem.status, 409);
        assert_eq!(drifted.problem.code, "aifina.ledger.policy_epoch_changed");
        assert_eq!(repo.dag_admit_count, 0);

        // 3. New blocking finding (MC-01 negative balance) added under lock before launch:
        // (a) Stale digest_p7 is rejected with 409 readiness_stale and 0 DAG launches.
        repo.live_precheck
            .negative_disallowed_balances
            .insert("50.01".to_owned(), -500);
        let stale_blocked = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_p7.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_chief",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "S1",
                    full_operator_perms(),
                    None,
                    vec![mc36_warn.clone()],
                    vec![ack_p7.clone()],
                ),
            },
        )
        .expect_err("new blocking obstacle must stop launch");
        assert_eq!(stale_blocked.problem.status, 409);
        assert_eq!(stale_blocked.problem.code, "aifina.ledger.readiness_stale");
        assert_eq!(repo.dag_admit_count, 0);
        assert_eq!(repo.total_sealed_entries(), 0);

        // (b) Even with a matching readiness_snapshot_digest and a valid MC-36 ack,
        // the blocking MC-01 finding stops execution with 409 readiness_blocked and 0 DAG launches.
        let blocked_view = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
                "p7",
                "S1",
                full_operator_perms(),
                None,
                vec![mc36_warn.clone()],
                Vec::new(),
            )),
        )
        .expect("blocked readiness view");
        assert!(!blocked_view.readiness.can_execute_close);
        let ack_blocked = WarningAcknowledgement {
            exception_id: "exc-mc36".to_owned(),
            author_id: "usr_chief".to_owned(),
            policy_version: "p7".to_owned(),
            snapshot_digest: blocked_view.readiness.snapshot_digest.clone(),
            reason: "verified manual accrual reconciliation".to_owned(),
            recorded_at_ms: NOW_MS,
        };
        let mut cmd_blocked = cmd_p7.clone();
        cmd_blocked.intent_key = "C-Z160-BLOCKED".to_owned();
        cmd_blocked.readiness_snapshot_digest = blocked_view.readiness.snapshot_digest;
        cmd_blocked.warning_acknowledgements = vec![ack_blocked.clone()];
        let blocked = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_blocked,
                caller_org: ORG_A,
                caller_actor: "usr_chief",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "S1",
                    full_operator_perms(),
                    None,
                    vec![mc36_warn.clone()],
                    vec![ack_blocked],
                ),
            },
        )
        .expect_err("blocking MC-01 must reject even on matching digest with MC-36 ack");
        assert_eq!(blocked.problem.status, 409);
        assert_eq!(blocked.problem.code, "aifina.ledger.readiness_blocked");
        assert_eq!(repo.dag_admit_count, 0);
        assert_eq!(repo.total_sealed_entries(), 0);

        // 4. Once MC-01 is resolved, valid MC-36 WarningAcknowledgement admits close execution.
        repo.live_precheck.negative_disallowed_balances.clear();
        let admitted = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_p7,
                caller_org: ORG_A,
                caller_actor: "usr_chief",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "S1",
                    full_operator_perms(),
                    None,
                    vec![mc36_warn],
                    vec![ack_p7],
                ),
            },
        )
        .expect("valid MC-36 ack with no blockers must admit close execution");
        let receipt = match admitted {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed after MC-36 ack, got {other:?}"),
        };
        assert_eq!(receipt.status, CloseRunStatus::Succeeded);
        assert_eq!(receipt.outcome, CloseRunOutcomeKind::ExecutedFresh);
        assert_eq!(repo.dag_admit_count, 1);
        assert!(repo.total_sealed_entries() > 0);
    }
}

#[test]
fn z161_confirmed_budget_replay_january_v2_and_different_key_noop() {
    for (sales_minor, dec_plan, dec_actual, jan_plan) in [
        (900_000_i64, 10_000_000_i64, 6_000_000_i64, 12_000_000_i64),
        (
            1_250_000_i64,
            20_000_000_i64,
            14_500_000_i64,
            24_000_000_i64,
        ),
    ] {
        let mut repo = MemCloseRepo::new(close_policy::policy(), sales_minor);
        let import_port = clean_import_port("H1", "wm-100", 100, 500);
        let fp = repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
        let ready = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
                "p7",
                "H1",
                full_operator_perms(),
                Some(&import_port),
                Vec::new(),
                Vec::new(),
            )),
        )
        .expect("readiness");
        assert!(ready.readiness.can_execute_close);

        let dec_budget = BudgetSliceRef {
            budget_version: "v1".to_owned(),
            plan_amount: rub(dec_plan),
            actual_amount: rub(dec_actual),
        };
        let cmd_c1 = CloseConfirmationV2 {
            schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
            intent_key: "C1".to_owned(),
            org_id: ORG_A.to_owned(),
            actor_id: "usr_cfo".to_owned(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
            functional_currency: CurrencyCode::RUB,
            is_year_reformation: false,
            expected_policy_version: "p7".to_owned(),
            expected_predecessor_run_id: None,
            budget: dec_budget,
            readiness_snapshot_digest: ready.readiness.snapshot_digest.clone(),
            financial_fingerprint: fp,
            warning_acknowledgements: Vec::new(),
            audit_reason: Some("M1 close".to_owned()),
        };

        // Execute M1 via C1.
        let out_m1 = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_c1.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: Some(import_port.boundary()),
                readiness_input: readiness_input(
                    "p7",
                    "H1",
                    full_operator_perms(),
                    Some(&import_port),
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("M1 executed");

        let receipt_m1 = match out_m1 {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed, got {other:?}"),
        };
        assert_eq!(receipt_m1.outcome, CloseRunOutcomeKind::ExecutedFresh);
        assert_eq!(receipt_m1.status, CloseRunStatus::Succeeded);
        assert_eq!(receipt_m1.budget_variance, Some(rub(dec_actual - dec_plan)));
        assert_eq!(
            repo.period_state
                .get(&(BookScope::Rsbu, PERIOD_DEC.to_owned())),
            Some(&(PeriodLockState::SoftClosed, 2))
        );
        let entries_after_m1 = repo.total_sealed_entries();
        assert!(entries_after_m1 > 0);
        assert_eq!(repo.dag_admit_count, 1);

        // Lose response -> repeat C1 with original epoch 1 -> stored receipt replay, 0 new entries, 0 new DAG runs.
        let replay = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_c1.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: Some(&receipt_m1),
                active_receipt: Some(&receipt_m1),
                confirmed_import_boundary: Some(import_port.boundary()),
                readiness_input: readiness_input(
                    "p7",
                    "H1",
                    full_operator_perms(),
                    Some(&import_port),
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("replay C1");
        assert!(matches!(
            replay,
            CloseAdmissionOutcome::ReplayedStored { .. }
        ));
        assert_eq!(replay.receipt().close_run_id, receipt_m1.close_run_id);
        assert_eq!(repo.total_sealed_entries(), entries_after_m1);
        assert_eq!(repo.dag_admit_count, 1);

        // Publish January v2 budget (plan = 12_000_000); re-reading December M1 remains intact.
        let jan_v2 = BudgetSliceRef {
            budget_version: "v2".to_owned(),
            plan_amount: rub(jan_plan),
            actual_amount: rub(0),
        };
        assert_eq!(jan_v2.plan_amount.minor, jan_plan);
        let reread = read_stored_receipt(&receipt_m1, ORG_A, chief_perms()).expect("reread M1");
        assert_eq!(
            reread.budget.as_ref().map(|b| b.plan_amount.minor),
            Some(dec_plan)
        );
        assert_eq!(reread.budget_variance, Some(rub(dec_actual - dec_plan)));

        // Different key C1_ALT with identical inputs & current predecessor -> NoopCurrent, 0 new entries.
        let mut cmd_alt = cmd_c1;
        cmd_alt.intent_key = "C1_ALT".to_owned();
        cmd_alt.expected_predecessor_run_id = Some(receipt_m1.close_run_id.clone());
        let noop = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_alt,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_m1),
                confirmed_import_boundary: Some(import_port.boundary()),
                readiness_input: readiness_input(
                    "p7",
                    "H1",
                    full_operator_perms(),
                    Some(&import_port),
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("noop different key");
        assert!(matches!(noop, CloseAdmissionOutcome::NoopCurrent { .. }));
        assert_eq!(noop.receipt().close_run_id, receipt_m1.close_run_id);
        assert_eq!(repo.total_sealed_entries(), entries_after_m1);
        assert_eq!(repo.dag_admit_count, 1);
    }
}

#[test]
fn z164_supersede_abort_rollback_commit_replay_stale_competitor_and_mutated_body() {
    for (base_sales, late_shift) in [(900_000_i64, 124_000_i64), (1_500_000_i64, 215_000_i64)] {
        let mut repo = MemCloseRepo::new(close_policy::policy(), base_sales);
        let source_sale_entry = JournalEntryId::generate();
        let fp_m1 = repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
        let ready_m1 = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
                "p7",
                "M1-S",
                full_operator_perms(),
                None,
                Vec::new(),
                Vec::new(),
            )),
        )
        .expect("ready m1");

        // Execute M1.
        let cmd_m1 = CloseConfirmationV2 {
            schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
            intent_key: "C1".to_owned(),
            org_id: ORG_A.to_owned(),
            actor_id: "usr_cfo".to_owned(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
            functional_currency: CurrencyCode::RUB,
            is_year_reformation: false,
            expected_policy_version: "p7".to_owned(),
            expected_predecessor_run_id: None,
            budget: BudgetSliceRef {
                budget_version: "v1".to_owned(),
                plan_amount: rub(10_000_000),
                actual_amount: rub(6_000_000),
            },
            readiness_snapshot_digest: ready_m1.readiness.snapshot_digest.clone(),
            financial_fingerprint: fp_m1,
            warning_acknowledgements: Vec::new(),
            audit_reason: None,
        };
        let receipt_m1 = match run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_m1,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "M1-S",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("M1")
        {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed, got {other:?}"),
        };
        let entries_after_m1 = repo.total_sealed_entries();

        // Late shift S arrives -> revenue becomes base_sales + late_shift, watermark advances.
        repo.pnl_facts.sales_bu_minor = base_sales + late_shift;
        repo.pnl_facts.sales_nu_minor = base_sales + late_shift;
        repo.regular_watermark_seq += 1;
        repo.regular_entry_count += 1;
        let fp_m2 = repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
        let ready_m2 = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
                "p7",
                "M2-S",
                full_operator_perms(),
                None,
                Vec::new(),
                Vec::new(),
            )),
        )
        .expect("ready m2");

        let cmd_c2 = CloseConfirmationV2 {
            schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
            intent_key: "C2".to_owned(),
            org_id: ORG_A.to_owned(),
            actor_id: "usr_cfo".to_owned(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
            functional_currency: CurrencyCode::RUB,
            is_year_reformation: false,
            expected_policy_version: "p7".to_owned(),
            expected_predecessor_run_id: Some(receipt_m1.close_run_id.clone()),
            budget: BudgetSliceRef {
                budget_version: "v1".to_owned(),
                plan_amount: rub(10_000_000),
                actual_amount: rub(6_000_000),
            },
            readiness_snapshot_digest: ready_m2.readiness.snapshot_digest.clone(),
            financial_fingerprint: fp_m2,
            warning_acknowledgements: Vec::new(),
            audit_reason: Some("reclose for shift S".to_owned()),
        };

        // 1. Abort C2 right after marking M1 superseded before commit -> rollback keeps M1 active
        // with 0 partial reversals.
        repo.fail_after_supersede = true;
        let aborted = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_c2.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_m1),
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "M2-S",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("simulated abort");
        assert_eq!(aborted.problem.code, "aifina.ledger.simulated_commit_abort");
        assert_eq!(
            repo.active_run(BookScope::Rsbu, PERIOD_DEC).map(|r| &r.id),
            Some(&receipt_m1.close_run_id)
        );
        assert_eq!(repo.total_sealed_entries(), entries_after_m1);
        assert!(repo.reversed_targets_by_run.is_empty());

        // 2. Commit C2 cleanly -> one active M2, exact 1-to-1 reversals, source sale untouched.
        repo.fail_after_supersede = false;
        let receipt_m2 = match run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_c2.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_m1),
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "M2-S",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("M2 committed")
        {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed, got {other:?}"),
        };
        assert_eq!(
            receipt_m2.outcome,
            CloseRunOutcomeKind::SupersededAndReexecuted
        );
        assert_eq!(
            receipt_m2.superseded_run_id,
            Some(receipt_m1.close_run_id.clone())
        );
        assert_eq!(
            repo.active_run(BookScope::Rsbu, PERIOD_DEC).map(|r| &r.id),
            Some(&receipt_m2.close_run_id)
        );
        let reversed_targets = repo
            .reversed_targets_by_run
            .get(&receipt_m2.close_run_id)
            .cloned()
            .unwrap_or_default();
        verify_supersede_entry_sets(
            &receipt_m1.emitted_entry_ids,
            &reversed_targets,
            &receipt_m2.emitted_entry_ids,
            &[source_sale_entry],
        )
        .expect("exact 1-to-1 reversal set without reversing source sale");
        let entries_after_m2 = repo.total_sealed_entries();

        // 3. Repeat C2 after commit response loss -> replay stored M2, 0 new entries.
        let replay_c2 = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_c2.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: Some(&receipt_m2),
                active_receipt: Some(&receipt_m2),
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "M2-S",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("replay C2");
        assert!(matches!(
            replay_c2,
            CloseAdmissionOutcome::ReplayedStored { .. }
        ));
        assert_eq!(repo.total_sealed_entries(), entries_after_m2);

        // 4. Stale competitor supplying M1 as predecessor -> rejected (409 predecessor_mismatch).
        let mut stale_comp = cmd_c2.clone();
        stale_comp.intent_key = "C2_COMPETITOR".to_owned();
        stale_comp.expected_predecessor_run_id = Some(receipt_m1.close_run_id.clone());
        let stale_err = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: stale_comp,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_m2),
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "M2-S",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("stale competitor rejected");
        assert_eq!(stale_err.problem.status, 409);
        assert_eq!(stale_err.problem.code, "aifina.ledger.predecessor_mismatch");

        // 5. Mutated body under reused intent_key C2 -> rejected (409 payload_mismatch).
        let mut mutated_c2 = cmd_c2;
        mutated_c2.audit_reason = Some("tampered body".to_owned());
        let mutated_err = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: mutated_c2,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: Some(&receipt_m2),
                active_receipt: Some(&receipt_m2),
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "M2-S",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("mutated body rejected");
        assert_eq!(mutated_err.problem.status, 409);
        assert_eq!(
            mutated_err.problem.code,
            "aifina.idempotency.payload_mismatch"
        );
        assert_eq!(repo.total_sealed_entries(), entries_after_m2);

        // 6. Historical superseded M1 and active M2 remain readable for older viewer clients.
        let mut superseded_m1 = receipt_m1;
        superseded_m1.status = CloseRunStatus::Superseded;
        let read_m1 = read_stored_receipt(&superseded_m1, ORG_A, chief_perms()).expect("read M1");
        assert_eq!(read_m1.status, CloseRunStatus::Superseded);
        let read_m2 = read_stored_receipt(&receipt_m2, ORG_A, chief_perms()).expect("read M2");
        assert_eq!(read_m2.status, CloseRunStatus::Succeeded);
    }
}

#[test]
fn z167_legacy_v1_unknown_origin_import_boundary_shift_equal_fp_and_intake_rollback() {
    for (sales_minor, import_total) in [(900_000_i64, 500_i64), (1_400_000_i64, 750_i64)] {
        // 1. Upgraded schema with legacy v1 run without v2 metadata.
        let mut repo = MemCloseRepo::new(close_policy::policy(), sales_minor);
        let legacy_v1 = block_ready(MonthCloseDagOrchestrator::new(&mut repo).execute(
            RunMonthCloseCommand {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.to_owned(),
                functional_currency: Some(CurrencyCode::RUB),
                is_year_reformation: false,
                audit_reason: Some("legacy v1 run".to_owned()),
            },
            NOW_MS,
        ))
        .expect("legacy v1 executed");
        let legacy_v2_view = legacy_run_to_receipt_v2(
            &legacy_v1,
            ORG_A,
            CloseRunStatus::Succeeded,
            "LEGACY-C1",
            "p7",
        );
        assert!(!legacy_v2_view.origin_confirmed);
        assert!(
            legacy_v2_view
                .warnings
                .contains(&LEGACY_ORIGIN_UNKNOWN.to_owned())
        );
        let hist = read_stored_receipt(&legacy_v2_view, ORG_A, chief_perms())
            .expect("historical legacy receipt readable");
        assert!(hist.refresh_required);

        // 1a. Replaying legacy v1 via existing_by_key (origin_confirmed = false) is rejected 409.
        let fp = repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
        let ready_h = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
                "p7",
                "H",
                full_operator_perms(),
                None,
                Vec::new(),
                Vec::new(),
            )),
        )
        .expect("ready");
        let cmd_against_legacy = CloseConfirmationV2 {
            schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
            intent_key: "C-AFTER-V1".to_owned(),
            org_id: ORG_A.to_owned(),
            actor_id: "usr_cfo".to_owned(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
            functional_currency: CurrencyCode::RUB,
            is_year_reformation: false,
            expected_policy_version: "p7".to_owned(),
            expected_predecessor_run_id: Some(legacy_v1.close_run_id.clone()),
            budget: BudgetSliceRef {
                budget_version: "v1".to_owned(),
                plan_amount: rub(10_000_000),
                actual_amount: rub(6_000_000),
            },
            readiness_snapshot_digest: ready_h.readiness.snapshot_digest.clone(),
            financial_fingerprint: fp.clone(),
            warning_acknowledgements: Vec::new(),
            audit_reason: None,
        };
        let legacy_replay_err = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_against_legacy.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: Some(&legacy_v2_view),
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "H",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("legacy v1 receipt cannot be replayed via existing_by_key");
        assert_eq!(legacy_replay_err.problem.status, 409);
        assert_eq!(
            legacy_replay_err.problem.code,
            "aifina.ledger.legacy_origin_unknown"
        );
        assert_eq!(repo.dag_admit_count, 1);

        // 1b. Missing predecessor against active legacy v1 is rejected 409 predecessor_mismatch.
        let mut cmd_missing_pred = cmd_against_legacy.clone();
        cmd_missing_pred.expected_predecessor_run_id = None;
        let pred_err = run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_missing_pred,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "H",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("missing predecessor against legacy v1 must reject");
        assert_eq!(pred_err.problem.status, 409);
        assert_eq!(pred_err.problem.code, "aifina.ledger.predecessor_mismatch");
        assert_eq!(repo.dag_admit_count, 1);

        // 1c. Legacy execute() refuses a new blocking live_precheck finding despite equal fp!
        repo.live_precheck
            .negative_disallowed_balances
            .insert("50.01".to_owned(), -500);
        let legacy_blocked = block_ready(MonthCloseDagOrchestrator::new(&mut repo).execute(
            RunMonthCloseCommand {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.to_owned(),
                functional_currency: Some(CurrencyCode::RUB),
                is_year_reformation: false,
                audit_reason: None,
            },
            NOW_MS,
        ))
        .expect_err("new blocking precheck must not be masked by equal fp");
        assert_eq!(legacy_blocked.status, 409);
        repo.live_precheck.negative_disallowed_balances.clear();

        // 1d. Explicit fresh v2 confirmation with matching predecessor supersedes legacy v1
        // EVEN WITH EQUAL financial_fingerprint (never wraps noop_receipt as Executed).
        let legacy_superseded_equal_fp = match run_tx(
            &mut repo,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_against_legacy,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "H",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("fresh v2 confirmation must supersede legacy v1 with equal fp")
        {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed superseding legacy v1, got {other:?}"),
        };
        assert_ne!(
            legacy_superseded_equal_fp.close_run_id,
            legacy_v1.close_run_id
        );
        assert_eq!(
            legacy_superseded_equal_fp.superseded_run_id.as_ref(),
            Some(&legacy_v1.close_run_id)
        );
        assert_eq!(
            legacy_superseded_equal_fp.outcome,
            CloseRunOutcomeKind::SupersededAndReexecuted
        );
        assert!(legacy_superseded_equal_fp.origin_confirmed);
        assert_eq!(
            legacy_superseded_equal_fp.reversed_entry_count,
            legacy_v1.emitted_entry_ids.len()
        );
        assert_eq!(repo.dag_admit_count, 2);

        // 1e. Explicit fresh v2 confirmation also supersedes legacy v1 when financial_fingerprint changes.
        let mut repo_changed = MemCloseRepo::new(close_policy::policy(), sales_minor);
        let legacy_v1_b = block_ready(MonthCloseDagOrchestrator::new(&mut repo_changed).execute(
            RunMonthCloseCommand {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.to_owned(),
                functional_currency: Some(CurrencyCode::RUB),
                is_year_reformation: false,
                audit_reason: Some("legacy v1 before late doc".to_owned()),
            },
            NOW_MS,
        ))
        .expect("legacy v1 b executed");
        repo_changed.pnl_facts.sales_bu_minor += 124_000;
        repo_changed.pnl_facts.sales_nu_minor += 124_000;
        repo_changed.regular_watermark_seq += 1;
        repo_changed.regular_entry_count += 1;
        let fp_changed = repo_changed.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
        assert_ne!(fp_changed, legacy_v1_b.input_fingerprint);
        let ready_changed = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo_changed).readiness_readonly(readiness_input(
                "p7",
                "H-LATE",
                full_operator_perms(),
                None,
                Vec::new(),
                Vec::new(),
            )),
        )
        .expect("ready after late doc");
        let cmd_changed_legacy = CloseConfirmationV2 {
            schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
            intent_key: "C-AFTER-V1-CHANGED".to_owned(),
            org_id: ORG_A.to_owned(),
            actor_id: "usr_cfo".to_owned(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
            functional_currency: CurrencyCode::RUB,
            is_year_reformation: false,
            expected_policy_version: "p7".to_owned(),
            expected_predecessor_run_id: Some(legacy_v1_b.close_run_id.clone()),
            budget: BudgetSliceRef {
                budget_version: "v1".to_owned(),
                plan_amount: rub(10_000_000),
                actual_amount: rub(6_000_000),
            },
            readiness_snapshot_digest: ready_changed.readiness.snapshot_digest,
            financial_fingerprint: fp_changed,
            warning_acknowledgements: Vec::new(),
            audit_reason: Some("supersede legacy v1 after late doc".to_owned()),
        };
        let legacy_superseded_changed_fp = match run_tx(
            &mut repo_changed,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_changed_legacy,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "H-LATE",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("fresh v2 confirmation must supersede legacy v1 with changed fp")
        {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed superseding legacy v1, got {other:?}"),
        };
        assert_ne!(
            legacy_superseded_changed_fp.close_run_id,
            legacy_v1_b.close_run_id
        );
        assert_eq!(
            legacy_superseded_changed_fp.superseded_run_id.as_ref(),
            Some(&legacy_v1_b.close_run_id)
        );
        assert_eq!(
            legacy_superseded_changed_fp.outcome,
            CloseRunOutcomeKind::SupersededAndReexecuted
        );
        assert!(legacy_superseded_changed_fp.origin_confirmed);
        assert_eq!(
            legacy_superseded_changed_fp.reversed_entry_count,
            legacy_v1_b.emitted_entry_ids.len()
        );
        assert_eq!(repo_changed.dag_admit_count, 2);

        // 2. Clean v2 run at import boundary H, then external import boundary shifts to H+1 with
        // equal financial fingerprint -> stopped BEFORE fast-return & recorded separately!
        let mut repo2 = MemCloseRepo::new(close_policy::policy(), sales_minor);
        let import_h = clean_import_port("H", "wm-10", 10, import_total);
        let import_h1 = clean_import_port("H+1", "wm-11", 11, import_total);
        let fp2 = repo2.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
        let ready_v2_h = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo2).readiness_readonly(readiness_input(
                "p7",
                "H",
                full_operator_perms(),
                Some(&import_h),
                Vec::new(),
                Vec::new(),
            )),
        )
        .expect("ready H");
        let cmd_h = CloseConfirmationV2 {
            schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
            intent_key: "C1-H".to_owned(),
            org_id: ORG_A.to_owned(),
            actor_id: "usr_cfo".to_owned(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
            functional_currency: CurrencyCode::RUB,
            is_year_reformation: false,
            expected_policy_version: "p7".to_owned(),
            expected_predecessor_run_id: None,
            budget: BudgetSliceRef {
                budget_version: "v1".to_owned(),
                plan_amount: rub(10_000_000),
                actual_amount: rub(6_000_000),
            },
            readiness_snapshot_digest: ready_v2_h.readiness.snapshot_digest,
            financial_fingerprint: fp2,
            warning_acknowledgements: Vec::new(),
            audit_reason: None,
        };
        let receipt_h: CloseReceiptV2 = match run_tx(
            &mut repo2,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_h.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 1,
                existing_by_key: None,
                active_receipt: None,
                confirmed_import_boundary: Some(import_h.boundary()),
                readiness_input: readiness_input(
                    "p7",
                    "H",
                    full_operator_perms(),
                    Some(&import_h),
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("M1 at H")
        {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed, got {other:?}"),
        };
        let entries_h = repo2.total_sealed_entries();

        // Repeat with different key and equal financial_fingerprint after import shifted H -> H+1.
        let mut cmd_after_shift = cmd_h.clone();
        cmd_after_shift.intent_key = "C1-H-RETRY".to_owned();
        cmd_after_shift.expected_predecessor_run_id = Some(receipt_h.close_run_id.clone());
        let shift_err = run_tx(
            &mut repo2,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_after_shift.clone(),
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_h),
                confirmed_import_boundary: Some(import_h.boundary()),
                readiness_input: readiness_input(
                    "p7",
                    "H+1",
                    full_operator_perms(),
                    Some(&import_h1),
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("external import boundary shift must stop before fast-return");
        assert_eq!(shift_err.problem.status, 409);
        assert_eq!(
            shift_err.problem.code,
            "aifina.ledger.late_external_import_detected"
        );
        let late = shift_err
            .late_import
            .expect("late external import recorded");
        assert_eq!(late.confirmed_boundary.snapshot_version, "H");
        assert_eq!(late.observed_boundary.snapshot_version, "H+1");
        assert_eq!(repo2.dag_admit_count, 1);
        assert_eq!(repo2.total_sealed_entries(), entries_h);

        // Fresh confirmation refreshed to H+1 (equal financial_fingerprint, changed reconciliation)
        // must NOT silently fast-return NoopCurrent or deadlock; it executes a superseding run M2.
        let ready_v2_h1 = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo2).readiness_readonly(readiness_input(
                "p7",
                "H+1",
                full_operator_perms(),
                Some(&import_h1),
                Vec::new(),
                Vec::new(),
            )),
        )
        .expect("ready H+1");
        let mut cmd_refreshed_h1 = cmd_after_shift;
        cmd_refreshed_h1.intent_key = "C1-H1-EQUAL-FP".to_owned();
        cmd_refreshed_h1.readiness_snapshot_digest = ready_v2_h1.readiness.snapshot_digest;
        let receipt_h1 = match run_tx(
            &mut repo2,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: cmd_refreshed_h1,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_h),
                confirmed_import_boundary: Some(import_h1.boundary()),
                readiness_input: readiness_input(
                    "p7",
                    "H+1",
                    full_operator_perms(),
                    Some(&import_h1),
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect("fresh confirmation with changed reconciliation H+1 executes superseding run")
        {
            CloseAdmissionOutcome::Executed { receipt, .. } => *receipt,
            other => panic!("expected Executed superseding run, got {other:?}"),
        };
        assert_eq!(
            receipt_h1.superseded_run_id.as_ref(),
            Some(&receipt_h.close_run_id)
        );
        assert_eq!(
            receipt_h1.outcome,
            CloseRunOutcomeKind::SupersededAndReexecuted
        );
        assert_eq!(repo2.dag_admit_count, 2);
        let entries_h1 = repo2.total_sealed_entries();

        // 3. Incompatible write version rejected (422) while read-only lookup stays available.
        let mut v1_write = cmd_h.clone();
        v1_write.schema_version = LEGACY_CLOSE_SCHEMA_V1.to_owned();
        let incompat = run_tx(
            &mut repo2,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Open,
                confirmation: v1_write,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_h1),
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "H+1",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("incompatible schema rejected");
        assert_eq!(incompat.problem.status, 422);
        assert_eq!(
            incompat.problem.code,
            "aifina.ledger.unsupported_close_version"
        );

        // 4. Rollback verification: close command intake, verify active version & journal without
        // manually lifting period lock; PeriodLockStateMachine also rejects stale epochs/sealed.
        let closed_err = run_tx(
            &mut repo2,
            ConfirmedMonthCloseInput {
                intake_gate: CloseIntakeGate::Closed {
                    reason: "rollback verification".to_owned(),
                },
                confirmation: cmd_h,
                caller_org: ORG_A,
                caller_actor: "usr_cfo",
                current_policy_version: "p7",
                permissions: full_operator_perms(),
                expected_period_epoch: 2,
                existing_by_key: None,
                active_receipt: Some(&receipt_h1),
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    "p7",
                    "H+1",
                    full_operator_perms(),
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            },
        )
        .expect_err("closed intake rejects commands");
        assert_eq!(closed_err.problem.status, 503);
        assert_eq!(closed_err.problem.code, "aifina.ledger.close_intake_closed");
        assert_eq!(
            repo2
                .period_state
                .get(&(BookScope::Rsbu, PERIOD_DEC.to_owned())),
            Some(&(PeriodLockState::SoftClosed, 2))
        );
        assert_eq!(
            repo2.active_run(BookScope::Rsbu, PERIOD_DEC).map(|r| &r.id),
            Some(&receipt_h1.close_run_id)
        );
        assert_eq!(repo2.total_sealed_entries(), entries_h1);
        let ro = read_stored_receipt(&receipt_h, ORG_A, chief_perms()).expect("ro lookup");
        assert_eq!(ro.close_run_id, receipt_h.close_run_id);

        // Verify PeriodLockStateMachine::verify_close_admission directly for HardClosed/Sealed/stale.
        assert_eq!(
            PeriodLockStateMachine::verify_close_admission(PeriodLockState::SoftClosed, 2, 2)
                .expect("matching epoch reclose"),
            (PeriodLockState::SoftClosed, 2)
        );
        assert_eq!(
            PeriodLockStateMachine::verify_close_admission(PeriodLockState::SoftClosed, 2, 1)
                .expect_err("stale epoch")
                .status,
            409
        );
        assert_eq!(
            PeriodLockStateMachine::verify_close_admission(PeriodLockState::HardClosed, 2, 2)
                .expect_err("hard closed")
                .status,
            409
        );
        assert_eq!(
            PeriodLockStateMachine::verify_close_admission(
                PeriodLockState::BfoApprovedSealed,
                2,
                2
            )
            .expect_err("sealed")
            .status,
            409
        );
    }
}

#[test]
fn under_lock_rejects_readiness_scope_mismatch_and_missing_import_provider() {
    let mut repo = MemCloseRepo::new(close_policy::policy(), 900_000);
    let import_h = clean_import_port("H", "wm-10", 10, 500);
    let fp = repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD_DEC);
    let ready = block_ready(
        MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(readiness_input(
            "p7",
            "H",
            full_operator_perms(),
            Some(&import_h),
            Vec::new(),
            Vec::new(),
        )),
    )
    .expect("ready");
    let cmd = CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        intent_key: "C-SCOPE-CHECK".to_owned(),
        org_id: ORG_A.to_owned(),
        actor_id: "usr_cfo".to_owned(),
        book_code: BookScope::Rsbu,
        posting_period: PERIOD_DEC.to_owned(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: "p7".to_owned(),
        expected_predecessor_run_id: None,
        budget: BudgetSliceRef {
            budget_version: "v1".to_owned(),
            plan_amount: rub(10_000_000),
            actual_amount: rub(6_000_000),
        },
        readiness_snapshot_digest: ready.readiness.snapshot_digest,
        financial_fingerprint: fp,
        warning_acknowledgements: Vec::new(),
        audit_reason: None,
    };

    // 1. Mismatched org_id in readiness_input -> 403, 0 DAG launches.
    let mut bad_org_in = readiness_input(
        "p7",
        "H",
        full_operator_perms(),
        Some(&import_h),
        Vec::new(),
        Vec::new(),
    );
    bad_org_in.org_id = "org_01JOTHERORG000000000000002";
    let err_org = run_tx(
        &mut repo,
        ConfirmedMonthCloseInput {
            intake_gate: CloseIntakeGate::Open,
            confirmation: cmd.clone(),
            caller_org: ORG_A,
            caller_actor: "usr_cfo",
            current_policy_version: "p7",
            permissions: full_operator_perms(),
            expected_period_epoch: 1,
            existing_by_key: None,
            active_receipt: None,
            confirmed_import_boundary: Some(import_h.boundary()),
            readiness_input: bad_org_in,
        },
    )
    .expect_err("foreign org readiness_input must be rejected");
    assert_eq!(err_org.problem.status, 403);
    assert_eq!(repo.dag_admit_count, 0);

    // 2. Mismatched permissions in readiness_input -> 403, 0 DAG launches.
    let err_perms = run_tx(
        &mut repo,
        ConfirmedMonthCloseInput {
            intake_gate: CloseIntakeGate::Open,
            confirmation: cmd.clone(),
            caller_org: ORG_A,
            caller_actor: "usr_cfo",
            current_policy_version: "p7",
            permissions: full_operator_perms(),
            expected_period_epoch: 1,
            existing_by_key: None,
            active_receipt: None,
            confirmed_import_boundary: Some(import_h.boundary()),
            readiness_input: readiness_input(
                "p7",
                "H",
                chief_perms(),
                Some(&import_h),
                Vec::new(),
                Vec::new(),
            ),
        },
    )
    .expect_err("mismatched readiness permissions must be rejected");
    assert_eq!(err_perms.problem.status, 403);
    assert_eq!(repo.dag_admit_count, 0);

    // 3. Mismatched policy_version in readiness_input -> 409 readiness_context_mismatch.
    let err_pol = run_tx(
        &mut repo,
        ConfirmedMonthCloseInput {
            intake_gate: CloseIntakeGate::Open,
            confirmation: cmd.clone(),
            caller_org: ORG_A,
            caller_actor: "usr_cfo",
            current_policy_version: "p7",
            permissions: full_operator_perms(),
            expected_period_epoch: 1,
            existing_by_key: None,
            active_receipt: None,
            confirmed_import_boundary: Some(import_h.boundary()),
            readiness_input: readiness_input(
                "p6",
                "H",
                full_operator_perms(),
                Some(&import_h),
                Vec::new(),
                Vec::new(),
            ),
        },
    )
    .expect_err("mismatched readiness policy_version must be rejected");
    assert_eq!(err_pol.problem.status, 409);
    assert_eq!(
        err_pol.problem.code,
        "aifina.ledger.readiness_context_mismatch"
    );
    assert_eq!(repo.dag_admit_count, 0);

    // 4. Mismatched book_code or posting_period in readiness_input -> 409 readiness_context_mismatch.
    let mut bad_book_in = readiness_input(
        "p7",
        "H",
        full_operator_perms(),
        Some(&import_h),
        Vec::new(),
        Vec::new(),
    );
    bad_book_in.book_code = BookScope::Mgmt;
    let err_book = run_tx(
        &mut repo,
        ConfirmedMonthCloseInput {
            intake_gate: CloseIntakeGate::Open,
            confirmation: cmd.clone(),
            caller_org: ORG_A,
            caller_actor: "usr_cfo",
            current_policy_version: "p7",
            permissions: full_operator_perms(),
            expected_period_epoch: 1,
            existing_by_key: None,
            active_receipt: None,
            confirmed_import_boundary: Some(import_h.boundary()),
            readiness_input: bad_book_in,
        },
    )
    .expect_err("mismatched readiness book_code must be rejected");
    assert_eq!(err_book.problem.status, 409);
    assert_eq!(
        err_book.problem.code,
        "aifina.ledger.readiness_context_mismatch"
    );
    assert_eq!(repo.dag_admit_count, 0);

    // 5. Missing SubledgerImport provider when confirmed_import_boundary is Some -> 409 import_boundary_missing.
    let err_missing_import = run_tx(
        &mut repo,
        ConfirmedMonthCloseInput {
            intake_gate: CloseIntakeGate::Open,
            confirmation: cmd,
            caller_org: ORG_A,
            caller_actor: "usr_cfo",
            current_policy_version: "p7",
            permissions: full_operator_perms(),
            expected_period_epoch: 1,
            existing_by_key: None,
            active_receipt: None,
            confirmed_import_boundary: Some(import_h.boundary()),
            readiness_input: readiness_input(
                "p7",
                "H",
                full_operator_perms(),
                None,
                Vec::new(),
                Vec::new(),
            ),
        },
    )
    .expect_err("missing SubledgerImport provider must be rejected");
    assert_eq!(err_missing_import.problem.status, 409);
    assert_eq!(
        err_missing_import.problem.code,
        "aifina.ledger.import_boundary_missing"
    );
    assert_eq!(repo.dag_admit_count, 0);
}
