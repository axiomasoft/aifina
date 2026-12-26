//! Tests for paged subledger import reconciliation readiness (`J04c` / `Z158`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};

use aifina_core::{CurrencyCode, ProblemDetails};
use aifina_ledger::domain::month_close::readiness::imports::{
    DEFAULT_MAX_IMPORT_PAGES, IMPORT_RECON_ROUTE, ImportReconciliationPage,
    ImportReconciliationPort, ImportStreamRecord, ImportTransition, TotalPair,
    evaluate_import_readiness,
};
use aifina_ledger::domain::month_close::readiness::{
    ProviderState, ReadinessAction, ReadinessPermissions, evaluate_readiness,
};

struct PagedImportSource {
    pages: BTreeMap<Option<String>, Result<ImportReconciliationPage, ProblemDetails>>,
    ack_cursor: AtomicI64,
}

impl ImportReconciliationPort for PagedImportSource {
    fn read_import_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<ImportReconciliationPage, ProblemDetails> {
        self.pages
            .get(&cursor.map(ToOwned::to_owned))
            .cloned()
            .unwrap_or_else(|| {
                Err(ProblemDetails::from_code("aifina.import.missing_page", "gap").with_status(503))
            })
    }
}

fn pair(label: &str, currency: CurrencyCode, expected: i64, observed: i64) -> TotalPair {
    TotalPair {
        label: label.to_owned(),
        currency,
        expected_minor: expected,
        observed_minor: observed,
    }
}

fn stream_record(
    stream_id: &str,
    boundary: i64,
    tail: i64,
    ack: i64,
    quarantine: u64,
    excess_obs: i64,
    excess_exp: i64,
) -> ImportStreamRecord {
    let rub = CurrencyCode::RUB;
    ImportStreamRecord {
        stream_id: stream_id.to_owned(),
        currency: rub,
        boundary_cursor: boundary,
        source_tail_cursor: tail,
        ack_cursor: ack,
        open_quarantine_count: quarantine,
        receivables_pair: pair("open_receivables", rub, 100_000, 100_000),
        unapplied_cash_pair: pair("unapplied_cash", rub, 25_000, 25_000),
        excess_pair: pair("excess", rub, excess_exp, excess_obs),
        case_ref: format!("{IMPORT_RECON_ROUTE}?stream={stream_id}&cursor={boundary}"),
        assignee_role: "import_owner".to_owned(),
        available_transition: if excess_obs != excess_exp {
            ImportTransition::OpenReconciliation
        } else if tail > boundary {
            ImportTransition::CatchUpToTail
        } else if quarantine > 0 {
            ImportTransition::ResolveQuarantine
        } else {
            ImportTransition::None
        },
    }
}

fn chief_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ])
}

#[test]
fn z158_one_minor_unit_excess_mismatch_keeps_case_open_without_moving_ack_then_h_plus_1_reopens() {
    for (boundary, tail, ack_before, excess_obs, excess_exp) in [
        (100_i64, 100_i64, 95_i64, 499_i64, 500_i64),
        (200_i64, 200_i64, 195_i64, 799_i64, 800_i64),
    ] {
        // Excess observed 1 minor unit below expected (-1 minor unit).
        let mut mismatch_pages = BTreeMap::new();
        mismatch_pages.insert(
            None,
            Ok(ImportReconciliationPage {
                items: vec![stream_record(
                    "str_main", boundary, tail, ack_before, 0, excess_obs, excess_exp,
                )],
                next_cursor: None,
                watermark: format!("H:{boundary}"),
                snapshot_version: "H".to_owned(),
                expected_total: Some(1),
                as_of_date: "2026-12-31".to_owned(),
            }),
        );
        let src_mismatch = PagedImportSource {
            pages: mismatch_pages,
            ack_cursor: AtomicI64::new(ack_before),
        };
        let r1 = evaluate_import_readiness(
            Some(&src_mismatch),
            "org_01JA",
            "RSBU",
            "2026-12",
            "p7",
            "2026-12-31",
            DEFAULT_MAX_IMPORT_PAGES,
        );
        assert_eq!(src_mismatch.ack_cursor.load(Ordering::SeqCst), ack_before);
        assert_eq!(r1.exceptions.len(), 1);
        assert_eq!(r1.exceptions[0].code, "IMPORT_TOTAL_MISMATCH");
        assert_eq!(r1.exceptions[0].assignee_role, "import_owner");
        assert_eq!(
            r1.transitions.get(&r1.exceptions[0].exception_id),
            Some(&ImportTransition::OpenReconciliation)
        );
        assert!(
            r1.exceptions[0]
                .resolution_note
                .as_deref()
                .is_some_and(|n| n.contains("diff -1 minor") && n.contains("OPEN_RECONCILIATION"))
        );
        assert!(matches!(
            r1.snapshot.state,
            ProviderState::HasFindings {
                blocking_count: 1,
                warning_count: 0
            }
        ));

        // Fresh reconciliation at H clears excess -> Clear!
        let mut clear_pages = BTreeMap::new();
        clear_pages.insert(
            None,
            Ok(ImportReconciliationPage {
                items: vec![stream_record(
                    "str_main", boundary, tail, boundary, 0, excess_exp, excess_exp,
                )],
                next_cursor: None,
                watermark: format!("H:{boundary}"),
                snapshot_version: "H".to_owned(),
                expected_total: Some(1),
                as_of_date: "2026-12-31".to_owned(),
            }),
        );
        let r_clear = evaluate_import_readiness(
            Some(&PagedImportSource {
                pages: clear_pages,
                ack_cursor: AtomicI64::new(boundary),
            }),
            "org_01JA",
            "RSBU",
            "2026-12",
            "p7",
            "2026-12-31",
            DEFAULT_MAX_IMPORT_PAGES,
        );
        assert_eq!(r_clear.snapshot.state, ProviderState::Clear);
        assert!(r_clear.exceptions.is_empty());
        assert!(r_clear.transitions.is_empty());
        let readiness_clear = evaluate_readiness(
            "org_01JA",
            "RSBU",
            "2026-12",
            "p7",
            "H",
            vec![r_clear.snapshot],
            vec![],
            vec![],
            chief_perms(),
        )
        .expect("readiness clear");
        assert!(readiness_clear.can_execute_close);
        assert!(
            readiness_clear
                .allowed_actions
                .contains(&ReadinessAction::RunMonthClose)
        );

        // New fact H+1 arrives -> boundary behind tail, ACK stays unchanged, blocks close!
        let next_tail = tail + 1;
        let mut h_plus_1_pages = BTreeMap::new();
        h_plus_1_pages.insert(
            None,
            Ok(ImportReconciliationPage {
                items: vec![stream_record(
                    "str_main", boundary, next_tail, boundary, 0, excess_exp, excess_exp,
                )],
                next_cursor: None,
                watermark: format!("H+1:{next_tail}"),
                snapshot_version: "H+1".to_owned(),
                expected_total: Some(1),
                as_of_date: "2026-12-31".to_owned(),
            }),
        );
        let src_h1 = PagedImportSource {
            pages: h_plus_1_pages,
            ack_cursor: AtomicI64::new(boundary),
        };
        let r_h1 = evaluate_import_readiness(
            Some(&src_h1),
            "org_01JA",
            "RSBU",
            "2026-12",
            "p7",
            "2026-12-31",
            DEFAULT_MAX_IMPORT_PAGES,
        );
        assert_eq!(src_h1.ack_cursor.load(Ordering::SeqCst), boundary);
        assert_eq!(r_h1.exceptions.len(), 1);
        assert_eq!(r_h1.exceptions[0].code, "IMPORT_TAIL_ADVANCED");
        assert_eq!(
            r_h1.transitions.get(&r_h1.exceptions[0].exception_id),
            Some(&ImportTransition::CatchUpToTail)
        );
        assert!(
            r_h1.exceptions[0]
                .resolution_note
                .as_deref()
                .is_some_and(|n| n.contains("CATCH_UP_TO_TAIL"))
        );
        let readiness_h1 = evaluate_readiness(
            "org_01JA",
            "RSBU",
            "2026-12",
            "p7",
            "H+1",
            vec![r_h1.snapshot],
            r_h1.exceptions,
            vec![],
            chief_perms(),
        )
        .expect("readiness H+1");
        assert!(!readiness_h1.can_execute_close);
        assert_ne!(
            readiness_clear.snapshot_digest,
            readiness_h1.snapshot_digest
        );
    }
}

#[test]
fn receivables_and_unapplied_cash_mismatches_block_with_second_amount_and_open_reconciliation() {
    let rub = CurrencyCode::RUB;
    for (rec_obs, rec_exp, cash_obs, cash_exp) in [
        (99_999_i64, 100_000_i64, 25_000_i64, 25_000_i64),
        (100_000_i64, 100_000_i64, 24_999_i64, 25_000_i64),
        (249_999_i64, 250_000_i64, 49_999_i64, 50_000_i64),
    ] {
        let mut rec = stream_record("str_pairs", 100, 100, 95, 0, 500, 500);
        rec.receivables_pair = pair("open_receivables", rub, rec_exp, rec_obs);
        rec.unapplied_cash_pair = pair("unapplied_cash", rub, cash_exp, cash_obs);
        rec.available_transition = ImportTransition::OpenReconciliation;

        let mut pages = BTreeMap::new();
        pages.insert(
            None,
            Ok(ImportReconciliationPage {
                items: vec![rec],
                next_cursor: None,
                watermark: "H:100".to_owned(),
                snapshot_version: "H".to_owned(),
                expected_total: Some(1),
                as_of_date: "2026-12-31".to_owned(),
            }),
        );
        let src = PagedImportSource {
            pages,
            ack_cursor: AtomicI64::new(95),
        };
        let res = evaluate_import_readiness(
            Some(&src),
            "org_01JA",
            "RSBU",
            "2026-12",
            "p7",
            "2026-12-31",
            DEFAULT_MAX_IMPORT_PAGES,
        );
        assert_eq!(src.ack_cursor.load(Ordering::SeqCst), 95);
        let expected_count = usize::from(rec_obs != rec_exp) + usize::from(cash_obs != cash_exp);
        assert_eq!(res.exceptions.len(), expected_count);
        for exc in &res.exceptions {
            assert_eq!(exc.code, "IMPORT_TOTAL_MISMATCH");
            assert_eq!(
                res.transitions.get(&exc.exception_id),
                Some(&ImportTransition::OpenReconciliation)
            );
            assert!(
                exc.resolution_note.as_deref().is_some_and(
                    |n| n.contains("diff -1 minor") && n.contains("OPEN_RECONCILIATION")
                )
            );
        }
        if rec_obs != rec_exp {
            assert!(
                res.exceptions
                    .iter()
                    .any(|e| e.object_ref.ends_with(":open_receivables"))
            );
        }
        if cash_obs != cash_exp {
            assert!(
                res.exceptions
                    .iter()
                    .any(|e| e.object_ref.ends_with(":unapplied_cash"))
            );
        }
    }
}

#[test]
fn disconnected_forbidden_quarantine_and_incomplete_page_block_without_mutating_ack() {
    // Disconnected adapter (Проверка возврата): MUST be Unavailable, never ConfirmedZero.
    let disconnected = evaluate_import_readiness(
        None,
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    assert!(!disconnected.snapshot.state.is_confirmed_zero());
    assert!(matches!(
        disconnected.snapshot.state,
        ProviderState::Unavailable { .. }
    ));
    assert_eq!(
        disconnected.exceptions[0].code,
        "IMPORT_ADAPTER_DISCONNECTED"
    );

    // 403 Forbidden hides details while keeping blocking obstacle.
    let mut forbid_pages = BTreeMap::new();
    forbid_pages.insert(
        None,
        Err(ProblemDetails::from_code("aifina.auth.permission_denied", "secret").with_status(403)),
    );
    let forbidden = evaluate_import_readiness(
        Some(&PagedImportSource {
            pages: forbid_pages,
            ack_cursor: AtomicI64::new(0),
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    assert!(forbidden.snapshot.details_redacted);
    assert!(forbidden.snapshot.case_ref.is_none());
    assert!(matches!(
        forbidden.snapshot.state,
        ProviderState::Forbidden { .. }
    ));

    // 403 Forbidden on page 2+ must NOT leak page-1 stream details.
    let mut forbid_page2 = BTreeMap::new();
    forbid_page2.insert(
        None,
        Ok(ImportReconciliationPage {
            items: vec![stream_record("str_secret_p1", 10, 10, 10, 2, 500, 500)],
            next_cursor: Some("c2".to_owned()),
            watermark: "H:10".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    forbid_page2.insert(
        Some("c2".to_owned()),
        Err(
            ProblemDetails::from_code("aifina.auth.permission_denied", "secret-p2")
                .with_status(403),
        ),
    );
    let forbidden_p2 = evaluate_import_readiness(
        Some(&PagedImportSource {
            pages: forbid_page2,
            ack_cursor: AtomicI64::new(10),
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    assert!(matches!(
        forbidden_p2.snapshot.state,
        ProviderState::Forbidden { .. }
    ));
    assert!(forbidden_p2.snapshot.details_redacted);
    assert!(forbidden_p2.snapshot.case_ref.is_none());
    assert_eq!(forbidden_p2.exceptions.len(), 1);
    assert!(forbidden_p2.exceptions[0].case_ref.is_none());
    assert!(forbidden_p2.exceptions[0].resolution_note.is_none());
    assert!(forbidden_p2.transitions.is_empty());
    assert!(
        !forbidden_p2
            .exceptions
            .iter()
            .any(|e| e.object_ref.contains("str_secret_p1"))
    );

    // Mid-stream page gap preserves earlier quarantine exception and emits IMPORT_PAGE_INCOMPLETE.
    let mut gap_pages = BTreeMap::new();
    gap_pages.insert(
        None,
        Ok(ImportReconciliationPage {
            items: vec![stream_record("str_1", 10, 10, 10, 2, 500, 500)],
            next_cursor: Some("missing".to_owned()),
            watermark: "H:10".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let gap = evaluate_import_readiness(
        Some(&PagedImportSource {
            pages: gap_pages,
            ack_cursor: AtomicI64::new(10),
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    assert!(matches!(
        gap.snapshot.state,
        ProviderState::IncompletePage {
            observed_count: 1,
            expected_count: Some(2)
        }
    ));
    let quarantine_exc = gap
        .exceptions
        .iter()
        .find(|e| e.code == "IMPORT_QUARANTINE_OPEN")
        .expect("quarantine exception");
    assert_eq!(
        gap.transitions.get(&quarantine_exc.exception_id),
        Some(&ImportTransition::ResolveQuarantine)
    );
    assert!(
        quarantine_exc
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("RESOLVE_QUARANTINE"))
    );
    assert!(
        gap.exceptions
            .iter()
            .any(|e| e.code == "IMPORT_PAGE_INCOMPLETE")
    );

    // Genuine empty complete page -> ConfirmedZero.
    let mut empty_pages = BTreeMap::new();
    empty_pages.insert(
        None,
        Ok(ImportReconciliationPage {
            items: vec![],
            next_cursor: None,
            watermark: "H:0".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let zero = evaluate_import_readiness(
        Some(&PagedImportSource {
            pages: empty_pages,
            ack_cursor: AtomicI64::new(0),
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    assert_eq!(zero.snapshot.state, ProviderState::ConfirmedZero);
    assert!(zero.exceptions.is_empty());
}
