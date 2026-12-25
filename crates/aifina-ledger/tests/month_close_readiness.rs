//! Contract tests for `MonthCloseReadinessV2` (Z158, Z159, Z160, and v1/v2 compatibility).

use aifina_ledger::domain::month_close::precheck::{
    PrecheckFinding, PrecheckReport, PrecheckSeverity,
};
use aifina_ledger::domain::month_close::readiness::{
    ExceptionStatus, LEGACY_V1_MISSING_COMPLETENESS, ProviderReadinessSnapshot, ProviderState,
    READINESS_SCHEMA_V2, ReadBoundary, ReadinessAction, ReadinessException, ReadinessPermissions,
    ReadinessProviderKind, WarningAcknowledgement, apply_warning_acknowledgement,
    evaluate_readiness, legacy_precheck_to_readiness_v2, validate_readiness_v2,
};

fn boundary(
    watermark: &str,
    snap: &str,
    complete: bool,
    expected: Option<u64>,
    observed: u64,
) -> ReadBoundary {
    ReadBoundary {
        watermark: watermark.to_owned(),
        snapshot_version: snap.to_owned(),
        page_complete: complete,
        expected_count: expected,
        observed_count: observed,
        as_of_date: "2026-12-31".to_owned(),
    }
}

fn provider(
    kind: ReadinessProviderKind,
    policy: &str,
    b: ReadBoundary,
    state: ProviderState,
    count: u64,
    case_ref: Option<&str>,
) -> ProviderReadinessSnapshot {
    ProviderReadinessSnapshot {
        provider: kind,
        required: true,
        policy_version: policy.to_owned(),
        boundary: b,
        state,
        count,
        case_ref: case_ref.map(ToOwned::to_owned),
        assignee_role: kind.default_assignee_role().to_owned(),
        details_redacted: false,
    }
}

fn exc(
    id: &str,
    provider: ReadinessProviderKind,
    severity: PrecheckSeverity,
    code: &str,
    object_ref: &str,
    status: ExceptionStatus,
) -> ReadinessException {
    ReadinessException {
        exception_id: id.to_owned(),
        provider,
        severity,
        code: code.to_owned(),
        object_ref: object_ref.to_owned(),
        assignee_role: provider.default_assignee_role().to_owned(),
        case_ref: Some(format!("case:{id}")),
        finding_ref: None,
        status,
        resolution_note: None,
    }
}

#[test]
fn z158_distinguishes_three_causes_new_slice_and_unavailable_not_zero() {
    let chief = ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ]);

    // Initial slice H: 1 draft, 1 expected shift, 1 import excess (499 vs 500 -> diff -1).
    let providers = vec![
        provider(
            ReadinessProviderKind::DocumentDrafts,
            "p7",
            boundary("doc-seq-10", "H", true, Some(1), 1),
            ProviderState::HasFindings {
                blocking_count: 1,
                warning_count: 0,
            },
            1,
            Some("draft:doc_1"),
        ),
        provider(
            ReadinessProviderKind::ShiftHandover,
            "p7",
            boundary("shift-seq-5", "H", true, Some(1), 1),
            ProviderState::HasFindings {
                blocking_count: 1,
                warning_count: 0,
            },
            1,
            Some("shift:sh_1"),
        ),
        provider(
            ReadinessProviderKind::SubledgerImport,
            "p7",
            boundary("imp-H", "H", true, Some(500), 499),
            ProviderState::HasFindings {
                blocking_count: 1,
                warning_count: 0,
            },
            1,
            Some("import:excess-1"),
        ),
    ];
    let exceptions = vec![
        exc(
            "ex-draft",
            ReadinessProviderKind::DocumentDrafts,
            PrecheckSeverity::Blocking,
            "DRAFT_UNPOSTED",
            "doc_1",
            ExceptionStatus::Open,
        ),
        exc(
            "ex-shift",
            ReadinessProviderKind::ShiftHandover,
            PrecheckSeverity::Blocking,
            "SHIFT_PENDING",
            "sh_1",
            ExceptionStatus::Open,
        ),
        exc(
            "ex-imp",
            ReadinessProviderKind::SubledgerImport,
            PrecheckSeverity::Blocking,
            "EXCESS_MISMATCH",
            "imp_H",
            ExceptionStatus::Open,
        ),
    ];

    let r1 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H",
        providers,
        exceptions,
        vec![],
        chief,
    )
    .expect("readiness");
    assert!(!r1.can_execute_close);
    assert!(!r1.all_required_complete);
    assert_eq!(r1.exceptions.len(), 3);
    assert_eq!(r1.exceptions[0].assignee_role, "accountant");
    assert_eq!(r1.exceptions[1].assignee_role, "shift_owner");
    assert_eq!(r1.exceptions[2].assignee_role, "import_owner");
    assert!(!r1.allowed_actions.contains(&ReadinessAction::RunMonthClose));

    // Only fresh reconciliation on H clears the -1 import diff.
    let cleared = vec![
        provider(
            ReadinessProviderKind::DocumentDrafts,
            "p7",
            boundary("doc-seq-10", "H", true, Some(0), 0),
            ProviderState::ConfirmedZero,
            0,
            None,
        ),
        provider(
            ReadinessProviderKind::ShiftHandover,
            "p7",
            boundary("shift-seq-5", "H", true, Some(0), 0),
            ProviderState::ConfirmedZero,
            0,
            None,
        ),
        provider(
            ReadinessProviderKind::SubledgerImport,
            "p7",
            boundary("imp-H", "H", true, Some(500), 500),
            ProviderState::Clear,
            0,
            None,
        ),
    ];
    let r2 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H",
        cleared,
        vec![],
        vec![],
        chief,
    )
    .expect("cleared readiness");
    assert!(r2.can_execute_close);
    assert!(r2.all_required_complete);
    assert!(r2.allowed_actions.contains(&ReadinessAction::RunMonthClose));

    // Fact H+1 yields a distinct snapshot digest (previous slice cannot be reused).
    let h_plus_1 = vec![
        provider(
            ReadinessProviderKind::DocumentDrafts,
            "p7",
            boundary("doc-seq-10", "H+1", true, Some(0), 0),
            ProviderState::ConfirmedZero,
            0,
            None,
        ),
        provider(
            ReadinessProviderKind::ShiftHandover,
            "p7",
            boundary("shift-seq-5", "H+1", true, Some(0), 0),
            ProviderState::ConfirmedZero,
            0,
            None,
        ),
        provider(
            ReadinessProviderKind::SubledgerImport,
            "p7",
            boundary("imp-H+1", "H+1", true, Some(501), 500),
            ProviderState::IncompletePage {
                observed_count: 500,
                expected_count: Some(501),
            },
            0,
            None,
        ),
    ];
    let r3 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H+1",
        h_plus_1,
        vec![],
        vec![],
        chief,
    )
    .expect("H+1");
    assert_ne!(r2.snapshot_digest, r3.snapshot_digest);
    assert!(!r3.can_execute_close);

    // Unavailable shift source with count=0 is NOT ConfirmedZero and blocks close.
    let shift_down = provider(
        ReadinessProviderKind::ShiftHandover,
        "p7",
        boundary("none", "H", false, None, 0),
        ProviderState::Unavailable {
            reason_code: "provider_timeout".to_owned(),
        },
        0,
        None,
    );
    assert!(!shift_down.state.is_confirmed_zero());
    assert!(!shift_down.state.is_ready());
    let r4 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H",
        vec![shift_down],
        vec![],
        vec![],
        chief,
    )
    .expect("shift down");
    assert!(!r4.can_execute_close);
    assert!(!r4.all_required_complete);
}

#[test]
fn z159_incomplete_page_version_conflict_and_unknown_outcome_block_safely() {
    let chief = ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ]);

    // Incomplete batch: 46 of 47 groups.
    let incomplete = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "s1",
        vec![provider(
            ReadinessProviderKind::PostingBatch,
            "p7",
            boundary("batch-1", "s1", false, Some(47), 46),
            ProviderState::IncompletePage {
                observed_count: 46,
                expected_count: Some(47),
            },
            1,
            Some("batch:b_46"),
        )],
        vec![],
        vec![],
        chief,
    )
    .expect("incomplete");
    assert!(!incomplete.can_execute_close);

    // Version conflict: 125001 vs 125000 exposes both versions.
    let conflict = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "s2",
        vec![provider(
            ReadinessProviderKind::OriginalMatching,
            "p7",
            boundary("ocr-pair-1", "s2", true, Some(2), 2),
            ProviderState::VersionConflict {
                local_version: "125001".to_owned(),
                current_version: "125000".to_owned(),
            },
            2,
            Some("pair:orig_1"),
        )],
        vec![],
        vec![],
        chief,
    )
    .expect("conflict");
    assert!(!conflict.can_execute_close);
    assert!(conflict.to_jcs().expect("jcs").contains("125001"));
    assert!(conflict.to_jcs().expect("jcs").contains("125000"));

    // Unknown outcome after lost response offers ReconcileByOriginalKey and blocks close.
    let unknown = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "s3",
        vec![provider(
            ReadinessProviderKind::ExternalExchange,
            "p7",
            boundary("edo-1", "s3", true, Some(1), 1),
            ProviderState::UnknownOutcome {
                source_key: "idem-edo-001".to_owned(),
            },
            1,
            Some("edo:env_1"),
        )],
        vec![],
        vec![],
        chief,
    )
    .expect("unknown");
    assert!(!unknown.can_execute_close);
    assert!(
        unknown
            .allowed_actions
            .contains(&ReadinessAction::ReconcileByOriginalKey)
    );
    assert!(
        !unknown
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );
}

#[test]
fn z160_roles_policy_version_and_blocking_cannot_be_waived_by_warning() {
    let chief_perms =
        ReadinessPermissions::from_abilities(&["ledger.entry.read", "ledger.month_close.run"]);
    let cfo_perms =
        ReadinessPermissions::from_abilities(&["ledger.entry.read", "ledger.period.soft_close"]);

    let warn_exc = exc(
        "ex-w36",
        ReadinessProviderKind::LedgerPrecheck,
        PrecheckSeverity::Warning,
        "MC-36",
        "obj-1",
        ExceptionStatus::Open,
    );
    let ok_providers = vec![provider(
        ReadinessProviderKind::LedgerPrecheck,
        "p7",
        boundary("gl-1", "s1", true, Some(36), 36),
        ProviderState::HasFindings {
            blocking_count: 0,
            warning_count: 1,
        },
        1,
        None,
    )];

    // Chief can acknowledge warning but cannot run soft close; CFO can view/run but not ack warning.
    let r_chief = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "s1",
        ok_providers.clone(),
        vec![warn_exc.clone()],
        vec![],
        chief_perms,
    )
    .expect("chief");
    assert!(
        r_chief
            .allowed_actions
            .contains(&ReadinessAction::AcknowledgeWarning)
    );
    assert!(
        !r_chief
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );

    let r_cfo = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "s1",
        ok_providers.clone(),
        vec![warn_exc.clone()],
        vec![],
        cfo_perms,
    )
    .expect("cfo");
    assert!(
        !r_cfo
            .allowed_actions
            .contains(&ReadinessAction::AcknowledgeWarning)
    );

    // Apply valid warning ack on p7 -> zero blockers + warning resolved enables close.
    let mut r_acked = r_chief.clone();
    let ack_p7 = WarningAcknowledgement {
        exception_id: "ex-w36".to_owned(),
        author_id: "usr_chief".to_owned(),
        policy_version: "p7".to_owned(),
        snapshot_digest: r_acked.snapshot_digest.clone(),
        reason: "Reviewed with methodology owner".to_owned(),
        recorded_at_ms: 1_767_000_000_000,
    };
    assert!(!r_acked.can_execute_close);
    apply_warning_acknowledgement(&mut r_acked, ack_p7.clone()).expect("valid warning ack");
    assert_eq!(
        r_acked.exceptions[0].status,
        ExceptionStatus::AcknowledgedWarning
    );
    assert!(r_acked.can_execute_close);
    assert!(
        !r_acked
            .allowed_actions
            .contains(&ReadinessAction::AcknowledgeWarning)
    );
    // Chief still cannot run close without ledger.period.soft_close.
    assert!(
        !r_acked
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );

    // Reject empty reason (422).
    let mut bad_reason = ack_p7.clone();
    bad_reason.reason = "   ".to_owned();
    assert_eq!(
        apply_warning_acknowledgement(&mut r_acked, bad_reason)
            .expect_err("empty reason")
            .status,
        422
    );

    // Switching policy p7 -> p8 invalidates previous acknowledgement (marked SupersededByNewSlice).
    let r_p8 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p8",
        "s1",
        ok_providers.clone(),
        vec![warn_exc.clone()],
        vec![ack_p7.clone()],
        chief_perms,
    )
    .expect("p8");
    assert_eq!(
        r_p8.exceptions[0].status,
        ExceptionStatus::SupersededByNewSlice
    );
    assert!(r_p8.acknowledgements.is_empty());
    assert!(!r_p8.can_execute_close);

    // Blocking exception CANNOT be waived by warning acknowledgement (409).
    let blk_exc = exc(
        "ex-b12",
        ReadinessProviderKind::LedgerPrecheck,
        PrecheckSeverity::Blocking,
        "MC-12",
        "2026-12",
        ExceptionStatus::Open,
    );
    let mut r_blk = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "s1",
        ok_providers,
        vec![warn_exc, blk_exc],
        vec![ack_p7],
        cfo_perms,
    )
    .expect("blk");
    assert!(!r_blk.can_execute_close);
    let blk_digest = r_blk.snapshot_digest.clone();
    let err = apply_warning_acknowledgement(
        &mut r_blk,
        WarningAcknowledgement {
            exception_id: "ex-b12".to_owned(),
            author_id: "usr_chief".to_owned(),
            policy_version: "p7".to_owned(),
            snapshot_digest: blk_digest,
            reason: "Attempted override".to_owned(),
            recorded_at_ms: 1_767_000_001_000,
        },
    )
    .expect_err("cannot waive blocking");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.cannot_waive_blocking")
    );
}

#[test]
fn legacy_v1_downgrades_to_non_executable_and_rejects_bad_scope() {
    let chief = ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ]);
    let legacy = PrecheckReport {
        posting_period: "2026-12".to_owned(),
        checks_evaluated: 36,
        passed: true,
        findings: vec![PrecheckFinding {
            rule_code: "MC-36".to_owned(),
            severity: PrecheckSeverity::Warning,
            object_ref: "obj".to_owned(),
            message: "advisory".to_owned(),
            finding_ref: None,
        }],
    };
    let downgraded = legacy_precheck_to_readiness_v2(
        &legacy,
        "org_01JA",
        "RSBU",
        "p7",
        "2026-12-31",
        &[
            ReadinessProviderKind::DocumentDrafts,
            ReadinessProviderKind::SubledgerImport,
        ],
        chief,
    )
    .expect("downgrade");
    assert_eq!(downgraded.schema_version, READINESS_SCHEMA_V2);
    assert!(!downgraded.can_execute_close);
    assert!(!downgraded.all_required_complete);
    assert!(!downgraded.origin_confirmed);
    assert!(downgraded.refresh_required);
    assert!(downgraded.providers.iter().any(|p| matches!(
        &p.state,
        ProviderState::Unavailable { reason_code } if reason_code == LEGACY_V1_MISSING_COMPLETENESS
    )));
    assert!(
        !downgraded
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );

    // Foreign org -> 403; wrong book -> 409; unsupported version -> 422.
    assert_eq!(
        validate_readiness_v2(&downgraded, "org_OTHER", "RSBU", "2026-12")
            .expect_err("org")
            .status,
        403
    );
    assert_eq!(
        validate_readiness_v2(&downgraded, "org_01JA", "MGMT", "2026-12")
            .expect_err("book")
            .status,
        409
    );
    let mut bad_ver = downgraded;
    bad_ver.schema_version = "1".to_owned();
    assert_eq!(
        validate_readiness_v2(&bad_ver, "org_01JA", "RSBU", "2026-12")
            .expect_err("ver")
            .status,
        422
    );
}
