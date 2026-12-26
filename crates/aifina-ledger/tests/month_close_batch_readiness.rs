//! Tests for paged confirmed posting batch readiness (`J04e` / `Z159` / `Z146` 46->47).

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use aifina_ledger::domain::month_close::readiness::batches::{
    BatchItemOutcome, BatchTransition, DEFAULT_MAX_BATCH_PAGES, POSTING_BATCH_ROUTE,
    PostingBatchPage, PostingBatchPort, PostingBatchRow, evaluate_batch_readiness,
};
use aifina_ledger::domain::month_close::readiness::{
    ProviderState, ReadinessAction, ReadinessPermissions, evaluate_readiness,
};

struct PagedBatchSource {
    pages: BTreeMap<Option<String>, Result<PostingBatchPage, ProblemDetails>>,
}

impl PostingBatchPort for PagedBatchSource {
    fn read_batch_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<PostingBatchPage, ProblemDetails> {
        self.pages
            .get(&cursor.map(ToOwned::to_owned))
            .cloned()
            .unwrap_or_else(|| {
                Err(ProblemDetails::from_code("aifina.batch.missing_page", "gap").with_status(503))
            })
    }
}

fn posted_row(batch_id: &str, idx: usize) -> PostingBatchRow {
    PostingBatchRow {
        batch_id: batch_id.to_owned(),
        doc_id: format!("doc_{idx:03}"),
        source_key: Some(format!("stx_{idx:03}")),
        outcome: BatchItemOutcome::Posted {
            posting_group_id: format!("pg_{idx:03}"),
            sealed_entry_count: 2,
        },
        case_ref: format!("{POSTING_BATCH_ROUTE}?batch={batch_id}&doc=doc_{idx:03}"),
        assignee_role: "batch_operator".to_owned(),
        available_transition: BatchTransition::None,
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
fn z159_batch_counter_verifies_46_of_47_then_47_of_47_after_last_row_fix() {
    // Page 1 has 24 posted rows; Page 2 has 22 posted rows + row 47 refused (PeriodClosed).
    let page1: Vec<PostingBatchRow> = (1..=24).map(|i| posted_row("b146", i)).collect();
    let mut page2: Vec<PostingBatchRow> = (25..=46).map(|i| posted_row("b146", i)).collect();
    page2.push(PostingBatchRow {
        batch_id: "b146".to_owned(),
        doc_id: "doc_047".to_owned(),
        source_key: Some("stx_047".to_owned()),
        outcome: BatchItemOutcome::PeriodClosed {
            period: "2026-12".to_owned(),
            code: "ERR_PERIOD_CLOSED".to_owned(),
        },
        case_ref: format!("{POSTING_BATCH_ROUTE}?batch=b146&doc=doc_047"),
        assignee_role: "batch_operator".to_owned(),
        available_transition: BatchTransition::ResolvePeriodLock,
    });

    let mut pages_46 = BTreeMap::new();
    pages_46.insert(
        None,
        Ok(PostingBatchPage {
            batch_id: "b146".to_owned(),
            expected_group_count: 47,
            items: page1.clone(),
            next_cursor: Some("p2".to_owned()),
            watermark: "b:24".to_owned(),
            snapshot_version: "v1".to_owned(),
            expected_total: Some(47),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    pages_46.insert(
        Some("p2".to_owned()),
        Ok(PostingBatchPage {
            batch_id: "b146".to_owned(),
            expected_group_count: 47,
            items: page2,
            next_cursor: None,
            watermark: "b:47".to_owned(),
            snapshot_version: "v1".to_owned(),
            expected_total: Some(47),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );

    let r46 = evaluate_batch_readiness(
        Some(&PagedBatchSource { pages: pages_46 }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert_eq!(r46.confirmed_group_count, 46);
    assert_eq!(r46.expected_group_count, 47);
    let closed_exc = r46
        .exceptions
        .iter()
        .find(|e| e.code == "BATCH_PERIOD_CLOSED" && e.object_ref == "doc_047")
        .expect("closed row exception");
    assert_eq!(
        r46.transitions.get(&closed_exc.exception_id),
        Some(&BatchTransition::ResolvePeriodLock)
    );
    assert!(
        closed_exc
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[transition=RESOLVE_PERIOD_LOCK]"))
    );
    assert!(
        r46.exceptions
            .iter()
            .any(|e| e.code == "BATCH_GROUP_COUNT_MISMATCH")
    );
    assert_eq!(
        r46.transitions.get("batch-group-count-mismatch"),
        Some(&BatchTransition::OpenBatchRow)
    );
    let readiness_46 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "v1",
        vec![r46.snapshot],
        r46.exceptions,
        vec![],
        chief_perms(),
    )
    .expect("readiness 46/47");
    assert!(!readiness_46.can_execute_close);

    // Duplicate posting_group_id on row 47 must NOT inflate count from 46 to 47.
    let mut dup_row = posted_row("b146", 47);
    dup_row.outcome = BatchItemOutcome::Posted {
        posting_group_id: "pg_001".to_owned(),
        sealed_entry_count: 2,
    };
    let mut page2_dup: Vec<PostingBatchRow> = (25..=46).map(|i| posted_row("b146", i)).collect();
    page2_dup.push(dup_row);
    let mut pages_dup = BTreeMap::new();
    pages_dup.insert(
        None,
        Ok(PostingBatchPage {
            batch_id: "b146".to_owned(),
            expected_group_count: 47,
            items: page1.clone(),
            next_cursor: Some("p2".to_owned()),
            watermark: "b:24".to_owned(),
            snapshot_version: "v1-dup".to_owned(),
            expected_total: Some(47),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    pages_dup.insert(
        Some("p2".to_owned()),
        Ok(PostingBatchPage {
            batch_id: "b146".to_owned(),
            expected_group_count: 47,
            items: page2_dup,
            next_cursor: None,
            watermark: "b:47".to_owned(),
            snapshot_version: "v1-dup".to_owned(),
            expected_total: Some(47),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_dup = evaluate_batch_readiness(
        Some(&PagedBatchSource { pages: pages_dup }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert_eq!(r_dup.confirmed_group_count, 46);
    assert!(
        r_dup
            .exceptions
            .iter()
            .any(|e| e.code == "BATCH_GROUP_COUNT_MISMATCH")
    );

    // Fix row 47 with unique confirmed group pg_047 -> 47/47 Clear!
    let page2_ok: Vec<PostingBatchRow> = (25..=47).map(|i| posted_row("b146", i)).collect();
    let mut pages_47 = BTreeMap::new();
    pages_47.insert(
        None,
        Ok(PostingBatchPage {
            batch_id: "b146".to_owned(),
            expected_group_count: 47,
            items: page1,
            next_cursor: Some("p2".to_owned()),
            watermark: "b:24".to_owned(),
            snapshot_version: "v2".to_owned(),
            expected_total: Some(47),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    pages_47.insert(
        Some("p2".to_owned()),
        Ok(PostingBatchPage {
            batch_id: "b146".to_owned(),
            expected_group_count: 47,
            items: page2_ok,
            next_cursor: None,
            watermark: "b:48".to_owned(),
            snapshot_version: "v2".to_owned(),
            expected_total: Some(47),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r47 = evaluate_batch_readiness(
        Some(&PagedBatchSource { pages: pages_47 }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert_eq!(r47.confirmed_group_count, 47);
    assert_eq!(r47.expected_group_count, 47);
    assert_eq!(r47.snapshot.state, ProviderState::Clear);
    assert!(r47.exceptions.is_empty());
    let readiness_47 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "v2",
        vec![r47.snapshot],
        vec![],
        vec![],
        chief_perms(),
    )
    .expect("readiness 47/47");
    assert!(readiness_47.can_execute_close);
    assert!(
        readiness_47
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );
}

#[test]
fn disconnected_forbidden_midstream_gap_and_named_refusals() {
    // Disconnected adapter (Проверка возврата): Unavailable, never ConfirmedZero.
    let off = evaluate_batch_readiness(
        None,
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert!(!off.snapshot.state.is_confirmed_zero());
    assert!(matches!(
        off.snapshot.state,
        ProviderState::Unavailable { .. }
    ));
    assert_eq!(off.exceptions[0].code, "BATCH_ADAPTER_DISCONNECTED");
    assert_eq!(
        off.transitions.get(&off.exceptions[0].exception_id),
        Some(&BatchTransition::RetryAfterFix)
    );

    // 403 Forbidden hides case_ref while preserving blocking obstacle.
    let mut forbid = BTreeMap::new();
    forbid.insert(
        None,
        Err(ProblemDetails::from_code("aifina.auth.permission_denied", "secret").with_status(403)),
    );
    let f = evaluate_batch_readiness(
        Some(&PagedBatchSource { pages: forbid }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert!(f.snapshot.details_redacted);
    assert!(f.snapshot.case_ref.is_none());
    assert!(matches!(f.snapshot.state, ProviderState::Forbidden { .. }));

    // Mid-stream gap keeps named VersionDrift refusal and emits BATCH_PAGE_INCOMPLETE.
    let mut gap = BTreeMap::new();
    gap.insert(
        None,
        Ok(PostingBatchPage {
            batch_id: "b2".to_owned(),
            expected_group_count: 2,
            items: vec![PostingBatchRow {
                batch_id: "b2".to_owned(),
                doc_id: "doc_drift".to_owned(),
                source_key: None,
                outcome: BatchItemOutcome::VersionDrift {
                    expected_revision: 1,
                    actual_revision: Some(2),
                },
                case_ref: format!("{POSTING_BATCH_ROUTE}?batch=b2&doc=doc_drift"),
                assignee_role: "batch_operator".to_owned(),
                available_transition: BatchTransition::ReconfirmVersion,
            }],
            next_cursor: Some("missing".to_owned()),
            watermark: "b:1".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let g = evaluate_batch_readiness(
        Some(&PagedBatchSource { pages: gap }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert!(matches!(
        g.snapshot.state,
        ProviderState::IncompletePage { .. }
    ));
    let drift_exc = g
        .exceptions
        .iter()
        .find(|e| e.code == "BATCH_VERSION_DRIFT" && e.object_ref == "doc_drift")
        .expect("drift exception");
    assert_eq!(
        g.transitions.get(&drift_exc.exception_id),
        Some(&BatchTransition::ReconfirmVersion)
    );
    assert!(
        drift_exc
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[transition=RECONFIRM_VERSION]"))
    );
    assert!(
        g.exceptions
            .iter()
            .any(|e| e.code == "BATCH_PAGE_INCOMPLETE")
    );
    assert_eq!(
        g.transitions.get("batch-incomplete-page"),
        Some(&BatchTransition::RetryAfterFix)
    );

    // Genuine empty batch with expected_group_count == 0 -> ConfirmedZero.
    let mut empty = BTreeMap::new();
    empty.insert(
        None,
        Ok(PostingBatchPage {
            batch_id: "b0".to_owned(),
            expected_group_count: 0,
            items: vec![],
            next_cursor: None,
            watermark: "b:0".to_owned(),
            snapshot_version: "s0".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let z = evaluate_batch_readiness(
        Some(&PagedBatchSource { pages: empty }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert_eq!(z.snapshot.state, ProviderState::ConfirmedZero);
    assert!(z.exceptions.is_empty());
}

#[test]
fn forbidden_on_page_two_redacts_page_one_batch_rows() {
    let mut page2_forbid = BTreeMap::new();
    page2_forbid.insert(
        None,
        Ok(PostingBatchPage {
            batch_id: "b_secret".to_owned(),
            expected_group_count: 2,
            items: vec![PostingBatchRow {
                batch_id: "b_secret".to_owned(),
                doc_id: "doc_SECRET_1".to_owned(),
                source_key: Some("stx_SECRET".to_owned()),
                outcome: BatchItemOutcome::PeriodClosed {
                    period: "2026-12".to_owned(),
                    code: "ERR_PERIOD_CLOSED".to_owned(),
                },
                case_ref: format!("{POSTING_BATCH_ROUTE}?batch=b_secret&doc=doc_SECRET_1"),
                assignee_role: "batch_operator".to_owned(),
                available_transition: BatchTransition::ResolvePeriodLock,
            }],
            next_cursor: Some("p2".to_owned()),
            watermark: "b:1".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    page2_forbid.insert(
        Some("p2".to_owned()),
        Err(ProblemDetails::from_code("aifina.auth.revoked", "page2-secret").with_status(403)),
    );
    let f2 = evaluate_batch_readiness(
        Some(&PagedBatchSource {
            pages: page2_forbid,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p8",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert!(matches!(f2.snapshot.state, ProviderState::Forbidden { .. }));
    assert!(f2.snapshot.details_redacted);
    assert!(f2.snapshot.case_ref.is_none());
    assert_eq!(f2.confirmed_group_count, 0);
    assert_eq!(f2.expected_group_count, 0);
    assert!(f2.transitions.is_empty());
    assert_eq!(f2.exceptions.len(), 1);
    assert!(f2.exceptions[0].case_ref.is_none());
    assert!(f2.exceptions[0].resolution_note.is_none());
    assert!(!f2.exceptions[0].object_ref.contains("SECRET"));
}
