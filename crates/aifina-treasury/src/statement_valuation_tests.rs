use super::*;
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid};
use aifina_ports::BankStatementEntryStatus;

fn entry(
    minor: i64,
    currency: CurrencyCode,
    date: BusinessDate,
    is_credit: bool,
) -> RawBankStatementEntry {
    RawBankStatementEntry {
        external_entry_id: "ext-fx-1".to_owned(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: date,
        amount: Money::new(minor, currency).expect("valid money"),
        is_credit,
        counterparty_name: "Synthetic Supplier".to_owned(),
        counterparty_inn: "0000000000".to_owned(),
        purpose: "Synthetic payment".to_owned(),
        occurrence_seq: 1,
    }
}

#[test]
fn fx_half_even_missing_remove_restore_and_separate_totals() {
    let day1 = BusinessDate::parse("2026-12-21").expect("day1");
    let day2 = BusinessDate::parse("2026-12-22").expect("day2");
    let org = OrgId::generate();
    let acc_usd = PrefixedUlid::parse("bnk_01J00000000000000000000001").expect("usd acc");
    let acc_rub = PrefixedUlid::parse("bnk_01J00000000000000000000002").expect("rub acc");

    let mut usd = StatementValuationRecord::new(
        PaymentId::generate(),
        org.clone(),
        acc_usd,
        1,
        CurrencyCode::RUB,
        entry(125, CurrencyCode::USD, day1, false),
        Some("AI_SUGGESTED_SAAS".to_owned()),
    );
    let mut catalog = FxRateCatalog::new();

    // Missing rate: original 125 USD intact, zero fabricated RUB equivalent.
    usd.evaluate_initial_fx(&catalog).expect("missing ok");
    assert_eq!(
        usd.bank_fact.amount,
        Money::new(125, CurrencyCode::USD).expect("usd")
    );
    assert!(matches!(
        &usd.valuation,
        FxValuationState::MissingRate {
            functional_currency: CurrencyCode::RUB,
            requested_date,
            reason,
        } if *requested_date == day1 && reason.contains("MISSING_FX_RATE")
    ));

    // Add 9050 kopecks per 100 cents USD with HalfEven: 125 * 9050 / 100 = 11312.5 -> 11312.
    catalog
        .insert(FxRateQuote {
            from: CurrencyCode::USD,
            to: CurrencyCode::RUB,
            rate_date: day1,
            rate_num: 9050,
            rate_den: 100,
            source: "TRAINING_FIXTURE".to_owned(),
            rounding: RoundingMode::HalfEven,
        })
        .expect("insert quote");
    usd.evaluate_initial_fx(&catalog).expect("initial fx");
    let first_val = match &usd.valuation {
        FxValuationState::Valued(v) => v.clone(),
        other => panic!("expected valued, got {other:?}"),
    };
    assert_eq!(
        first_val.equivalent,
        Money::new(11312, CurrencyCode::RUB).expect("rub")
    );
    assert_eq!(first_val.rate_date, day1);
    assert_eq!(first_val.source, "TRAINING_FIXTURE");
    assert_eq!(first_val.rounding, RoundingMode::HalfEven);
    assert!(!first_val.explicit_recalc);
    assert_eq!(
        usd.bank_fact.amount,
        Money::new(125, CurrencyCode::USD).expect("usd")
    );

    // Remove rate, restore rate, and add a new quote on another date.
    assert!(
        catalog
            .remove(CurrencyCode::USD, CurrencyCode::RUB, day1)
            .is_some()
    );
    // Implicit recalc while pinned must be rejected, preserving prior valuation.
    let err = usd
        .recalculate_fx(&catalog, day1, false)
        .expect_err("implicit rejected");
    assert_eq!(err.status, 409);
    assert_eq!(usd.valuation, FxValuationState::Valued(first_val.clone()));

    // Explicit recalc while rate is removed marks missing and archives old snapshot.
    usd.recalculate_fx(&catalog, day1, true)
        .expect("explicit missing");
    assert!(matches!(
        usd.valuation,
        FxValuationState::MissingRate { .. }
    ));
    assert_eq!(usd.valuation_history.len(), 1);
    assert_eq!(usd.valuation_history[0], first_val);

    // Restore day1 quote and add day2 quote (9100/100).
    catalog
        .insert(FxRateQuote {
            from: CurrencyCode::USD,
            to: CurrencyCode::RUB,
            rate_date: day1,
            rate_num: 9050,
            rate_den: 100,
            source: "TRAINING_FIXTURE".to_owned(),
            rounding: RoundingMode::HalfEven,
        })
        .expect("restore day1");
    catalog
        .insert(FxRateQuote {
            from: CurrencyCode::USD,
            to: CurrencyCode::RUB,
            rate_date: day2,
            rate_num: 9100,
            rate_den: 100,
            source: "CATALOG_UPDATE".to_owned(),
            rounding: RoundingMode::HalfEven,
        })
        .expect("insert day2");

    // Re-evaluating initial does not overwrite once explicitly recalculated with day2.
    usd.recalculate_fx(&catalog, day2, true)
        .expect("explicit day2");
    match &usd.valuation {
        FxValuationState::Valued(v) => {
            assert_eq!(
                v.equivalent,
                Money::new(11375, CurrencyCode::RUB).expect("11375")
            );
            assert_eq!(v.rate_date, day2);
            assert!(v.explicit_recalc);
        }
        other => panic!("expected valued day2, got {other:?}"),
    }
    assert_eq!(usd.valuation_history.len(), 1);
    assert_eq!(
        usd.bank_fact.amount,
        Money::new(125, CurrencyCode::USD).expect("usd")
    );

    // Two manual article revisions preserve both plus initial proposal.
    let actor = ActorId::generate();
    usd.apply_article_edit(ArticleEditCommand {
        expected_source_version: 1,
        expected_revision: 0,
        author_id: actor.clone(),
        role_id: "accountant".to_owned(),
        article: "SOFTWARE_HOSTING".to_owned(),
        match_target: None,
        proposed_amount: None,
        reason: "Initial accountant classification".to_owned(),
        decided_at_ms: 1_000,
        period_closed: false,
        has_access: true,
        accept_enabled: true,
    })
    .expect("rev 1");
    usd.apply_article_edit(ArticleEditCommand {
        expected_source_version: 1,
        expected_revision: 1,
        author_id: actor,
        role_id: "chief_accountant".to_owned(),
        article: "CLOUD_INFRASTRUCTURE".to_owned(),
        match_target: None,
        proposed_amount: None,
        reason: "Refined cost center".to_owned(),
        decided_at_ms: 2_000,
        period_closed: false,
        has_access: true,
        accept_enabled: true,
    })
    .expect("rev 2");
    assert_eq!(usd.article_proposal.as_deref(), Some("AI_SUGGESTED_SAAS"));
    assert_eq!(usd.article_revisions.len(), 2);
    assert_eq!(usd.article_revisions[0].article, "SOFTWARE_HOSTING");
    assert_eq!(usd.article_revisions[1].article, "CLOUD_INFRASTRUCTURE");

    // Rollback view returns original currency while preserving full audit history.
    let rollback = usd.original_currency_view();
    assert_eq!(
        rollback.original_amount,
        Money::new(125, CurrencyCode::USD).expect("usd")
    );
    assert_eq!(rollback.revision_count, 2);
    assert_eq!(rollback.valuation_snapshot_count, 2);

    // RUB and USD totals stay strictly separate.
    let rub = StatementValuationRecord::new(
        PaymentId::generate(),
        org,
        acc_rub,
        1,
        CurrencyCode::RUB,
        entry(7_000_000, CurrencyCode::RUB, day1, false),
        None,
    );
    let totals = totals_by_currency(&[usd, rub]).expect("totals");
    assert_eq!(totals.len(), 2);
    assert_eq!(
        totals[&CurrencyCode::USD].outflow,
        Money::new(125, CurrencyCode::USD).expect("usd")
    );
    assert_eq!(
        totals[&CurrencyCode::RUB].outflow,
        Money::new(7_000_000, CurrencyCode::RUB).expect("rub")
    );
}

#[test]
fn concurrent_edit_diff_closed_period_and_revocation_recovery() {
    let day1 = BusinessDate::parse("2026-12-21").expect("day1");
    let mut rec = StatementValuationRecord::new(
        PaymentId::generate(),
        OrgId::generate(),
        PrefixedUlid::parse("bnk_01J00000000000000000000003").expect("acc"),
        5,
        CurrencyCode::RUB,
        entry(7_000_000, CurrencyCode::RUB, day1, false),
        Some("INITIAL_PROP".to_owned()),
    );
    let dev1 = ActorId::generate();
    let dev2 = ActorId::generate();

    // Device 1 saves article on version 5 / rev 0.
    rec.apply_article_edit(ArticleEditCommand {
        expected_source_version: 5,
        expected_revision: 0,
        author_id: dev1.clone(),
        role_id: "accountant".to_owned(),
        article: "RENT".to_owned(),
        match_target: Some("req_rent".to_owned()),
        proposed_amount: None,
        reason: "Rent agreement".to_owned(),
        decided_at_ms: 100,
        period_closed: false,
        has_access: true,
        accept_enabled: true,
    })
    .expect("device 1 ok");

    // Device 2 edits match target and picks a different amount on stale rev 0.
    let proposed_rub = Money::new(7_000_001, CurrencyCode::RUB).expect("proposed money");
    let conflict = match rec.apply_article_edit(ArticleEditCommand {
        expected_source_version: 5,
        expected_revision: 0,
        author_id: dev2.clone(),
        role_id: "accountant".to_owned(),
        article: "ONE_OFF_SERVICE".to_owned(),
        match_target: Some("req_service".to_owned()),
        proposed_amount: Some(proposed_rub),
        reason: "Second device edit".to_owned(),
        decided_at_ms: 200,
        period_closed: false,
        has_access: true,
        accept_enabled: true,
    }) {
        Err(ArticleEditError::Conflict(diff)) => diff,
        other => panic!("expected conflict diff, got {other:?}"),
    };
    assert_eq!(conflict.expected_revision, 0);
    assert_eq!(conflict.current_revision, 1);
    assert_eq!(conflict.winning_author_id, Some(dev1));
    assert!(conflict.diffs.iter().any(|d| d.field == "article"));
    assert!(conflict.diffs.iter().any(|d| d.field == "matchTarget"));
    assert!(conflict.diffs.iter().any(|d| d.field == "amount"
        && d.immutable
        && d.current_value.as_deref() == Some(r#"{"currency":"RUB","minor":"7000000"}"#)
        && d.incoming_value.as_deref() == Some(r#"{"currency":"RUB","minor":"7000001"}"#)));
    assert_eq!(rec.bank_fact.amount.minor, 7_000_000);

    // L0 wire boundary: ArticleConflictComparison & PendingEditProposal serialize money strictly
    // as {"currency":"RUB","minor":"7000001"} (canonical string minor, zero numeric money fields)
    // and round-trip cleanly under RFC 8785 JCS.
    let conflict_value = serde_json::to_value(&conflict).expect("conflict json value");
    let proposal_obj = conflict_value
        .get("unsavedProposal")
        .and_then(|v| v.as_object())
        .expect("unsavedProposal object");
    assert!(!proposal_obj.contains_key("proposedAmountMinor"));
    let proposed_wire = proposal_obj
        .get("proposedAmount")
        .expect("proposedAmount present");
    assert_eq!(
        proposed_wire,
        &serde_json::json!({ "currency": "RUB", "minor": "7000001" })
    );
    assert!(
        proposed_wire
            .get("minor")
            .and_then(|v| v.as_str())
            .is_some(),
        "minor must be a JSON string, never a number"
    );
    let jcs_str =
        aifina_core::canonicalize_jcs_value(&conflict_value).expect("rfc8785 jcs canonicalize");
    assert!(jcs_str.contains(r#""proposedAmount":{"currency":"RUB","minor":"7000001"}"#));
    assert!(!jcs_str.contains(r#""proposedAmountMinor""#));
    let round_trip: ArticleConflictComparison =
        serde_json::from_str(&jcs_str).expect("jcs round-trip");
    assert_eq!(round_trip, conflict);
    // Negative case: numeric minor on wire must be rejected.
    let bad_numeric = r#"{"baseRevision":0,"proposedArticle":"X","proposedAmount":{"currency":"RUB","minor":7000001}}"#;
    assert!(serde_json::from_str::<PendingEditProposal>(bad_numeric).is_err());

    let saved_proposal = conflict.unsaved_proposal;

    // Revoked access hides data on read and write (no leaked amounts/articles).
    let read_err = rec.read_authorized(false).expect_err("read revoked");
    assert_eq!(read_err.status, 403);
    assert!(!read_err.detail.contains("7000000"));
    assert!(!read_err.detail.contains("RENT"));
    let write_err = rec.apply_article_edit(ArticleEditCommand {
        expected_source_version: 5,
        expected_revision: 1,
        author_id: dev2.clone(),
        role_id: "accountant".to_owned(),
        article: saved_proposal.proposed_article.clone(),
        match_target: saved_proposal.proposed_match_target.clone(),
        proposed_amount: None,
        reason: "Retry while revoked".to_owned(),
        decided_at_ms: 250,
        period_closed: false,
        has_access: false,
        accept_enabled: true,
    });
    assert!(matches!(write_err, Err(ArticleEditError::Problem(ref p)) if p.status == 403));

    // Closed period cannot be rewritten even with valid access.
    let closed_err = rec.apply_article_edit(ArticleEditCommand {
        expected_source_version: 5,
        expected_revision: 1,
        author_id: dev2,
        role_id: "accountant".to_owned(),
        article: saved_proposal.proposed_article.clone(),
        match_target: saved_proposal.proposed_match_target.clone(),
        proposed_amount: None,
        reason: "Retry after period close".to_owned(),
        decided_at_ms: 300,
        period_closed: true,
        has_access: true,
        accept_enabled: true,
    });
    assert!(matches!(closed_err, Err(ArticleEditError::Problem(ref p)) if p.status == 409));

    // After re-grant, device 1's winning revision and device 2's unsaved proposal are both intact.
    let visible = rec.read_authorized(true).expect("access restored");
    assert_eq!(visible.last_confirmed_revision, 1);
    assert_eq!(visible.article_revisions[0].article, "RENT");
    assert_eq!(visible.bank_fact.amount.minor, 7_000_000);
    assert_eq!(saved_proposal.proposed_article, "ONE_OFF_SERVICE");
}

#[test]
fn six_item_batch_report_keeps_disputed_days_open_across_restart() {
    let items = vec![
        AttemptLineSummary {
            line_index: 0,
            disposition: EntryDisposition::New,
            selected: true,
            reason_code: None,
            statement_tx_id: None,
        },
        AttemptLineSummary {
            line_index: 1,
            disposition: EntryDisposition::New,
            selected: true,
            reason_code: None,
            statement_tx_id: None,
        },
        AttemptLineSummary {
            line_index: 2,
            disposition: EntryDisposition::Duplicate,
            selected: false,
            reason_code: Some("REPLAY_PRIOR_DAY".to_owned()),
            statement_tx_id: None,
        },
        AttemptLineSummary {
            line_index: 3,
            disposition: EntryDisposition::PendingReview,
            selected: false,
            reason_code: Some("AMBIGUOUS_MATCH".to_owned()),
            statement_tx_id: None,
        },
        AttemptLineSummary {
            line_index: 4,
            disposition: EntryDisposition::PendingReview,
            selected: false,
            reason_code: Some("MISSING_ARTICLE".to_owned()),
            statement_tx_id: None,
        },
        AttemptLineSummary {
            line_index: 5,
            disposition: EntryDisposition::Rejected,
            selected: false,
            reason_code: Some("INVALID_DATE".to_owned()),
            statement_tx_id: None,
        },
    ];
    let report = summarize_batch(&items, CoverageStatus::Complete);
    assert_eq!(report.added_count, 2);
    assert_eq!(report.duplicate_count, 1);
    assert_eq!(report.pending_review_count, 2);
    assert_eq!(report.rejected_count, 1);
    assert_eq!(report.unprocessed.len(), 3);
    assert!(report.disputed_days_open);
    assert_eq!(report.coverage, CoverageStatus::Partial);

    let json = serde_json::to_string(&report).expect("serialize");
    let restored: BatchDispositionReport = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(restored, report);
}
