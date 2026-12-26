//! Tests for paged original/duplicate pair resolution readiness (`J04f` / `Z159` / `Z150`).

use std::collections::BTreeMap;

use aifina_core::{CurrencyCode, ProblemDetails};
use aifina_ledger::domain::month_close::readiness::originals::{
    DEFAULT_MAX_ORIGINAL_PAGES, ORIGINAL_MATCH_ROUTE, OriginalMatchingPort, OriginalPairPage,
    OriginalPairRecord, OriginalSideVersion, OriginalTransition, PairResolutionState,
    evaluate_original_readiness,
};
use aifina_ledger::domain::month_close::readiness::{
    ProviderState, ReadinessAction, ReadinessPermissions, evaluate_readiness,
};

struct PagedOriginalSource {
    pages: BTreeMap<Option<String>, Result<OriginalPairPage, ProblemDetails>>,
}

impl OriginalMatchingPort for PagedOriginalSource {
    fn read_original_pair_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<OriginalPairPage, ProblemDetails> {
        self.pages
            .get(&cursor.map(ToOwned::to_owned))
            .cloned()
            .unwrap_or_else(|| {
                Err(ProblemDetails::from_code("aifina.ocr.missing_page", "gap").with_status(503))
            })
    }
}

fn side(doc_id: &str, rev: i64, channel: &str, total_minor: i64) -> OriginalSideVersion {
    OriginalSideVersion {
        doc_id: doc_id.to_owned(),
        revision: rev,
        source_channel: channel.to_owned(),
        currency: CurrencyCode::RUB,
        total_minor,
        signed_date: "2026-12-28".to_owned(),
    }
}

fn pair_record(
    pair_key: &str,
    existing_minor: i64,
    candidate_minor: i64,
    state: PairResolutionState,
    transition: OriginalTransition,
) -> OriginalPairRecord {
    OriginalPairRecord {
        pair_key: pair_key.to_owned(),
        existing: side("doc_scan", 1, "SCAN", existing_minor),
        candidate: side("doc_edo", 1, "EDO", candidate_minor),
        state,
        compare_ref: format!("{ORIGINAL_MATCH_ROUTE}?pair={pair_key}"),
        assignee_role: "archive_reviewer".to_owned(),
        available_transition: transition,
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
fn z159_one_minor_unit_diff_visible_before_choice_then_competing_and_resolved() {
    // Unresolved pair: 125001 vs 125000 (exact diff 1 minor RUB) visible before choice.
    let mut unresolved_pages = BTreeMap::new();
    unresolved_pages.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![pair_record(
                "pair_z150",
                125_001,
                125_000,
                PairResolutionState::UnresolvedConflict,
                OriginalTransition::CompareBothVersions,
            )],
            next_cursor: None,
            watermark: "op:1".to_owned(),
            snapshot_version: "v1".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_conflict = evaluate_original_readiness(
        Some(&PagedOriginalSource {
            pages: unresolved_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert!(matches!(
        r_conflict.snapshot.state,
        ProviderState::VersionConflict { .. }
    ));
    assert_eq!(r_conflict.exceptions.len(), 1);
    let exc = &r_conflict.exceptions[0];
    assert_eq!(exc.code, "ORIGINAL_PAIR_CONFLICT");
    assert_eq!(exc.assignee_role, "archive_reviewer");
    let note = exc.resolution_note.as_deref().expect("diff note");
    assert!(note.contains("125001"));
    assert!(note.contains("125000"));
    assert!(note.contains("diff 1 minor RUB"));
    assert!(note.contains("[transition=COMPARE_BOTH_VERSIONS]"));
    assert_eq!(
        r_conflict.transitions.get(&exc.exception_id),
        Some(&OriginalTransition::CompareBothVersions)
    );
    let readiness_conflict = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "v1",
        vec![r_conflict.snapshot],
        r_conflict.exceptions,
        vec![],
        chief_perms(),
    )
    .expect("readiness conflict");
    assert!(!readiness_conflict.can_execute_close);

    // Competing choice remains blocking so the operator inspects without overwriting.
    let mut competing_pages = BTreeMap::new();
    competing_pages.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![pair_record(
                "pair_z150",
                125_001,
                125_000,
                PairResolutionState::CompetingChoice {
                    winning_doc_id: "doc_edo".to_owned(),
                    winning_revision: 1,
                    competing_doc_id: "doc_scan".to_owned(),
                },
                OriginalTransition::InspectCompetingDecision,
            )],
            next_cursor: None,
            watermark: "op:2".to_owned(),
            snapshot_version: "v2".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_comp = evaluate_original_readiness(
        Some(&PagedOriginalSource {
            pages: competing_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert_eq!(r_comp.exceptions[0].code, "ORIGINAL_COMPETING_CHOICE");
    assert_eq!(
        r_comp.transitions.get(&r_comp.exceptions[0].exception_id),
        Some(&OriginalTransition::InspectCompetingDecision)
    );
    assert!(
        r_comp.exceptions[0]
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[transition=INSPECT_COMPETING_DECISION]"))
    );
    assert!(matches!(
        r_comp.snapshot.state,
        ProviderState::VersionConflict { .. }
    ));

    // Stale resolution (revision drifted from 1 to 2) stays blocking!
    let mut stale_rec = pair_record(
        "pair_z150",
        125_001,
        125_000,
        PairResolutionState::Resolved {
            chosen_doc_id: "doc_edo".to_owned(),
            chosen_revision: 1,
            actor_id: "act_01".to_owned(),
            policy_epoch: 7,
            audit_id: "aud_01".to_owned(),
        },
        OriginalTransition::ReverifyResolution,
    );
    stale_rec.candidate.revision = 2;
    let mut stale_pages = BTreeMap::new();
    stale_pages.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![stale_rec],
            next_cursor: None,
            watermark: "op:3".to_owned(),
            snapshot_version: "v3".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_stale = evaluate_original_readiness(
        Some(&PagedOriginalSource { pages: stale_pages }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert_eq!(r_stale.exceptions[0].code, "ORIGINAL_RESOLUTION_STALE");
    assert_eq!(
        r_stale.transitions.get(&r_stale.exceptions[0].exception_id),
        Some(&OriginalTransition::ReverifyResolution)
    );
    assert!(
        r_stale.exceptions[0]
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[transition=REVERIFY_RESOLUTION]"))
    );

    // Current confirmed resolution clears cleanly.
    let mut resolved_pages = BTreeMap::new();
    resolved_pages.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![pair_record(
                "pair_z150",
                125_001,
                125_000,
                PairResolutionState::Resolved {
                    chosen_doc_id: "doc_edo".to_owned(),
                    chosen_revision: 1,
                    actor_id: "act_01".to_owned(),
                    policy_epoch: 7,
                    audit_id: "aud_01".to_owned(),
                },
                OriginalTransition::None,
            )],
            next_cursor: None,
            watermark: "op:4".to_owned(),
            snapshot_version: "v4".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r_ok = evaluate_original_readiness(
        Some(&PagedOriginalSource {
            pages: resolved_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert_eq!(r_ok.snapshot.state, ProviderState::Clear);
    assert!(r_ok.exceptions.is_empty());
    let readiness_ok = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "v4",
        vec![r_ok.snapshot],
        vec![],
        vec![],
        chief_perms(),
    )
    .expect("readiness clear");
    assert!(readiness_ok.can_execute_close);
    assert!(
        readiness_ok
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );
}

#[test]
fn disconnected_forbidden_midstream_gap_and_genuine_empty_original_pages() {
    // Disconnected adapter (Проверка возврата): Unavailable, never ConfirmedZero.
    let off = evaluate_original_readiness(
        None,
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert!(!off.snapshot.state.is_confirmed_zero());
    assert!(matches!(
        off.snapshot.state,
        ProviderState::Unavailable { .. }
    ));
    assert_eq!(off.exceptions[0].code, "ORIGINAL_ADAPTER_DISCONNECTED");
    assert_eq!(
        off.transitions.get(&off.exceptions[0].exception_id),
        Some(&OriginalTransition::ReverifyResolution)
    );

    // 403 Forbidden hides details while keeping blocking obstacle.
    let mut forbid = BTreeMap::new();
    forbid.insert(
        None,
        Err(ProblemDetails::from_code("aifina.auth.permission_denied", "secret").with_status(403)),
    );
    let f = evaluate_original_readiness(
        Some(&PagedOriginalSource { pages: forbid }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert!(f.snapshot.details_redacted);
    assert!(f.snapshot.case_ref.is_none());
    assert!(matches!(f.snapshot.state, ProviderState::Forbidden { .. }));

    // Mid-stream gap preserves discovered conflict and adds ORIGINAL_PAGE_INCOMPLETE.
    let mut gap = BTreeMap::new();
    gap.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![pair_record(
                "pair_gap",
                125_001,
                125_000,
                PairResolutionState::UnresolvedConflict,
                OriginalTransition::CompareBothVersions,
            )],
            next_cursor: Some("missing".to_owned()),
            watermark: "op:1".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let g = evaluate_original_readiness(
        Some(&PagedOriginalSource { pages: gap }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert!(matches!(
        g.snapshot.state,
        ProviderState::IncompletePage {
            observed_count: 1,
            expected_count: Some(2)
        }
    ));
    assert!(
        g.exceptions
            .iter()
            .any(|e| e.code == "ORIGINAL_PAIR_CONFLICT")
    );
    assert!(
        g.exceptions
            .iter()
            .any(|e| e.code == "ORIGINAL_PAGE_INCOMPLETE")
    );

    // Genuine empty complete page -> ConfirmedZero.
    let mut empty = BTreeMap::new();
    empty.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![],
            next_cursor: None,
            watermark: "op:0".to_owned(),
            snapshot_version: "s0".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let z = evaluate_original_readiness(
        Some(&PagedOriginalSource { pages: empty }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert_eq!(z.snapshot.state, ProviderState::ConfirmedZero);
    assert!(z.exceptions.is_empty());
}

#[test]
fn forbidden_on_page_two_redacts_page_one_and_z150_second_amount_pair() {
    let mut page2_forbid = BTreeMap::new();
    page2_forbid.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![pair_record(
                "pair_SECRET",
                125_001,
                125_000,
                PairResolutionState::UnresolvedConflict,
                OriginalTransition::CompareBothVersions,
            )],
            next_cursor: Some("p2".to_owned()),
            watermark: "op:1".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    page2_forbid.insert(
        Some("p2".to_owned()),
        Err(ProblemDetails::from_code("aifina.auth.revoked", "page2-secret").with_status(403)),
    );
    let f2 = evaluate_original_readiness(
        Some(&PagedOriginalSource {
            pages: page2_forbid,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p8",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert!(matches!(f2.snapshot.state, ProviderState::Forbidden { .. }));
    assert!(f2.snapshot.details_redacted);
    assert!(f2.snapshot.case_ref.is_none());
    assert!(f2.transitions.is_empty());
    assert_eq!(f2.exceptions.len(), 1);
    assert!(f2.exceptions[0].case_ref.is_none());
    assert!(f2.exceptions[0].resolution_note.is_none());
    assert!(!f2.exceptions[0].object_ref.contains("SECRET"));

    // Repeat Z159/Z150 with a second amount pair (250002 vs 250001 -> diff 1 minor RUB).
    let mut second_unresolved = BTreeMap::new();
    second_unresolved.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![pair_record(
                "pair_z150_alt",
                250_002,
                250_001,
                PairResolutionState::UnresolvedConflict,
                OriginalTransition::CompareBothVersions,
            )],
            next_cursor: None,
            watermark: "op:10".to_owned(),
            snapshot_version: "v10".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r2_conflict = evaluate_original_readiness(
        Some(&PagedOriginalSource {
            pages: second_unresolved,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert!(matches!(
        r2_conflict.snapshot.state,
        ProviderState::VersionConflict { .. }
    ));
    let exc = &r2_conflict.exceptions[0];
    let note = exc.resolution_note.as_deref().expect("diff note");
    assert!(note.contains("250002"));
    assert!(note.contains("250001"));
    assert!(note.contains("diff 1 minor RUB"));
    assert_eq!(
        r2_conflict.transitions.get(&exc.exception_id),
        Some(&OriginalTransition::CompareBothVersions)
    );

    let mut second_resolved = BTreeMap::new();
    second_resolved.insert(
        None,
        Ok(OriginalPairPage {
            items: vec![pair_record(
                "pair_z150_alt",
                250_002,
                250_001,
                PairResolutionState::Resolved {
                    chosen_doc_id: "doc_edo".to_owned(),
                    chosen_revision: 1,
                    actor_id: "act_02".to_owned(),
                    policy_epoch: 7,
                    audit_id: "aud_02".to_owned(),
                },
                OriginalTransition::None,
            )],
            next_cursor: None,
            watermark: "op:11".to_owned(),
            snapshot_version: "v11".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r2_ok = evaluate_original_readiness(
        Some(&PagedOriginalSource {
            pages: second_resolved,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert_eq!(r2_ok.snapshot.state, ProviderState::Clear);
    assert!(r2_ok.exceptions.is_empty());
    assert!(r2_ok.transitions.is_empty());
}
