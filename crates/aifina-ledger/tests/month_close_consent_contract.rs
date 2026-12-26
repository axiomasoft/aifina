//! Contract tests for versioned v2 month-close consent and receipts (`J05a` / `Z160` `Z161` `Z164` `Z167`).

use aifina_core::Money;
use aifina_core::{CurrencyCode, JournalEntryId, PrefixedUlid, WireMoney};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseAdmissionDecision, CloseConfirmationV2,
    CloseReceiptV2, LEGACY_CLOSE_SCHEMA_V1, LEGACY_ORIGIN_UNKNOWN, legacy_run_to_receipt_v2,
    read_stored_receipt, reject_incompatible_write_version, validate_close_confirmation,
    verify_supersede_entry_sets,
};
use aifina_ledger::domain::month_close::precheck::{
    PrecheckFinding, PrecheckReport, PrecheckSeverity,
};
use aifina_ledger::domain::month_close::readiness::{
    ExceptionStatus, MonthCloseReadinessV2, ProviderReadinessSnapshot, ProviderState, ReadBoundary,
    ReadinessException, ReadinessPermissions, ReadinessProviderKind, WarningAcknowledgement,
    apply_warning_acknowledgement, evaluate_readiness,
};
use aifina_ledger::domain::month_close::{CloseRunStatus, gen_close_id};
use aifina_ledger::ports::month_close::{
    CloseRunOutcomeKind, MonthCloseReceipt, RunMonthCloseCommand,
};

fn chief_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ])
}

fn viewer_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&["ledger.entry.read"])
}

fn cfo_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&["ledger.entry.read", "ledger.period.soft_close"])
}

fn money_rub(minor: i64) -> WireMoney {
    WireMoney {
        currency: CurrencyCode::RUB,
        minor,
    }
}

fn dec_budget() -> BudgetSliceRef {
    BudgetSliceRef {
        budget_version: "v1".to_owned(),
        plan_amount: money_rub(10_000_000),
        actual_amount: money_rub(6_000_000),
    }
}

fn jan_budget() -> BudgetSliceRef {
    BudgetSliceRef {
        budget_version: "v2".to_owned(),
        plan_amount: money_rub(12_000_000),
        actual_amount: money_rub(0),
    }
}

#[expect(clippy::expect_used, reason = "test fixture builder")]
fn readiness_slice(
    policy: &str,
    snapshot_version: &str,
    exceptions: Vec<ReadinessException>,
    acks: Vec<WarningAcknowledgement>,
) -> MonthCloseReadinessV2 {
    let provider = ProviderReadinessSnapshot {
        provider: ReadinessProviderKind::LedgerPrecheck,
        required: true,
        policy_version: policy.to_owned(),
        boundary: ReadBoundary {
            watermark: format!("wm:{snapshot_version}"),
            snapshot_version: snapshot_version.to_owned(),
            page_complete: true,
            expected_count: Some(36),
            observed_count: 36,
            as_of_date: "2026-12-31".to_owned(),
        },
        state: if exceptions.is_empty() {
            ProviderState::ConfirmedZero
        } else {
            ProviderState::HasFindings {
                blocking_count: u32::try_from(
                    exceptions
                        .iter()
                        .filter(|e| e.severity == PrecheckSeverity::Blocking)
                        .count(),
                )
                .unwrap_or(0),
                warning_count: u32::try_from(
                    exceptions
                        .iter()
                        .filter(|e| e.severity == PrecheckSeverity::Warning)
                        .count(),
                )
                .unwrap_or(0),
            }
        },
        count: u64::try_from(exceptions.len()).unwrap_or(0),
        case_ref: Some("ledger.month_close".to_owned()),
        assignee_role: "chief_accountant".to_owned(),
        details_redacted: false,
    };
    evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        policy,
        snapshot_version,
        vec![provider],
        exceptions,
        acks,
        chief_perms(),
    )
    .expect("readiness fixture")
}

fn confirmation(
    intent_key: &str,
    policy: &str,
    predecessor: Option<PrefixedUlid>,
    readiness: &MonthCloseReadinessV2,
    budget: BudgetSliceRef,
    fp: &str,
    acks: Vec<WarningAcknowledgement>,
) -> CloseConfirmationV2 {
    CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        org_id: "org_01JA".to_owned(),
        actor_id: "act_cfo".to_owned(),
        book_code: BookScope::Rsbu,
        posting_period: "2026-12".to_owned(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: policy.to_owned(),
        expected_predecessor_run_id: predecessor,
        budget,
        readiness_snapshot_digest: readiness.snapshot_digest.clone(),
        financial_fingerprint: fp.to_owned(),
        warning_acknowledgements: acks,
        audit_reason: Some("month close confirmation".to_owned()),
    }
}

#[expect(clippy::expect_used, reason = "test fixture builder")]
fn receipt_from_cmd(
    cmd: &CloseConfirmationV2,
    run_id: PrefixedUlid,
    superseded: Option<PrefixedUlid>,
    status: CloseRunStatus,
    emitted: Vec<JournalEntryId>,
    reversed_count: usize,
) -> CloseReceiptV2 {
    let variance = cmd
        .budget
        .variance_amount(cmd.functional_currency)
        .expect("variance fixture");
    let body_digest = cmd.body_digest().expect("body digest fixture");
    let composite_input_digest = cmd
        .composite_input_digest()
        .expect("composite digest fixture");
    CloseReceiptV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        origin_confirmed: true,
        receipt_id: format!("rcp_{}", cmd.intent_key),
        intent_key: cmd.intent_key.clone(),
        org_id: cmd.org_id.clone(),
        body_digest,
        composite_input_digest,
        financial_fingerprint: cmd.financial_fingerprint.clone(),
        close_run_id: run_id,
        superseded_run_id: superseded,
        status,
        outcome: if reversed_count > 0 {
            CloseRunOutcomeKind::SupersededAndReexecuted
        } else {
            CloseRunOutcomeKind::ExecutedFresh
        },
        policy_version: cmd.expected_policy_version.clone(),
        budget: Some(cmd.budget.clone()),
        budget_variance: Some(variance),
        readiness_snapshot_digest: Some(cmd.readiness_snapshot_digest.clone()),
        reversed_entry_count: reversed_count,
        emitted_entry_ids: emitted,
        replayed_without_new_run: false,
        refresh_required: false,
        warnings: vec![],
    }
}

#[test]
fn z160_policy_drift_warning_ack_and_blocking_refusal() {
    let warn_exc = ReadinessException {
        exception_id: "ex-mc36".to_owned(),
        provider: ReadinessProviderKind::LedgerPrecheck,
        severity: PrecheckSeverity::Warning,
        code: "MC-36".to_owned(),
        object_ref: "doc_w".to_owned(),
        assignee_role: "chief_accountant".to_owned(),
        case_ref: None,
        finding_ref: None,
        status: ExceptionStatus::Open,
        resolution_note: Some("advisory".to_owned()),
    };
    let mut r_p7 = readiness_slice("p7", "s1", vec![warn_exc.clone()], vec![]);
    let ack_p7 = WarningAcknowledgement {
        exception_id: "ex-mc36".to_owned(),
        author_id: "act_chief".to_owned(),
        policy_version: "p7".to_owned(),
        snapshot_digest: r_p7.snapshot_digest.clone(),
        reason: "reviewed advisory".to_owned(),
        recorded_at_ms: 1_798_700_000_000,
    };
    apply_warning_acknowledgement(&mut r_p7, ack_p7.clone(), chief_perms()).expect("ack ok");
    assert!(r_p7.can_execute_close);

    // Policy drift p7 -> p8 rejects old confirmation before write.
    let cmd_p7 = confirmation(
        "k-z160",
        "p7",
        None,
        &r_p7,
        dec_budget(),
        "fp-1",
        vec![ack_p7.clone()],
    );
    let err_drift = validate_close_confirmation(
        &cmd_p7,
        &r_p7,
        "org_01JA",
        "act_cfo",
        "p8",
        cfo_perms(),
        None,
        None,
        None,
    )
    .expect_err("policy drift must fail");
    assert_eq!(err_drift.code, "aifina.ledger.policy_epoch_changed");

    // Viewer cannot execute close, only read stored receipts.
    let err_perm = validate_close_confirmation(
        &cmd_p7,
        &r_p7,
        "org_01JA",
        "act_cfo",
        "p7",
        viewer_perms(),
        None,
        None,
        None,
    )
    .expect_err("viewer cannot run close");
    assert_eq!(err_perm.status, 403);

    // Adding a blocking finding prevents launch even with valid MC-36 warning ack.
    let block_exc = ReadinessException {
        exception_id: "ex-mc12".to_owned(),
        provider: ReadinessProviderKind::LedgerPrecheck,
        severity: PrecheckSeverity::Blocking,
        code: "MC-12".to_owned(),
        object_ref: "2026-12".to_owned(),
        assignee_role: "chief_accountant".to_owned(),
        case_ref: None,
        finding_ref: None,
        status: ExceptionStatus::Open,
        resolution_note: Some("imbalance 100".to_owned()),
    };
    let r_blocked = readiness_slice("p7", "s2", vec![warn_exc, block_exc], vec![]);
    let fresh_ack = WarningAcknowledgement {
        exception_id: "ex-mc36".to_owned(),
        author_id: "act_chief".to_owned(),
        policy_version: "p7".to_owned(),
        snapshot_digest: r_blocked.snapshot_digest.clone(),
        reason: "still ok".to_owned(),
        recorded_at_ms: 1_798_700_000_000,
    };
    let cmd_blocked = confirmation(
        "k-z160-b",
        "p7",
        None,
        &r_blocked,
        dec_budget(),
        "fp-1",
        vec![fresh_ack],
    );
    let err_block = validate_close_confirmation(
        &cmd_blocked,
        &r_blocked,
        "org_01JA",
        "act_cfo",
        "p7",
        cfo_perms(),
        None,
        None,
        None,
    )
    .expect_err("blocking finding forbids run");
    assert_eq!(err_block.code, "aifina.ledger.readiness_blocked");
}

#[test]
fn z161_budget_variance_replay_and_different_key_noop() {
    let dec = dec_budget();
    let jan = jan_budget();
    assert_eq!(
        dec.variance_amount(CurrencyCode::RUB).expect("dec").minor,
        -4_000_000
    );
    assert_eq!(jan.plan_amount.minor, 12_000_000);

    let r1 = readiness_slice("p7", "m1", vec![], vec![]);
    let c1 = confirmation("C1", "p7", None, &r1, dec, "fp-m1", vec![]);
    assert!(matches!(
        validate_close_confirmation(
            &c1,
            &r1,
            "org_01JA",
            "act_cfo",
            "p7",
            cfo_perms(),
            None,
            None,
            None
        )
        .expect("c1 fresh"),
        CloseAdmissionDecision::ExecuteNew {
            predecessor_run_id: None,
            ..
        }
    ));

    let m1_id = gen_close_id("mcr").expect("m1");
    let e1 = JournalEntryId::generate();
    let stored = receipt_from_cmd(
        &c1,
        m1_id.clone(),
        None,
        CloseRunStatus::Succeeded,
        vec![e1],
        0,
    );
    assert_eq!(
        stored.budget_variance.as_ref().expect("var").minor,
        -4_000_000
    );

    // Lost response -> retry C1 returns stored receipt with 0 new runs.
    match validate_close_confirmation(
        &c1,
        &r1,
        "org_01JA",
        "act_cfo",
        "p7",
        cfo_perms(),
        Some(&m1_id),
        Some(&stored),
        Some(&stored),
    )
    .expect("c1 replay")
    {
        CloseAdmissionDecision::ReplayStoredReceipt { receipt } => {
            assert!(receipt.replayed_without_new_run);
            assert_eq!(receipt.close_run_id, m1_id);
        }
        other => panic!("expected replay, got {other:?}"),
    }

    // Viewer reads stored receipt without run permission or confirming a new run.
    let read_only = read_stored_receipt(&stored, "org_01JA", viewer_perms()).expect("read receipt");
    assert!(read_only.replayed_without_new_run);
    assert_eq!(read_only.close_run_id, m1_id);

    // Different key with identical inputs -> NoopExistingCurrent (0 extra entries).
    let c1_other = confirmation(
        "C1-ALT",
        "p7",
        Some(m1_id.clone()),
        &r1,
        dec_budget(),
        "fp-m1",
        vec![],
    );
    assert!(matches!(
        validate_close_confirmation(
            &c1_other,
            &r1,
            "org_01JA",
            "act_cfo",
            "p7",
            cfo_perms(),
            Some(&m1_id),
            None,
            Some(&stored),
        )
        .expect("noop"),
        CloseAdmissionDecision::NoopExistingCurrent { .. }
    ));

    // Canonical wire format preserves L0 string Money (no floats/numbers).
    let jcs = c1.to_jcs().expect("jcs");
    assert!(jcs.contains(r#""planAmount":{"currency":"RUB","minor":"10000000"}"#));
    assert!(jcs.contains(r#""actualAmount":{"currency":"RUB","minor":"6000000"}"#));
}

#[test]
fn z164_predecessor_guard_mutated_body_and_supersede_entry_sets() {
    let r1 = readiness_slice("p7", "m1", vec![], vec![]);
    let m1_id = gen_close_id("mcr").expect("m1");
    let m2_id = gen_close_id("mcr").expect("m2");
    let prior_e = JournalEntryId::generate();
    let repl_e = JournalEntryId::generate();
    let sale_e = JournalEntryId::generate();

    // C2 replaces M1 -> M2.
    let c2 = confirmation(
        "C2",
        "p7",
        Some(m1_id.clone()),
        &r1,
        dec_budget(),
        "fp-m2",
        vec![],
    );
    let r_m2 = receipt_from_cmd(
        &c2,
        m2_id.clone(),
        Some(m1_id.clone()),
        CloseRunStatus::Succeeded,
        vec![repl_e.clone()],
        1,
    );

    // Mutated body under same key C2 is rejected (409 payload mismatch).
    let mut c2_mutated = c2.clone();
    c2_mutated.budget.actual_amount = money_rub(6_124_000);
    let err_mut = validate_close_confirmation(
        &c2_mutated,
        &r1,
        "org_01JA",
        "act_cfo",
        "p7",
        cfo_perms(),
        Some(&m2_id),
        Some(&r_m2),
        Some(&r_m2),
    )
    .expect_err("mutated body must fail");
    assert_eq!(err_mut.code, "aifina.idempotency.payload_mismatch");

    // Concurrent stale attempt expecting M1 while active is M2 is rejected.
    let c_stale = confirmation(
        "C3",
        "p7",
        Some(m1_id.clone()),
        &r1,
        dec_budget(),
        "fp-m3",
        vec![],
    );
    let err_pred = validate_close_confirmation(
        &c_stale,
        &r1,
        "org_01JA",
        "act_cfo",
        "p7",
        cfo_perms(),
        Some(&m2_id),
        None,
        Some(&r_m2),
    )
    .expect_err("stale predecessor must fail");
    assert_eq!(err_pred.code, "aifina.ledger.predecessor_mismatch");

    // Superseded M1 receipt remains readable.
    let c1 = confirmation("C1", "p7", None, &r1, dec_budget(), "fp-m1", vec![]);
    let r_m1_sup = receipt_from_cmd(
        &c1,
        m1_id,
        None,
        CloseRunStatus::Superseded,
        vec![prior_e.clone()],
        0,
    );
    let read_sup =
        read_stored_receipt(&r_m1_sup, "org_01JA", viewer_perms()).expect("read superseded");
    assert_eq!(read_sup.status, CloseRunStatus::Superseded);

    // Exact 1-to-1 reversal set without touching source sale passes; duplicate/sale reversal fails.
    verify_supersede_entry_sets(
        std::slice::from_ref(&prior_e),
        std::slice::from_ref(&prior_e),
        std::slice::from_ref(&repl_e),
        std::slice::from_ref(&sale_e),
    )
    .expect("exact 1-to-1 supersede");
    assert_eq!(
        verify_supersede_entry_sets(
            std::slice::from_ref(&prior_e),
            &[prior_e.clone(), prior_e.clone()],
            std::slice::from_ref(&repl_e),
            std::slice::from_ref(&sale_e),
        )
        .expect_err("dup reversal")
        .code,
        "aifina.ledger.duplicate_reversal"
    );
    assert_eq!(
        verify_supersede_entry_sets(
            std::slice::from_ref(&sale_e),
            std::slice::from_ref(&sale_e),
            std::slice::from_ref(&repl_e),
            std::slice::from_ref(&sale_e),
        )
        .expect_err("sale reversal")
        .code,
        "aifina.ledger.source_sale_reversed"
    );
}

#[test]
fn z167_legacy_v1_unknown_origin_readiness_drift_with_equal_fp_and_rollback() {
    // Incompatible write version rejected before write (Проверка возврата).
    let err_ver =
        reject_incompatible_write_version(LEGACY_CLOSE_SCHEMA_V1).expect_err("v1 write denied");
    assert_eq!(err_ver.code, "aifina.ledger.unsupported_close_version");
    assert_eq!(err_ver.status, 422);

    // Legacy v1 receipt downgrade keeps historical receipt readable with origin_confirmed=false.
    let legacy_id = gen_close_id("mcr").expect("legacy");
    let legacy_cmd = RunMonthCloseCommand {
        book_code: BookScope::Rsbu,
        posting_period: "2026-12".to_owned(),
        functional_currency: Some(CurrencyCode::RUB),
        is_year_reformation: false,
        audit_reason: Some("legacy".to_owned()),
    };
    let legacy_cmd_json = serde_json::to_string(&legacy_cmd).expect("legacy json");
    assert!(!legacy_cmd_json.contains("readinessSnapshotDigest"));

    let legacy_receipt = MonthCloseReceipt {
        close_run_id: legacy_id.clone(),
        outcome: CloseRunOutcomeKind::ExecutedFresh,
        input_fingerprint: "fp-same".to_owned(),
        superseded_run_id: None,
        reversed_entry_count: 0,
        emitted_entry_ids: vec![JournalEntryId::generate()],
        pbu18_rounded_terms_count: 0,
        pbu18_identity_residual: Money::new(0, CurrencyCode::RUB).expect("zero"),
        precheck: PrecheckReport {
            posting_period: "2026-12".to_owned(),
            checks_evaluated: 36,
            passed: true,
            findings: Vec::<PrecheckFinding>::new(),
        },
    };
    let downgraded = legacy_run_to_receipt_v2(
        &legacy_receipt,
        "org_01JA",
        CloseRunStatus::Succeeded,
        "C-LEG",
        "p7",
    );
    assert!(!downgraded.origin_confirmed);
    assert!(downgraded.refresh_required);
    assert!(
        downgraded
            .warnings
            .contains(&LEGACY_ORIGIN_UNKNOWN.to_owned())
    );
    let hist = read_stored_receipt(&downgraded, "org_01JA", viewer_perms()).expect("read legacy");
    assert_eq!(hist.close_run_id, legacy_id);

    // Replay write against legacy v1 origin fails closed.
    let r1 = readiness_slice("p7", "s1", vec![], vec![]);
    let c_leg = confirmation("C-LEG", "p7", None, &r1, dec_budget(), "fp-same", vec![]);
    let err_leg = validate_close_confirmation(
        &c_leg,
        &r1,
        "org_01JA",
        "act_cfo",
        "p7",
        cfo_perms(),
        Some(&legacy_id),
        Some(&downgraded),
        Some(&downgraded),
    )
    .expect_err("legacy replay denied");
    assert_eq!(err_leg.code, "aifina.ledger.legacy_origin_unknown");

    // Equal financial fingerprint BUT changed reconciliation snapshot stops noop fast-path!
    let c1 = confirmation("C1", "p7", None, &r1, dec_budget(), "fp-same", vec![]);
    let m1_id = gen_close_id("mcr").expect("m1");
    let stored_m1 = receipt_from_cmd(
        &c1,
        m1_id.clone(),
        None,
        CloseRunStatus::Succeeded,
        vec![],
        0,
    );
    let r2 = readiness_slice("p7", "s2-new-reconciliation", vec![], vec![]);
    let c2 = confirmation(
        "C2",
        "p7",
        Some(m1_id.clone()),
        &r2,
        dec_budget(),
        "fp-same",
        vec![],
    );
    let err_drift = validate_close_confirmation(
        &c2,
        &r2,
        "org_01JA",
        "act_cfo",
        "p7",
        cfo_perms(),
        Some(&m1_id),
        None,
        Some(&stored_m1),
    )
    .expect_err("equal fp with changed readiness must stop noop");
    assert_eq!(err_drift.code, "aifina.ledger.readiness_changed_since_run");
}
