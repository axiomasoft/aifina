//! Tests for paged primary-document draft readiness (`J04b` / `Z158`).

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use aifina_ledger::domain::month_close::readiness::drafts::{
    DEFAULT_MAX_DRAFT_PAGES, DRAFT_QUEUE_ROUTE, DraftQueueItem, DraftQueuePage, DraftQueuePort,
    DraftTransition, DraftVersionStatus, evaluate_draft_readiness,
};
use aifina_ledger::domain::month_close::readiness::{
    ProviderState, ReadinessAction, ReadinessPermissions, evaluate_readiness,
};

struct PagedDraftSource {
    pages: BTreeMap<Option<String>, Result<DraftQueuePage, ProblemDetails>>,
}

impl DraftQueuePort for PagedDraftSource {
    fn read_draft_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<DraftQueuePage, ProblemDetails> {
        self.pages
            .get(&cursor.map(ToOwned::to_owned))
            .cloned()
            .unwrap_or_else(|| {
                Err(ProblemDetails::from_code("aifina.docs.missing_page", "gap").with_status(503))
            })
    }
}

fn item(doc_id: &str, rev: i64, status: DraftVersionStatus, tr: DraftTransition) -> DraftQueueItem {
    DraftQueueItem {
        doc_id: doc_id.to_owned(),
        version_status: status,
        draft_revision: rev,
        queue_ref: format!("{DRAFT_QUEUE_ROUTE}?docId={doc_id}"),
        assignee_role: "accountant".to_owned(),
        available_transition: tr,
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
fn draft_clears_only_after_confirmed_sealed_posting_group_and_second_device_reread() {
    // Page 1: confirmed doc + page 2: draft still open.
    let mut pages = BTreeMap::new();
    pages.insert(
        None,
        Ok(DraftQueuePage {
            items: vec![item(
                "doc_01",
                2,
                DraftVersionStatus::PostedConfirmed {
                    posting_group_id: "grp_01".to_owned(),
                    sealed_entry_count: 2,
                },
                DraftTransition::None,
            )],
            next_cursor: Some("c2".to_owned()),
            watermark: "seq-10".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    pages.insert(
        Some("c2".to_owned()),
        Ok(DraftQueuePage {
            items: vec![item(
                "doc_02",
                1,
                DraftVersionStatus::Draft,
                DraftTransition::OpenDraftQueue,
            )],
            next_cursor: None,
            watermark: "seq-11".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let src = PagedDraftSource { pages };
    let r1 = evaluate_draft_readiness(
        Some(&src),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    assert_eq!(r1.exceptions.len(), 1);
    assert_eq!(r1.exceptions[0].object_ref, "doc_02");
    assert_eq!(r1.exceptions[0].assignee_role, "accountant");
    assert_eq!(
        r1.transitions.get(&r1.exceptions[0].exception_id),
        Some(&DraftTransition::OpenDraftQueue)
    );
    assert!(
        r1.exceptions[0]
            .resolution_note
            .as_deref()
            .is_some_and(|s| s.contains("OPEN_DRAFT_QUEUE"))
    );
    assert!(
        r1.exceptions[0]
            .case_ref
            .as_deref()
            .is_some_and(|s| s.contains("doc_02"))
    );

    // Second device reports empty/zero sealed_entry_count -> MUST NOT disappear!
    let mut unconfirmed_pages = BTreeMap::new();
    unconfirmed_pages.insert(
        None,
        Ok(DraftQueuePage {
            items: vec![
                item(
                    "doc_02",
                    2,
                    DraftVersionStatus::PostedConfirmed {
                        posting_group_id: "grp_empty".to_owned(),
                        sealed_entry_count: 0,
                    },
                    DraftTransition::InspectPendingGroup,
                ),
                item(
                    "doc_03",
                    1,
                    DraftVersionStatus::PendingPostingGroup,
                    DraftTransition::InspectPendingGroup,
                ),
            ],
            next_cursor: None,
            watermark: "seq-12".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_unconfirmed = evaluate_draft_readiness(
        Some(&PagedDraftSource {
            pages: unconfirmed_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    assert_eq!(r_unconfirmed.exceptions.len(), 2);
    assert!(
        r_unconfirmed
            .exceptions
            .iter()
            .all(|e| e.code == "UNCONFIRMED_POSTING_GROUP")
    );
    for exc in &r_unconfirmed.exceptions {
        assert_eq!(
            r_unconfirmed.transitions.get(&exc.exception_id),
            Some(&DraftTransition::InspectPendingGroup)
        );
        assert!(
            exc.resolution_note
                .as_deref()
                .is_some_and(|s| s.contains("INSPECT_PENDING_GROUP"))
        );
    }

    // Second device confirms both groups -> readiness clears!
    let mut cleared_pages = BTreeMap::new();
    cleared_pages.insert(
        None,
        Ok(DraftQueuePage {
            items: vec![
                item(
                    "doc_02",
                    2,
                    DraftVersionStatus::PostedConfirmed {
                        posting_group_id: "grp_02".to_owned(),
                        sealed_entry_count: 2,
                    },
                    DraftTransition::None,
                ),
                item(
                    "doc_03",
                    2,
                    DraftVersionStatus::Cancelled,
                    DraftTransition::None,
                ),
            ],
            next_cursor: None,
            watermark: "seq-13".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_clear = evaluate_draft_readiness(
        Some(&PagedDraftSource {
            pages: cleared_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    assert_eq!(r_clear.snapshot.state, ProviderState::Clear);
    assert!(r_clear.exceptions.is_empty());
    let readiness = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H",
        vec![r_clear.snapshot],
        r_clear.exceptions,
        vec![],
        chief_perms(),
    )
    .expect("readiness");
    assert!(readiness.can_execute_close);
    assert!(
        readiness
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );
}

#[test]
fn mid_stream_gap_repeated_cursor_forbidden_and_disconnected_adapter_block() {
    // Disconnected adapter (Проверка возврата): MUST be Unavailable, never ConfirmedZero.
    let disconnected = evaluate_draft_readiness(
        None,
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    assert!(!disconnected.snapshot.state.is_confirmed_zero());
    assert!(matches!(
        disconnected.snapshot.state,
        ProviderState::Unavailable { .. }
    ));
    assert_eq!(
        disconnected.exceptions[0].code,
        "DRAFT_ADAPTER_DISCONNECTED"
    );

    // 403 Forbidden hides details while keeping blocking obstacle.
    let mut forbid_pages = BTreeMap::new();
    forbid_pages.insert(
        None,
        Err(ProblemDetails::from_code("aifina.auth.permission_denied", "secret").with_status(403)),
    );
    let forbidden = evaluate_draft_readiness(
        Some(&PagedDraftSource {
            pages: forbid_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    assert!(forbidden.snapshot.details_redacted);
    assert!(forbidden.snapshot.case_ref.is_none());
    assert!(matches!(
        forbidden.snapshot.state,
        ProviderState::Forbidden { .. }
    ));
    assert!(!forbidden.exceptions.is_empty());

    // 403 Forbidden on page 2+ must NOT leak page-1 draft details.
    let mut forbid_page2 = BTreeMap::new();
    forbid_page2.insert(
        None,
        Ok(DraftQueuePage {
            items: vec![item(
                "doc_secret_p1",
                1,
                DraftVersionStatus::Draft,
                DraftTransition::OpenDraftQueue,
            )],
            next_cursor: Some("c2".to_owned()),
            watermark: "seq-19".to_owned(),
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
    let forbidden_p2 = evaluate_draft_readiness(
        Some(&PagedDraftSource {
            pages: forbid_page2,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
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
            .any(|e| e.object_ref.contains("doc_secret_p1"))
    );

    // Mid-stream page gap returns IncompletePage without dropping earlier items.
    let mut gap_pages = BTreeMap::new();
    gap_pages.insert(
        None,
        Ok(DraftQueuePage {
            items: vec![item(
                "doc_a",
                1,
                DraftVersionStatus::Draft,
                DraftTransition::OpenDraftQueue,
            )],
            next_cursor: Some("missing-cursor".to_owned()),
            watermark: "seq-20".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let gap = evaluate_draft_readiness(
        Some(&PagedDraftSource { pages: gap_pages }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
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
            .any(|e| e.code == "DRAFT_PAGE_INCOMPLETE")
    );

    // Repeated cursor stops safely as IncompletePage instead of looping forever.
    let mut loop_pages = BTreeMap::new();
    loop_pages.insert(
        None,
        Ok(DraftQueuePage {
            items: vec![],
            next_cursor: Some("same".to_owned()),
            watermark: "seq-21".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: None,
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    loop_pages.insert(
        Some("same".to_owned()),
        Ok(DraftQueuePage {
            items: vec![],
            next_cursor: Some("same".to_owned()),
            watermark: "seq-21".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: None,
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let looped = evaluate_draft_readiness(
        Some(&PagedDraftSource { pages: loop_pages }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    assert!(matches!(
        looped.snapshot.state,
        ProviderState::IncompletePage { .. }
    ));
    assert!(!looped.snapshot.boundary.page_complete);

    // Genuine empty complete page -> ConfirmedZero.
    let mut empty_pages = BTreeMap::new();
    empty_pages.insert(
        None,
        Ok(DraftQueuePage {
            items: vec![],
            next_cursor: None,
            watermark: "seq-22".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let zero = evaluate_draft_readiness(
        Some(&PagedDraftSource { pages: empty_pages }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    assert_eq!(zero.snapshot.state, ProviderState::ConfirmedZero);
    assert!(zero.exceptions.is_empty());
}
