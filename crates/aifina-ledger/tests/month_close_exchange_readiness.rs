//! Tests for paged external exchange receipt readiness (`J04g` / `Z159`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_core::{CurrencyCode, ProblemDetails};
use aifina_ledger::domain::month_close::readiness::batches::{
    BatchItemOutcome, BatchTransition, DEFAULT_MAX_BATCH_PAGES, POSTING_BATCH_ROUTE,
    PostingBatchPage, PostingBatchPort, PostingBatchRow, evaluate_batch_readiness,
};
use aifina_ledger::domain::month_close::readiness::exchange::{
    DEFAULT_MAX_EXCHANGE_PAGES, EXTERNAL_EXCHANGE_ROUTE, ExchangeDeliveryStage,
    ExchangeReceiptPage, ExchangeReceiptRecord, ExchangeTransition, ExternalExchangePort,
    evaluate_exchange_readiness,
};
use aifina_ledger::domain::month_close::readiness::originals::{
    DEFAULT_MAX_ORIGINAL_PAGES, ORIGINAL_MATCH_ROUTE, OriginalMatchingPort, OriginalPairPage,
    OriginalPairRecord, OriginalSideVersion, OriginalTransition, PairResolutionState,
    evaluate_original_readiness,
};
use aifina_ledger::domain::month_close::readiness::{
    ProviderState, ReadinessAction, ReadinessPermissions, evaluate_readiness,
};

const EVAL_AT_MS: i64 = 1_798_700_000_000;
const MAX_AGE_SECS: i64 = 3600;

struct PagedExchangeSource {
    pages: BTreeMap<Option<String>, Result<ExchangeReceiptPage, ProblemDetails>>,
    read_calls: AtomicU64,
}

impl PagedExchangeSource {
    fn new(pages: BTreeMap<Option<String>, Result<ExchangeReceiptPage, ProblemDetails>>) -> Self {
        Self {
            pages,
            read_calls: AtomicU64::new(0),
        }
    }
}

impl ExternalExchangePort for PagedExchangeSource {
    fn read_exchange_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<ExchangeReceiptPage, ProblemDetails> {
        self.read_calls.fetch_add(1, Ordering::Relaxed);
        self.pages
            .get(&cursor.map(ToOwned::to_owned))
            .cloned()
            .unwrap_or_else(|| {
                Err(ProblemDetails::from_code("aifina.edo.missing_page", "gap").with_status(503))
            })
    }
}

struct SingleBatchSource(PostingBatchPage);

impl PostingBatchPort for SingleBatchSource {
    fn read_batch_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<PostingBatchPage, ProblemDetails> {
        Ok(self.0.clone())
    }
}

struct SingleOriginalSource(OriginalPairPage);

impl OriginalMatchingPort for SingleOriginalSource {
    fn read_original_pair_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<OriginalPairPage, ProblemDetails> {
        Ok(self.0.clone())
    }
}

fn chief_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ])
}

fn rec(
    delivery_key: &str,
    stage: ExchangeDeliveryStage,
    last_exchange_at_ms: Option<i64>,
    send_count: u64,
    transition: ExchangeTransition,
) -> ExchangeReceiptRecord {
    ExchangeReceiptRecord {
        delivery_key: delivery_key.to_owned(),
        envelope_id: format!("env_{delivery_key}"),
        document_id: Some(format!("doc_{delivery_key}")),
        operator_code: "OP_A".to_owned(),
        delivery_stage: stage,
        last_exchange_at_ms,
        resend_allowed: false,
        send_count,
        case_ref: format!("{EXTERNAL_EXCHANGE_ROUTE}?key={delivery_key}"),
        assignee_role: "exchange_operator".to_owned(),
        available_transition: transition,
    }
}

fn single_page(items: Vec<ExchangeReceiptRecord>, version: &str) -> PagedExchangeSource {
    let expected = u64::try_from(items.len()).unwrap_or(u64::MAX);
    let mut pages = BTreeMap::new();
    pages.insert(
        None,
        Ok(ExchangeReceiptPage {
            items,
            next_cursor: None,
            watermark: format!("wm:{version}"),
            snapshot_version: version.to_owned(),
            expected_total: Some(expected),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    PagedExchangeSource::new(pages)
}

#[test]
fn z159_unknown_outcome_becomes_distinct_operator_refusal_without_new_send() {
    let key = "dk-z153-01";
    let unknown_src = single_page(
        vec![rec(
            key,
            ExchangeDeliveryStage::UnknownOutcome {
                job_id: "job_01".to_owned(),
                last_exchange_at_ms: Some(EVAL_AT_MS - 120_000),
            },
            Some(EVAL_AT_MS - 120_000),
            1,
            ExchangeTransition::ReconcileByOriginalKey,
        )],
        "ex-v1",
    );
    let r_unknown = evaluate_exchange_readiness(
        Some(&unknown_src),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert_eq!(
        r_unknown.snapshot.state,
        ProviderState::UnknownOutcome {
            source_key: key.to_owned()
        }
    );
    assert_eq!(r_unknown.exceptions.len(), 1);
    assert_eq!(r_unknown.exceptions[0].code, "EXCHANGE_OUTCOME_UNKNOWN");
    assert_eq!(r_unknown.exceptions[0].assignee_role, "exchange_operator");
    let note_u = r_unknown.exceptions[0]
        .resolution_note
        .as_deref()
        .expect("note");
    assert!(note_u.contains("sendCount=1"));
    assert!(note_u.contains("ageSecs=120"));
    assert!(note_u.contains("resendAllowed=false"));
    assert!(note_u.contains("transition=RECONCILE_BY_ORIGINAL_KEY"));
    assert_eq!(unknown_src.read_calls.load(Ordering::Relaxed), 1);

    let readiness_u = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "ex-v1",
        vec![r_unknown.snapshot],
        r_unknown.exceptions,
        vec![],
        chief_perms(),
    )
    .expect("readiness unknown");
    assert!(!readiness_u.can_execute_close);
    assert!(
        readiness_u
            .allowed_actions
            .contains(&ReadinessAction::ReconcileByOriginalKey)
    );

    // Subsequent read observes operator refusal for the SAME key with send_count still 1.
    let refused_src = single_page(
        vec![rec(
            key,
            ExchangeDeliveryStage::Refused {
                receipt_id: "rcp_ref_01".to_owned(),
                reason_code: "FINAL_REJECTED".to_owned(),
                recorded_at_ms: EVAL_AT_MS - 30_000,
            },
            Some(EVAL_AT_MS - 30_000),
            1,
            ExchangeTransition::InspectOperatorRefusal,
        )],
        "ex-v2",
    );
    let r_refused = evaluate_exchange_readiness(
        Some(&refused_src),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert_eq!(
        r_refused.snapshot.state,
        ProviderState::HasFindings {
            blocking_count: 1,
            warning_count: 0
        }
    );
    assert_eq!(r_refused.exceptions.len(), 1);
    assert_eq!(r_refused.exceptions[0].code, "EXCHANGE_OPERATOR_REFUSED");
    assert_ne!(r_refused.exceptions[0].code, "EXCHANGE_OUTCOME_UNKNOWN");
    let note_r = r_refused.exceptions[0]
        .resolution_note
        .as_deref()
        .expect("note");
    assert!(note_r.contains("receiptId=rcp_ref_01"));
    assert!(note_r.contains("reasonCode=FINAL_REJECTED"));
    assert!(note_r.contains("sendCount=1"));
    assert!(note_r.contains("ageSecs=30"));
    assert!(note_r.contains("resendAllowed=false"));
    assert!(note_r.contains("transition=INSPECT_OPERATOR_REFUSAL"));
    assert_eq!(refused_src.read_calls.load(Ordering::Relaxed), 1);

    let readiness_r = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "ex-v2",
        vec![r_refused.snapshot],
        r_refused.exceptions,
        vec![],
        chief_perms(),
    )
    .expect("readiness refused");
    assert!(!readiness_r.can_execute_close);
    assert!(
        !readiness_r
            .allowed_actions
            .contains(&ReadinessAction::ReconcileByOriginalKey)
    );
    assert!(
        readiness_r
            .allowed_actions
            .contains(&ReadinessAction::RefreshReadiness)
    );
}

#[test]
fn z159_three_copies_batch_46_of_47_original_125001_vs_125000_and_exchange() {
    // Copy 1 (Z146): 46 sealed groups out of 47 -> single blocking prohibition.
    let mut rows = Vec::new();
    for i in 1..=46 {
        rows.push(PostingBatchRow {
            batch_id: "batch_z146".to_owned(),
            doc_id: format!("doc_{i:02}"),
            source_key: None,
            outcome: BatchItemOutcome::Posted {
                posting_group_id: format!("grp_{i:02}"),
                sealed_entry_count: 2,
            },
            case_ref: format!("{POSTING_BATCH_ROUTE}/doc_{i:02}"),
            assignee_role: "batch_operator".to_owned(),
            available_transition: BatchTransition::None,
        });
    }
    rows.push(PostingBatchRow {
        batch_id: "batch_z146".to_owned(),
        doc_id: "doc_47".to_owned(),
        source_key: Some("src_47".to_owned()),
        outcome: BatchItemOutcome::Failed {
            code: "validation_failed".to_owned(),
        },
        case_ref: format!("{POSTING_BATCH_ROUTE}/doc_47"),
        assignee_role: "batch_operator".to_owned(),
        available_transition: BatchTransition::OpenBatchRow,
    });
    let batch_res = evaluate_batch_readiness(
        Some(&SingleBatchSource(PostingBatchPage {
            batch_id: "batch_z146".to_owned(),
            expected_group_count: 47,
            items: rows,
            next_cursor: None,
            watermark: "b:47".to_owned(),
            snapshot_version: "bv1".to_owned(),
            expected_total: Some(47),
            as_of_date: "2026-12-31".to_owned(),
        })),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_BATCH_PAGES,
    );
    assert_eq!(batch_res.exceptions.len(), 2);
    assert!(
        batch_res
            .exceptions
            .iter()
            .any(|e| e.code == "BATCH_GROUP_COUNT_MISMATCH")
    );
    assert_eq!(batch_res.snapshot.boundary.observed_count, 46);
    assert_eq!(batch_res.snapshot.boundary.expected_count, Some(47));

    // Copy 2 (Z150): 125001 vs 125000 -> both versions visible before choice.
    let orig_res = evaluate_original_readiness(
        Some(&SingleOriginalSource(OriginalPairPage {
            items: vec![OriginalPairRecord {
                pair_key: "pair_z150".to_owned(),
                existing: OriginalSideVersion {
                    doc_id: "doc_scan".to_owned(),
                    revision: 1,
                    source_channel: "SCAN".to_owned(),
                    currency: CurrencyCode::RUB,
                    total_minor: 125_001,
                    signed_date: "2026-12-28".to_owned(),
                },
                candidate: OriginalSideVersion {
                    doc_id: "doc_edo".to_owned(),
                    revision: 1,
                    source_channel: "EDO".to_owned(),
                    currency: CurrencyCode::RUB,
                    total_minor: 125_000,
                    signed_date: "2026-12-28".to_owned(),
                },
                state: PairResolutionState::UnresolvedConflict,
                compare_ref: format!("{ORIGINAL_MATCH_ROUTE}?pair=pair_z150"),
                assignee_role: "archive_reviewer".to_owned(),
                available_transition: OriginalTransition::CompareBothVersions,
            }],
            next_cursor: None,
            watermark: "o:1".to_owned(),
            snapshot_version: "ov1".to_owned(),
            expected_total: Some(1),
            as_of_date: "2026-12-31".to_owned(),
        })),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        DEFAULT_MAX_ORIGINAL_PAGES,
    );
    assert!(matches!(
        orig_res.snapshot.state,
        ProviderState::VersionConflict { .. }
    ));
    let orig_note = orig_res.exceptions[0]
        .resolution_note
        .as_deref()
        .expect("diff");
    assert!(orig_note.contains("125001") && orig_note.contains("125000"));

    // Copy 3 (Z153): single send, then refused (different key, second amount domain test).
    let ex_src = single_page(
        vec![rec(
            "dk-z153-alt",
            ExchangeDeliveryStage::Refused {
                receipt_id: "rcp_ref_02".to_owned(),
                reason_code: "DISCREPANCY".to_owned(),
                recorded_at_ms: EVAL_AT_MS - 10_000,
            },
            Some(EVAL_AT_MS - 10_000),
            1,
            ExchangeTransition::InspectOperatorRefusal,
        )],
        "ex-alt",
    );
    let ex_res = evaluate_exchange_readiness(
        Some(&ex_src),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert_eq!(ex_res.exceptions[0].code, "EXCHANGE_OPERATOR_REFUSED");
    assert!(
        ex_res.exceptions[0]
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("sendCount=1"))
    );

    let combined = evaluate_readiness(
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "z159",
        vec![batch_res.snapshot, orig_res.snapshot, ex_res.snapshot],
        [batch_res.exceptions, orig_res.exceptions, ex_res.exceptions].concat(),
        vec![],
        chief_perms(),
    )
    .expect("z159 combined");
    assert!(!combined.can_execute_close);
    assert_eq!(combined.exceptions.len(), 4);
}

#[test]
fn freshness_queued_ambiguous_duplicate_send_and_clear() {
    // Fresh accepted receipt -> Clear.
    let fresh = evaluate_exchange_readiness(
        Some(&single_page(
            vec![rec(
                "dk-ok",
                ExchangeDeliveryStage::Accepted {
                    receipt_id: "rcp_ok".to_owned(),
                    confirmed_at_ms: EVAL_AT_MS - 60_000,
                },
                Some(EVAL_AT_MS - 30_000),
                1,
                ExchangeTransition::None,
            )],
            "f1",
        )),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert_eq!(fresh.snapshot.state, ProviderState::Clear);
    assert!(fresh.exceptions.is_empty());

    // Stale accepted receipt (7200s > 3600s) -> EXCHANGE_RECEIPT_STALE even with fresh poll.
    let stale = evaluate_exchange_readiness(
        Some(&single_page(
            vec![rec(
                "dk-stale",
                ExchangeDeliveryStage::Accepted {
                    receipt_id: "rcp_old".to_owned(),
                    confirmed_at_ms: EVAL_AT_MS - 7_200_000,
                },
                Some(EVAL_AT_MS - 10_000),
                1,
                ExchangeTransition::RefreshExchangeStatus,
            )],
            "f2",
        )),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert_eq!(stale.exceptions[0].code, "EXCHANGE_RECEIPT_STALE");
    assert!(
        stale.exceptions[0]
            .resolution_note
            .as_deref()
            .is_some_and(|n| n.contains("ageSecs=7200") && n.contains("maxAgeSecs=3600"))
    );

    // Queued + AmbiguousOrder + duplicate send -> all 4 blocking findings reported.
    let mixed = evaluate_exchange_readiness(
        Some(&single_page(
            vec![
                rec(
                    "dk-q",
                    ExchangeDeliveryStage::Queued {
                        job_id: "job_q".to_owned(),
                        delivery_confirmed: false,
                    },
                    None,
                    1,
                    ExchangeTransition::RefreshExchangeStatus,
                ),
                rec(
                    "dk-amb",
                    ExchangeDeliveryStage::AmbiguousOrder {
                        observed_states: vec!["FINAL_REJECTED".to_owned(), "ANNULLED".to_owned()],
                    },
                    Some(EVAL_AT_MS - 5000),
                    2,
                    ExchangeTransition::ReconcileAmbiguousOrder,
                ),
            ],
            "f3",
        )),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    let codes: Vec<&str> = mixed.exceptions.iter().map(|e| e.code.as_str()).collect();
    assert!(codes.contains(&"EXCHANGE_DELIVERY_PENDING"));
    assert!(codes.contains(&"EXCHANGE_AMBIGUOUS_ORDER"));
    assert!(codes.contains(&"EXCHANGE_DUPLICATE_SEND"));
}

#[test]
fn disconnected_forbidden_midstream_gap_dedup_and_genuine_empty_page() {
    // Disconnected adapter (Проверка возврата): Unavailable, never ConfirmedZero.
    let off = evaluate_exchange_readiness(
        None,
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert!(!off.snapshot.state.is_confirmed_zero());
    assert!(matches!(
        off.snapshot.state,
        ProviderState::Unavailable { .. }
    ));
    assert_eq!(off.exceptions[0].code, "EXCHANGE_ADAPTER_DISCONNECTED");

    // 403 Forbidden redacts details while keeping obstacle visible.
    let mut forbid = BTreeMap::new();
    forbid.insert(
        None,
        Err(ProblemDetails::from_code("aifina.auth.permission_denied", "secret").with_status(403)),
    );
    let f = evaluate_exchange_readiness(
        Some(&PagedExchangeSource::new(forbid)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert!(f.snapshot.details_redacted);
    assert!(f.snapshot.case_ref.is_none());
    assert!(f.exceptions[0].resolution_note.is_none());
    assert!(matches!(f.snapshot.state, ProviderState::Forbidden { .. }));

    // Mid-stream gap preserves page-1 refusal and adds EXCHANGE_PAGE_INCOMPLETE.
    let mut gap = BTreeMap::new();
    gap.insert(
        None,
        Ok(ExchangeReceiptPage {
            items: vec![rec(
                "dk-p1",
                ExchangeDeliveryStage::Refused {
                    receipt_id: "rcp_p1".to_owned(),
                    reason_code: "REJECTED".to_owned(),
                    recorded_at_ms: EVAL_AT_MS - 10_000,
                },
                Some(EVAL_AT_MS - 10_000),
                1,
                ExchangeTransition::InspectOperatorRefusal,
            )],
            next_cursor: Some("missing".to_owned()),
            watermark: "wm:1".to_owned(),
            snapshot_version: "g1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let g = evaluate_exchange_readiness(
        Some(&PagedExchangeSource::new(gap)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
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
            .any(|e| e.code == "EXCHANGE_OPERATOR_REFUSED")
    );
    assert!(
        g.exceptions
            .iter()
            .any(|e| e.code == "EXCHANGE_PAGE_INCOMPLETE")
    );

    // Multi-page dedup by delivery_key completes cleanly.
    let mut multi = BTreeMap::new();
    multi.insert(
        None,
        Ok(ExchangeReceiptPage {
            items: vec![rec(
                "dk-1",
                ExchangeDeliveryStage::Accepted {
                    receipt_id: "rcp_1".to_owned(),
                    confirmed_at_ms: EVAL_AT_MS - 10_000,
                },
                Some(EVAL_AT_MS - 10_000),
                1,
                ExchangeTransition::None,
            )],
            next_cursor: Some("c2".to_owned()),
            watermark: "wm:1".to_owned(),
            snapshot_version: "m1".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    multi.insert(
        Some("c2".to_owned()),
        Ok(ExchangeReceiptPage {
            items: vec![
                rec(
                    "dk-1",
                    ExchangeDeliveryStage::Accepted {
                        receipt_id: "rcp_1".to_owned(),
                        confirmed_at_ms: EVAL_AT_MS - 10_000,
                    },
                    Some(EVAL_AT_MS - 10_000),
                    1,
                    ExchangeTransition::None,
                ),
                rec(
                    "dk-2",
                    ExchangeDeliveryStage::Accepted {
                        receipt_id: "rcp_2".to_owned(),
                        confirmed_at_ms: EVAL_AT_MS - 20_000,
                    },
                    Some(EVAL_AT_MS - 20_000),
                    1,
                    ExchangeTransition::None,
                ),
            ],
            next_cursor: None,
            watermark: "wm:2".to_owned(),
            snapshot_version: "m2".to_owned(),
            expected_total: Some(2),
            as_of_date: "2026-12-31".to_owned(),
        }),
    );
    let m = evaluate_exchange_readiness(
        Some(&PagedExchangeSource::new(multi)),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert_eq!(m.snapshot.state, ProviderState::Clear);
    assert_eq!(m.snapshot.boundary.observed_count, 2);

    // Genuine empty complete page -> ConfirmedZero.
    let z = evaluate_exchange_readiness(
        Some(&single_page(vec![], "z0")),
        "org_01JA",
        "RSBU",
        "2026-12",
        "p7",
        "2026-12-31",
        EVAL_AT_MS,
        MAX_AGE_SECS,
        DEFAULT_MAX_EXCHANGE_PAGES,
    );
    assert_eq!(z.snapshot.state, ProviderState::ConfirmedZero);
    assert!(z.exceptions.is_empty());
}
