//! Incremental bank statement replay checks by payment rail reference and position policy.
#![forbid(unsafe_code)]

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, OrgId, PaymentId, PrefixedUlid,
};
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry, bank::SettledRail};
use aifina_treasury::dedup::{
    DedupError, IncrementalPositionMode, StatementDedupEngine, StatementScope,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_entry(
    ext: &str,
    mutable: bool,
    sbp: Option<&str>,
    status: Status,
    day: &str,
    minor: i64,
    seq: u64,
) -> Result<RawBankStatementEntry, Box<dyn std::error::Error>> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: mutable,
        rrn: None,
        sbp_trx_id: sbp.map(str::to_owned),
        settled_rail: sbp.map(|_| SettledRail::Sbp),
        status,
        booking_date: BusinessDate::parse(day)?,
        amount: Money::new(minor, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Counterparty".into(),
        counterparty_inn: "7707083893".into(),
        purpose: "Payment".into(),
        occurrence_seq: seq,
    })
}

fn scope(org_n: u64, acc_n: u64) -> Result<StatementScope, Box<dyn std::error::Error>> {
    Ok(StatementScope {
        org: OrgId::from_parts(1, 0, org_n),
        account: PrefixedUlid::from_parts("acc", 1, 0, acc_n)?,
    })
}

#[test]
fn z112_incremental_unconfirmed_reverse_rail_order_and_mutable_id_swap() -> TestResult {
    let sc = scope(1, 1)?;
    let mut counter = 0u64;
    let mut next_id = || {
        counter += 1;
        PaymentId::from_parts(1, 0, counter).into()
    };
    let r = make_entry(
        "file-r",
        false,
        Some("r"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        0,
    )?;
    let u = make_entry(
        "file-u",
        false,
        Some("u"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        1,
    )?;
    let mut seeded =
        StatementDedupEngine::merge_complete_with_ids(&sc, &[], &[r, u], &mut next_id)?.rows;
    let j_id = JournalEntryId::from_parts(2, 0, 1);
    seeded[0].journal_entry_id = Some(j_id.clone());

    // Reverse [U, R] with changed mutable external IDs and same rail refs.
    let u_api = make_entry(
        "tmp-u-2",
        true,
        Some("u"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        0,
    )?;
    let r_api = make_entry(
        "tmp-r-2",
        true,
        Some("r"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        1,
    )?;
    let out1 = StatementDedupEngine::merge_incremental(
        &sc,
        &seeded,
        &[u_api.clone(), r_api],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )?;
    assert_eq!(out1.rows.len(), 2);
    assert_eq!(
        out1.resolved_ids,
        vec![seeded[1].id.clone(), seeded[0].id.clone()]
    );
    assert_eq!(out1.rows[0].journal_entry_id.as_ref(), Some(&j_id));

    // Tail replay containing only U leaves R intact with zero new rows.
    let out2 = StatementDedupEngine::merge_incremental(
        &sc,
        &out1.rows,
        &[u_api],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )?;
    assert_eq!(out2.rows.len(), 2);
    assert_eq!(out2.resolved_ids, vec![seeded[1].id.clone()]);
    assert_eq!(out2.rows[0].journal_entry_id.as_ref(), Some(&j_id));

    // Direction mismatch on stable rail reference must conflict.
    let mut wrong_dir = make_entry(
        "tmp-r-bad-dir",
        true,
        Some("r"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        0,
    )?;
    wrong_dir.is_credit = true;
    let err = StatementDedupEngine::merge_incremental(
        &sc,
        &out2.rows,
        &[wrong_dir],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )
    .expect_err("direction mismatch must conflict");
    assert!(matches!(err, DedupError::Conflict));
    Ok(())
}

#[test]
fn z113_and_z114_unconfirmed_ignores_ordinal_unless_explicitly_confirmed() -> TestResult {
    let sc = scope(1, 2)?;
    let mut counter = 0u64;
    let mut next_id = || {
        counter += 1;
        PaymentId::from_parts(1, 0, counter).into()
    };
    let t0 = make_entry(
        "tmp-0",
        true,
        None,
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        0,
    )?;
    let t1 = make_entry(
        "tmp-1",
        true,
        None,
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        1,
    )?;
    let mut prior =
        StatementDedupEngine::merge_complete_with_ids(&sc, &[], &[t0, t1], &mut next_id)?.rows;
    let j_id = JournalEntryId::from_parts(4, 0, 1);
    prior[0].journal_entry_id = Some(j_id.clone());

    // Even with occurrence_seq=1 populated, Unconfirmed mode MUST NOT trust it as absolute.
    let incoming_seq1 = make_entry(
        "tmp-new",
        true,
        None,
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        1,
    )?;
    let err = StatementDedupEngine::merge_incremental(
        &sc,
        &prior,
        std::slice::from_ref(&incoming_seq1),
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )
    .expect_err("Unconfirmed must not trust occurrence_seq without stable ref");
    assert!(matches!(err, DedupError::Conflict));

    // Only explicit ConfirmedProviderOrdinal binds occurrence_seq=1 directly to row 1.
    let confirmed = StatementDedupEngine::merge_incremental(
        &sc,
        &prior,
        &[incoming_seq1],
        IncrementalPositionMode::ConfirmedProviderOrdinal,
        &mut next_id,
    )?;
    assert_eq!(confirmed.rows.len(), 2);
    assert_eq!(confirmed.resolved_ids, vec![prior[1].id.clone()]);
    assert_eq!(confirmed.rows[0].journal_entry_id.as_ref(), Some(&j_id));

    // Amount conflict on rail reference leaves prior rows unchanged (Z114).
    let r_seed = make_entry(
        "r-id",
        false,
        Some("r-z114"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        0,
    )?;
    let with_r = StatementDedupEngine::merge_incremental(
        &sc,
        &confirmed.rows,
        &[r_seed],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )?
    .rows;
    let r_bad_amt = make_entry(
        "r-id-2",
        true,
        Some("r-z114"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_001,
        0,
    )?;
    let err = StatementDedupEngine::merge_incremental(
        &sc,
        &with_r,
        &[r_bad_amt],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )
    .expect_err("amount conflict must fail closed");
    assert!(matches!(err, DedupError::Conflict));
    Ok(())
}

#[test]
fn z115_hold_promotion_across_midnight_and_stale_hold_rejection() -> TestResult {
    let sc = scope(1, 3)?;
    let mut counter = 0u64;
    let mut next_id = || {
        counter += 1;
        PaymentId::from_parts(1, 0, counter).into()
    };
    let d1 = BusinessDate::parse("2026-12-21")?;
    let d2 = BusinessDate::parse("2026-12-22")?;

    let hold_r = make_entry(
        "hold-r",
        true,
        Some("r-hold"),
        Status::PendingHold,
        "2026-12-21",
        7_000_000,
        0,
    )?;
    let settled_u = make_entry(
        "settled-u",
        false,
        Some("u-day1"),
        Status::PostedSettled,
        "2026-12-21",
        7_000_000,
        1,
    )?;
    let initial = StatementDedupEngine::merge_incremental(
        &sc,
        &[],
        &[hold_r.clone(), settled_u],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )?
    .rows;
    assert_eq!(initial.len(), 2);
    assert!(!initial[0].needs_posting());
    assert!(initial[1].needs_posting());

    // Next day settled R promotes the hold once without duplicating or dropping U.
    let settled_r = make_entry(
        "final-r",
        false,
        Some("r-hold"),
        Status::PostedSettled,
        "2026-12-22",
        7_000_000,
        0,
    )?;
    let promoted = StatementDedupEngine::merge_incremental(
        &sc,
        &initial,
        &[settled_r],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )?;
    assert_eq!(promoted.rows.len(), 2);
    assert_eq!(promoted.resolved_ids, vec![initial[0].id.clone()]);
    assert_eq!(promoted.rows[0].entry.booking_date, d2);
    assert_eq!(promoted.rows[0].entry.status, Status::PostedSettled);
    assert!(promoted.rows[0].needs_posting());

    // Replaying the stale day-1 hold without U neither reverts R nor deletes U.
    let mut after_stale = StatementDedupEngine::merge_incremental(
        &sc,
        &promoted.rows,
        &[hold_r],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )?
    .rows;
    assert_eq!(after_stale.len(), 2);
    assert_eq!(after_stale[0].entry.status, Status::PostedSettled);
    assert_eq!(after_stale[0].entry.booking_date, d2);
    assert_eq!(after_stale[1].entry.sbp_trx_id.as_deref(), Some("u-day1"));

    // Closing day 1 does not expire the hold already promoted to day 2.
    StatementDedupEngine::close_day(&sc, d1, &mut after_stale);
    assert!(!after_stale[0].expired);
    assert!(!after_stale[1].expired);
    Ok(())
}
