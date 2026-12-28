//! Tests for paged expected shift handover readiness (`J04d` / `Z158`).

use std::collections::BTreeMap;

use aifina_core::{CurrencyCode, ProblemDetails};
use aifina_ledger::domain::month_close::readiness::drafts::{
    DEFAULT_MAX_DRAFT_PAGES, DRAFT_QUEUE_ROUTE, DraftQueueItem, DraftQueuePage, DraftQueuePort,
    DraftTransition, DraftVersionStatus, evaluate_draft_readiness,
};
use aifina_ledger::domain::month_close::readiness::imports::{
    DEFAULT_MAX_IMPORT_PAGES, IMPORT_RECON_ROUTE, ImportReconciliationPage,
    ImportReconciliationPort, ImportStreamRecord, ImportTransition, TotalPair,
    evaluate_import_readiness,
};
use aifina_ledger::domain::month_close::readiness::shifts::{
    DEFAULT_MAX_SHIFT_PAGES, DeliveredShiftRecord, ExpectedShiftPoint, SHIFT_HANDOVER_ROUTE,
    ShiftHandoverPage, ShiftHandoverPort, ShiftPointKey, ShiftTransition, evaluate_shift_readiness,
};
use aifina_ledger::domain::month_close::readiness::{
    ProviderState, ReadinessAction, ReadinessPermissions, evaluate_readiness,
};

struct PagedShiftSource {
    pages: BTreeMap<Option<String>, Result<ShiftHandoverPage, ProblemDetails>>,
}

impl ShiftHandoverPort for PagedShiftSource {
    fn read_shift_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<ShiftHandoverPage, ProblemDetails> {
        self.pages
            .get(&cursor.map(ToOwned::to_owned))
            .cloned()
            .unwrap_or_else(|| {
                Err(ProblemDetails::from_code("aifina.shift.missing_page", "gap").with_status(503))
            })
    }
}

struct SingleDraftSource(DraftQueuePage);
impl DraftQueuePort for SingleDraftSource {
    fn read_draft_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<DraftQueuePage, ProblemDetails> {
        Ok(self.0.clone())
    }
}

struct SingleImportSource(ImportReconciliationPage);
impl ImportReconciliationPort for SingleImportSource {
    fn read_import_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<ImportReconciliationPage, ProblemDetails> {
        Ok(self.0.clone())
    }
}

fn key(seller: &str, date: &str, point: &str) -> ShiftPointKey {
    ShiftPointKey {
        seller_id: seller.to_owned(),
        business_date: date.to_owned(),
        point_id: point.to_owned(),
    }
}

fn expected(seller: &str, date: &str, point: &str, parts: &[&str]) -> ExpectedShiftPoint {
    ExpectedShiftPoint {
        key: key(seller, date, point),
        expected_part_keys: parts.iter().map(|s| (*s).to_owned()).collect(),
        source_key: format!("src-{seller}-{date}-{point}"),
        case_ref: format!("{SHIFT_HANDOVER_ROUTE}?seller={seller}&date={date}&point={point}"),
        assignee_role: "shift_owner".to_owned(),
        available_transition: None,
    }
}

fn delivered(seller: &str, date: &str, point: &str, parts: &[&str]) -> DeliveredShiftRecord {
    DeliveredShiftRecord {
        key: key(seller, date, point),
        delivered_part_keys: parts.iter().map(|s| (*s).to_owned()).collect(),
        source_key: format!("src-{seller}-{date}-{point}"),
        case_ref: format!("{SHIFT_HANDOVER_ROUTE}?seller={seller}&date={date}&point={point}"),
        assignee_role: "shift_owner".to_owned(),
        available_transition: ShiftTransition::None,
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
fn duplicate_delivery_of_one_point_never_masks_missing_point_or_part() {
    let mut pages = BTreeMap::new();
    pages.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![
                expected("sel_A", "2026-12-30", "pt_1", &["sales", "returns"]),
                expected("sel_A", "2026-12-30", "pt_2", &["sales"]),
            ],
            // pt_1 is repeated with duplicate "sales" part; "returns" and all of pt_2 are missing.
            items: vec![
                delivered("sel_A", "2026-12-30", "pt_1", &["sales"]),
                delivered("sel_A", "2026-12-30", "pt_1", &["sales"]),
            ],
            next_cursor: Some("p2".to_owned()),
            watermark: "sh:1".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    pages.insert(
        Some("p2".to_owned()),
        Ok(ShiftHandoverPage {
            expected_points: vec![],
            // Another repeat of pt_1 across pages still cannot satisfy pt_2!
            items: vec![delivered("sel_A", "2026-12-30", "pt_1", &["sales"])],
            next_cursor: None,
            watermark: "sh:2".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let src = PagedShiftSource { pages };
    let res = evaluate_shift_readiness(
        Some(&src),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert_eq!(res.snapshot.boundary.observed_count, 1);
    assert_eq!(res.snapshot.boundary.expected_count, Some(2));
    assert_eq!(res.duplicate_deliveries, vec!["sel_A:2026-12-30:pt_1"]);
    assert_eq!(res.exceptions.len(), 2);
    let part_exc = res
        .exceptions
        .iter()
        .find(|e| e.code == "SHIFT_PART_MISSING")
        .expect("missing part exception");
    assert_eq!(part_exc.object_ref, "sel_A:2026-12-30:pt_1");
    assert!(
        part_exc
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[returns]"))
    );
    let pt_exc = res
        .exceptions
        .iter()
        .find(|e| e.code == "SHIFT_POINT_MISSING")
        .expect("missing point exception");
    assert_eq!(pt_exc.object_ref, "sel_A:2026-12-30:pt_2");
    assert_eq!(pt_exc.assignee_role, "shift_owner");
    assert_eq!(
        res.transitions.get(&part_exc.exception_id),
        Some(&ShiftTransition::DeliverMissingPart)
    );
    assert!(
        part_exc
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[transition=DELIVER_MISSING_PART]"))
    );
    assert_eq!(
        res.transitions.get(&pt_exc.exception_id),
        Some(&ShiftTransition::OpenShiftCase)
    );
    assert!(
        pt_exc
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[transition=OPEN_SHIFT_CASE]"))
    );

    // Re-read after delivering the last missing parts clears both exceptions.
    let mut clear_pages = BTreeMap::new();
    clear_pages.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![
                expected("sel_A", "2026-12-30", "pt_1", &["sales", "returns"]),
                expected("sel_A", "2026-12-30", "pt_2", &["sales"]),
            ],
            items: vec![
                delivered("sel_A", "2026-12-30", "pt_1", &["sales", "returns"]),
                delivered("sel_A", "2026-12-30", "pt_2", &["sales"]),
            ],
            next_cursor: None,
            watermark: "sh:3".to_owned(),
            snapshot_version: "s2".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let cleared = evaluate_shift_readiness(
        Some(&PagedShiftSource { pages: clear_pages }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert_eq!(cleared.snapshot.state, ProviderState::Clear);
    assert!(cleared.exceptions.is_empty());
}

#[test]
fn z158_three_causes_then_fix_h_then_h_plus_1_and_disconnected_shift_source() {
    let rub = CurrencyCode::RUB;
    let draft_open = SingleDraftSource(DraftQueuePage {
        items: vec![DraftQueueItem {
            doc_id: "doc_01J".to_owned(),
            version_status: DraftVersionStatus::Draft,
            draft_revision: 1,
            queue_ref: format!("{DRAFT_QUEUE_ROUTE}?doc=doc_01J"),
            assignee_role: "accountant".to_owned(),
            available_transition: DraftTransition::OpenDraftQueue,
        }],
        next_cursor: None,
        watermark: "d:1".to_owned(),
        snapshot_version: "H".to_owned(),
        expected_total: Some(1),
        as_of_date: "2026-12-31".to_owned(),
    });
    let mut shift_missing_pages = BTreeMap::new();
    shift_missing_pages.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![expected("sel_1", "2026-12-31", "pt_9", &["z_report"])],
            items: vec![],
            next_cursor: None,
            watermark: "sh:1".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let import_pair = |excess_obs: i64, tail: i64| {
        SingleImportSource(ImportReconciliationPage {
            items: vec![ImportStreamRecord {
                stream_id: "str_1".to_owned(),
                currency: rub,
                boundary_cursor: 100,
                source_tail_cursor: tail,
                ack_cursor: 95,
                open_quarantine_count: 0,
                receivables_pair: TotalPair {
                    label: "open_receivables".to_owned(),
                    currency: rub,
                    expected_minor: 10_000,
                    observed_minor: 10_000,
                },
                unapplied_cash_pair: TotalPair {
                    label: "unapplied_cash".to_owned(),
                    currency: rub,
                    expected_minor: 5_000,
                    observed_minor: 5_000,
                },
                excess_pair: TotalPair {
                    label: "excess".to_owned(),
                    currency: rub,
                    expected_minor: 500,
                    observed_minor: excess_obs,
                },
                case_ref: format!("{IMPORT_RECON_ROUTE}?stream=str_1"),
                assignee_role: "import_owner".to_owned(),
                available_transition: ImportTransition::OpenReconciliation,
            }],
            next_cursor: None,
            watermark: format!("im:{tail}"),
            snapshot_version: if tail == 100 { "H" } else { "H+1" }.to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        })
    };

    // Initially three blocking causes with distinct owners: accountant, shift_owner, import_owner.
    let d = evaluate_draft_readiness(
        Some(&draft_open),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    let s = evaluate_shift_readiness(
        Some(&PagedShiftSource {
            pages: shift_missing_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    let i = evaluate_import_readiness(
        Some(&import_pair(499, 100)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    let mut exceptions = d.exceptions;
    exceptions.extend(s.exceptions);
    exceptions.extend(i.exceptions);
    let r_initial = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H",
        vec![d.snapshot, s.snapshot, i.snapshot],
        exceptions,
        vec![],
        chief_perms(),
    )
    .expect("initial Z158 readiness");
    assert!(!r_initial.can_execute_close);
    assert_eq!(r_initial.exceptions.len(), 3);
    let roles: Vec<&str> = r_initial
        .exceptions
        .iter()
        .map(|e| e.assignee_role.as_str())
        .collect();
    assert_eq!(roles, vec!["accountant", "shift_owner", "import_owner"]);

    // Fix import on H, clear draft & shift -> allowed, then H+1 blocks again.
    let d_ok = evaluate_draft_readiness(
        Some(&SingleDraftSource(DraftQueuePage {
            items: vec![],
            next_cursor: None,
            watermark: "d:2".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-31".to_owned(),
        })),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    let mut shift_ok_pages = BTreeMap::new();
    shift_ok_pages.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![expected("sel_1", "2026-12-31", "pt_9", &["z_report"])],
            items: vec![delivered("sel_1", "2026-12-31", "pt_9", &["z_report"])],
            next_cursor: None,
            watermark: "sh:2".to_owned(),
            snapshot_version: "H".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let s_ok = evaluate_shift_readiness(
        Some(&PagedShiftSource {
            pages: shift_ok_pages,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    let i_h = evaluate_import_readiness(
        Some(&import_pair(500, 100)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    let r_h = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H",
        vec![d_ok.snapshot.clone(), s_ok.snapshot.clone(), i_h.snapshot],
        vec![],
        vec![],
        chief_perms(),
    )
    .expect("H clear");
    assert!(r_h.can_execute_close);
    assert!(
        r_h.allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );

    // H+1 requires new slice.
    let i_h1 = evaluate_import_readiness(
        Some(&import_pair(500, 101)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    let r_h1 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H+1",
        vec![d_ok.snapshot.clone(), s_ok.snapshot, i_h1.snapshot.clone()],
        i_h1.exceptions.clone(),
        vec![],
        chief_perms(),
    )
    .expect("H+1 blocked");
    assert!(!r_h1.can_execute_close);
    assert_ne!(r_h.snapshot_digest, r_h1.snapshot_digest);

    // Disconnect shift source (Проверка возврата): never equals zero, cannot close.
    let s_off = evaluate_shift_readiness(
        None,
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert!(!s_off.snapshot.state.is_confirmed_zero());
    assert!(matches!(
        s_off.snapshot.state,
        ProviderState::Unavailable { .. }
    ));
    assert_eq!(
        s_off.transitions.get(&s_off.exceptions[0].exception_id),
        Some(&ShiftTransition::OpenShiftCase)
    );
    assert!(
        s_off.exceptions[0]
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("[transition=OPEN_SHIFT_CASE]"))
    );
    let mut off_exc = s_off.exceptions;
    off_exc.extend(i_h1.exceptions);
    let r_off = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H+1",
        vec![d_ok.snapshot, s_off.snapshot, i_h1.snapshot],
        off_exc,
        vec![],
        chief_perms(),
    )
    .expect("disconnected shift blocks close");
    assert!(!r_off.can_execute_close);
    assert!(!r_off.all_required_complete);
}

#[test]
fn forbidden_midstream_gap_and_genuine_empty_shift_pages() {
    // 403 Forbidden redacts case_ref while staying blocking.
    let mut forbid = BTreeMap::new();
    forbid.insert(
        None,
        Err(ProblemDetails::from_code("aifina.auth.permission_denied", "secret").with_status(403)),
    );
    let f = evaluate_shift_readiness(
        Some(&PagedShiftSource { pages: forbid }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert!(f.snapshot.details_redacted);
    assert!(f.snapshot.case_ref.is_none());
    assert!(matches!(f.snapshot.state, ProviderState::Forbidden { .. }));

    // Mid-stream gap keeps already discovered missing point and adds SHIFT_PAGE_INCOMPLETE.
    let mut gap = BTreeMap::new();
    gap.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![expected("sel_B", "2026-12-29", "pt_1", &["sales"])],
            items: vec![],
            next_cursor: Some("missing".to_owned()),
            watermark: "sh:1".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let g = evaluate_shift_readiness(
        Some(&PagedShiftSource { pages: gap }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert!(matches!(
        g.snapshot.state,
        ProviderState::IncompletePage {
            observed_count: 0,
            expected_count: Some(2)
        }
    ));
    assert!(g.exceptions.iter().any(|e| e.code == "SHIFT_POINT_MISSING"));
    assert!(
        g.exceptions
            .iter()
            .any(|e| e.code == "SHIFT_PAGE_INCOMPLETE")
    );

    // Genuine empty page with zero expected points -> ConfirmedZero.
    let mut empty = BTreeMap::new();
    empty.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![],
            items: vec![],
            next_cursor: None,
            watermark: "sh:0".to_owned(),
            snapshot_version: "s0".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let z = evaluate_shift_readiness(
        Some(&PagedShiftSource { pages: empty }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert_eq!(z.snapshot.state, ProviderState::ConfirmedZero);
    assert!(z.exceptions.is_empty());
}

#[test]
fn forbidden_on_page_two_redacts_page_one_and_preserves_explicit_transitions() {
    let mut page2_forbid = BTreeMap::new();
    page2_forbid.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![expected("sel_SECRET", "2026-12-30", "pt_1", &["sales"])],
            items: vec![delivered("sel_SECRET", "2026-12-30", "pt_1", &["sales"])],
            next_cursor: Some("p2".to_owned()),
            watermark: "sh:1".to_owned(),
            snapshot_version: "s1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    page2_forbid.insert(
        Some("p2".to_owned()),
        Err(ProblemDetails::from_code("aifina.auth.revoked", "page2-secret").with_status(403)),
    );
    let f2 = evaluate_shift_readiness(
        Some(&PagedShiftSource {
            pages: page2_forbid,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p8",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert!(matches!(f2.snapshot.state, ProviderState::Forbidden { .. }));
    assert!(f2.snapshot.details_redacted);
    assert!(f2.snapshot.case_ref.is_none());
    assert!(f2.duplicate_deliveries.is_empty());
    assert!(f2.transitions.is_empty());
    assert_eq!(f2.exceptions.len(), 1);
    assert!(f2.exceptions[0].case_ref.is_none());
    assert!(f2.exceptions[0].resolution_note.is_none());
    assert!(!f2.exceptions[0].object_ref.contains("sel_SECRET"));

    // Explicit transitions on both expected point and delivered record are preserved.
    let mut explicit_exp = expected("sel_E", "2026-12-30", "pt_missing", &["z_report"]);
    explicit_exp.available_transition = Some(ShiftTransition::DeliverMissingPart);
    let mut explicit_del = delivered("sel_E", "2026-12-30", "pt_dup", &["sales"]);
    explicit_del.available_transition = ShiftTransition::ReconcileDuplicate;
    let mut exp_pages = BTreeMap::new();
    exp_pages.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![
                explicit_exp,
                expected("sel_E", "2026-12-30", "pt_dup", &["sales", "returns"]),
            ],
            items: vec![explicit_del],
            next_cursor: None,
            watermark: "sh:9".to_owned(),
            snapshot_version: "s9".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let r = evaluate_shift_readiness(
        Some(&PagedShiftSource { pages: exp_pages }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    let missing = r
        .exceptions
        .iter()
        .find(|e| e.code == "SHIFT_POINT_MISSING")
        .expect("missing");
    assert_eq!(
        r.transitions.get(&missing.exception_id),
        Some(&ShiftTransition::DeliverMissingPart)
    );
    let part = r
        .exceptions
        .iter()
        .find(|e| e.code == "SHIFT_PART_MISSING")
        .expect("part");
    assert_eq!(
        r.transitions.get(&part.exception_id),
        Some(&ShiftTransition::ReconcileDuplicate)
    );

    // Partial manifest (expected_total=2, only 1 expected point returned and delivered) is incomplete.
    let mut partial_manifest = BTreeMap::new();
    partial_manifest.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![expected("sel_P", "2026-12-30", "pt_1", &["sales"])],
            items: vec![delivered("sel_P", "2026-12-30", "pt_1", &["sales"])],
            next_cursor: None,
            watermark: "sh:10".to_owned(),
            snapshot_version: "s10".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let pm = evaluate_shift_readiness(
        Some(&PagedShiftSource {
            pages: partial_manifest,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    assert!(matches!(
        pm.snapshot.state,
        ProviderState::IncompletePage {
            observed_count: 1,
            expected_count: Some(2)
        }
    ));
}

#[test]
fn z158_second_amount_set_three_causes_fix_h_then_h_plus_1_and_off() {
    let rub = CurrencyCode::RUB;
    let draft_open = SingleDraftSource(DraftQueuePage {
        items: vec![DraftQueueItem {
            doc_id: "doc_02J".to_owned(),
            version_status: DraftVersionStatus::Draft,
            draft_revision: 2,
            queue_ref: format!("{DRAFT_QUEUE_ROUTE}?doc=doc_02J"),
            assignee_role: "accountant".to_owned(),
            available_transition: DraftTransition::OpenDraftQueue,
        }],
        next_cursor: None,
        watermark: "d:20".to_owned(),
        snapshot_version: "H2".to_owned(),
        expected_total: Some(1),
        as_of_date: "2026-12-31".to_owned(),
    });
    let mut shift_missing = BTreeMap::new();
    shift_missing.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![expected("sel_2", "2026-12-31", "pt_12", &["z_report"])],
            items: vec![],
            next_cursor: None,
            watermark: "sh:20".to_owned(),
            snapshot_version: "H2".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let import_pair = |excess_obs: i64, tail: i64| {
        SingleImportSource(ImportReconciliationPage {
            items: vec![ImportStreamRecord {
                stream_id: "str_2".to_owned(),
                currency: rub,
                boundary_cursor: 200,
                source_tail_cursor: tail,
                ack_cursor: 190,
                open_quarantine_count: 0,
                receivables_pair: TotalPair {
                    label: "open_receivables".to_owned(),
                    currency: rub,
                    expected_minor: 25_000,
                    observed_minor: 25_000,
                },
                unapplied_cash_pair: TotalPair {
                    label: "unapplied_cash".to_owned(),
                    currency: rub,
                    expected_minor: 7_500,
                    observed_minor: 7_500,
                },
                excess_pair: TotalPair {
                    label: "excess".to_owned(),
                    currency: rub,
                    expected_minor: 1_250,
                    observed_minor: excess_obs,
                },
                case_ref: format!("{IMPORT_RECON_ROUTE}?stream=str_2"),
                assignee_role: "import_owner".to_owned(),
                available_transition: ImportTransition::OpenReconciliation,
            }],
            next_cursor: None,
            watermark: format!("im:{tail}"),
            snapshot_version: if tail == 200 { "H2" } else { "H2+1" }.to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        })
    };

    let d = evaluate_draft_readiness(
        Some(&draft_open),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    let s = evaluate_shift_readiness(
        Some(&PagedShiftSource {
            pages: shift_missing,
        }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    let i = evaluate_import_readiness(
        Some(&import_pair(1_249, 200)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    let mut exc = d.exceptions;
    exc.extend(s.exceptions);
    exc.extend(i.exceptions);
    let r_init = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H2",
        vec![d.snapshot, s.snapshot, i.snapshot],
        exc,
        vec![],
        chief_perms(),
    )
    .expect("Z158 second amounts initial");
    assert!(!r_init.can_execute_close);
    assert_eq!(r_init.exceptions.len(), 3);
    assert!(r_init.exceptions.iter().any(|e| {
        e.resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("-1"))
    }));

    let d_ok = evaluate_draft_readiness(
        Some(&SingleDraftSource(DraftQueuePage {
            items: vec![],
            next_cursor: None,
            watermark: "d:21".to_owned(),
            snapshot_version: "H2".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-31".to_owned(),
        })),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_DRAFT_PAGES,
    );
    let mut shift_ok = BTreeMap::new();
    shift_ok.insert(
        None,
        Ok(ShiftHandoverPage {
            expected_points: vec![expected("sel_2", "2026-12-31", "pt_12", &["z_report"])],
            items: vec![delivered("sel_2", "2026-12-31", "pt_12", &["z_report"])],
            next_cursor: None,
            watermark: "sh:21".to_owned(),
            snapshot_version: "H2".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let s_ok = evaluate_shift_readiness(
        Some(&PagedShiftSource { pages: shift_ok }),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_SHIFT_PAGES,
    );
    let i_h2 = evaluate_import_readiness(
        Some(&import_pair(1_250, 200)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    let r_h2 = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H2",
        vec![d_ok.snapshot.clone(), s_ok.snapshot.clone(), i_h2.snapshot],
        vec![],
        vec![],
        chief_perms(),
    )
    .expect("Z158 H2 clear");
    assert!(r_h2.can_execute_close);

    let i_h2_plus = evaluate_import_readiness(
        Some(&import_pair(1_250, 201)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_IMPORT_PAGES,
    );
    let r_h2_plus = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "H2+1",
        vec![d_ok.snapshot, s_ok.snapshot, i_h2_plus.snapshot],
        i_h2_plus.exceptions,
        vec![],
        chief_perms(),
    )
    .expect("Z158 H2+1 blocked");
    assert!(!r_h2_plus.can_execute_close);
}
