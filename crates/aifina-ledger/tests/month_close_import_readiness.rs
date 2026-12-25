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
    // Boundary H=100, tail=100, ack=95, excess observed 499 vs expected 500 (-1 minor unit).
    let mut mismatch_pages = BTreeMap::new();
    mismatch_pages.insert(
        None,
        Ok(ImportReconciliationPage {
            items: vec![stream_record("str_main", 100, 100, 95, 0, 499, 500)],
            next_cursor: None,
            watermark: "H:100".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let src_mismatch = PagedImportSource {
        pages: mismatch_pages,
        ack_cursor: AtomicI64::new(95),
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
    assert_eq!(src_mismatch.ack_cursor.load(Ordering::SeqCst), 95);
    assert_eq!(r1.exceptions.len(), 1);
    assert_eq!(r1.exceptions[0].code, "IMPORT_TOTAL_MISMATCH");
    assert_eq!(r1.exceptions[0].assignee_role, "import_owner");
    assert!(
        r1.exceptions[0]
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("diff -1 minor"))
    );
    assert!(matches!(
        r1.snapshot.state,
        ProviderState::HasFindings {
            blocking_count: 1,
            warning_count: 0
        }
    ));

    // Fresh reconciliation at H=100 clears excess (500 vs 500) -> Clear!
    let mut clear_pages = BTreeMap::new();
    clear_pages.insert(
        None,
        Ok(ImportReconciliationPage {
            items: vec![stream_record("str_main", 100, 100, 100, 0, 500, 500)],
            next_cursor: None,
            watermark: "H:100".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_clear = evaluate_import_readiness(
        Some(&PagedImportSource {
            pages: clear_pages,
            ack_cursor: AtomicI64::new(100),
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

    // New fact H+1=101 arrives -> boundary 100 is behind tail 101, ACK stays 100, blocks close!
    let mut h_plus_1_pages = BTreeMap::new();
    h_plus_1_pages.insert(
        None,
        Ok(ImportReconciliationPage {
            items: vec![stream_record("str_main", 100, 101, 100, 0, 500, 500)],
            next_cursor: None,
            watermark: "H+1:101".to_owned(),
            snapshot_version: "H+1".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let src_h1 = PagedImportSource {
        pages: h_plus_1_pages,
        ack_cursor: AtomicI64::new(100),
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
    assert_eq!(src_h1.ack_cursor.load(Ordering::SeqCst), 100);
    assert_eq!(r_h1.exceptions.len(), 1);
    assert_eq!(r_h1.exceptions[0].code, "IMPORT_TAIL_ADVANCED");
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
    assert!(
        gap.exceptions
            .iter()
            .any(|e| e.code == "IMPORT_QUARANTINE_OPEN")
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
