//! Complete ordered bank statement parity checks against `axioma_banking::dedup`.
#![forbid(unsafe_code)]

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, OrgId, PaymentId, PrefixedUlid,
};
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry, bank::SettledRail};
use aifina_treasury::dedup::{
    DedupError, IncrementalPositionMode, StatementDedupEngine, StatementScope, econ_fp_sha256,
};
use axioma_banking::{
    dedup::{StatementDedup as SdkDedup, econ_fp_sha256 as sdk_econ_fp},
    domain::NormalizedStatementEntry,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_entry(
    ext: &str,
    mutable: bool,
    sbp: Option<&str>,
    minor: i64,
    purpose: &str,
) -> Result<RawBankStatementEntry, Box<dyn std::error::Error>> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: mutable,
        rrn: None,
        sbp_trx_id: sbp.map(str::to_owned),
        settled_rail: sbp.map(|_| SettledRail::Sbp),
        status: Status::PostedSettled,
        booking_date: BusinessDate::parse("2026-12-21")?,
        amount: Money::new(minor, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Counterparty".into(),
        counterparty_inn: "7707083893".into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    })
}

fn sdk_norm(e: &RawBankStatementEntry) -> NormalizedStatementEntry {
    NormalizedStatementEntry {
        external_entry_id: e.external_entry_id.clone(),
        provider_tx_id_mutable: e.provider_tx_id_mutable,
        rail_code: e.settled_rail.map(|_| "sbp".into()),
        rail_reference: e.sbp_trx_id.clone(),
        rrn: e.rrn.clone(),
        status: e.status,
        booking_date: e.booking_date,
        amount: e.amount,
        is_credit: e.is_credit,
        counterparty_name: e.counterparty_name.clone(),
        counterparty_tax_id: Some(e.counterparty_inn.clone()),
        counterparty_account: None,
        purpose: e.purpose.clone(),
        occurrence_seq: e.occurrence_seq,
        country_ext_jcs: None,
    }
}

#[test]
fn z110_two_sections_merged_before_multiplicity_preserve_slots_ids_and_journal_link() -> TestResult
{
    let scope = StatementScope {
        org: OrgId::from_parts(1, 0, 1),
        account: PrefixedUlid::from_parts("acc", 1, 0, 1)?,
    };
    let mut seq = 0u64;
    let mut next_id = || {
        seq += 1;
        PaymentId::from_parts(1, 0, seq).into()
    };
    let r = make_entry("sec1-r", false, Some("r"), 7_000_000, "Rent")?;
    let u = make_entry("sec2-u", false, Some("u"), 7_000_000, "Service")?;
    let combined = vec![r.clone(), u.clone()];

    // Fingerprint parity with SDK.
    assert_eq!(
        econ_fp_sha256(&scope, &r)?,
        sdk_econ_fp(&scope, &sdk_norm(&r))?
    );

    let first =
        StatementDedupEngine::merge_complete_with_ids(&scope, &[], &combined, &mut next_id)?;
    assert_eq!(first.rows.len(), 2);
    assert_eq!(first.resolved_ids.len(), 2);
    assert_ne!(first.rows[0].id, first.rows[1].id);
    assert_ne!(first.rows[0].dedup_slot_key, first.rows[1].dedup_slot_key);
    assert_eq!(first.rows[0].entry.occurrence_seq, 0);
    assert_eq!(first.rows[1].entry.occurrence_seq, 1);

    // Direct SDK call produces matching slots and multiplicity.
    let mut sdk_seq = 0u64;
    let sdk_rows = SdkDedup::merge(&scope, &[], &[sdk_norm(&r), sdk_norm(&u)], || {
        sdk_seq += 1;
        PaymentId::from_parts(1, 0, sdk_seq).into()
    })?;
    assert_eq!(
        first
            .rows
            .iter()
            .map(|row| row.dedup_slot_key.as_str())
            .collect::<Vec<_>>(),
        sdk_rows
            .iter()
            .map(|row| row.dedup_slot_key.as_str())
            .collect::<Vec<_>>()
    );

    // Attach journal link to R and replay exact same complete set.
    let mut with_journal = first.rows.clone();
    let j_id = JournalEntryId::from_parts(2, 0, 1);
    with_journal[0].journal_entry_id = Some(j_id.clone());

    let replay = StatementDedupEngine::merge_complete_with_ids(
        &scope,
        &with_journal,
        &combined,
        &mut next_id,
    )?;
    assert_eq!(replay.rows.len(), 2);
    assert_eq!(replay.resolved_ids, first.resolved_ids);
    assert_eq!(replay.rows[0].journal_entry_id.as_ref(), Some(&j_id));
    assert_eq!(replay.rows[1].journal_entry_id, None);
    assert_eq!(replay.rows, with_journal);
    Ok(())
}

#[test]
fn z113_missing_stable_refs_hold_partial_ambiguous_delta_without_third_effect() -> TestResult {
    let scope = StatementScope {
        org: OrgId::from_parts(1, 0, 1),
        account: PrefixedUlid::from_parts("acc", 1, 0, 2)?,
    };
    let mut seq = 0u64;
    let mut next_id = || {
        seq += 1;
        PaymentId::from_parts(1, 0, seq).into()
    };
    let t1 = make_entry("tmp-1", true, None, 7_000_000, "Identical A")?;
    let t2 = make_entry("tmp-2", true, None, 7_000_000, "Identical B")?;
    let mut prior = StatementDedupEngine::merge_complete_with_ids(
        &scope,
        &[],
        &[t1.clone(), t2.clone()],
        &mut next_id,
    )?
    .rows;
    assert_eq!(prior.len(), 2);
    let j_id = JournalEntryId::from_parts(3, 0, 1);
    prior[0].journal_entry_id = Some(j_id.clone());

    // Partial unconfirmed batch with mutable ID and no stable rail ref must conflict.
    let ambiguous = make_entry("tmp-new-99", true, None, 7_000_000, "Ambiguous")?;
    let err = StatementDedupEngine::merge_incremental(
        &scope,
        &prior,
        &[ambiguous],
        IncrementalPositionMode::Unconfirmed,
        &mut next_id,
    )
    .expect_err("partial unreferenced twin must fail closed");
    assert!(matches!(err, DedupError::Conflict));

    // Reordering without stable refs preserves the journal link on slot 0 (no silent move).
    let reordered = StatementDedupEngine::merge_complete_with_ids(
        &scope,
        &prior,
        &[t2.clone(), t1.clone()],
        &mut next_id,
    )?;
    assert_eq!(reordered.rows.len(), 2);
    assert_eq!(reordered.rows[0].journal_entry_id.as_ref(), Some(&j_id));
    assert_eq!(reordered.rows[1].journal_entry_id, None);
    assert_eq!(reordered.rows[0].id, prior[0].id);
    assert_eq!(reordered.rows[1].id, prior[1].id);
    Ok(())
}

#[test]
fn z114_amount_conflict_leaves_prior_unchanged_and_scopes_isolate_accounts_and_orgs() -> TestResult
{
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let scope_a1 = StatementScope {
        org: org_a.clone(),
        account: PrefixedUlid::from_parts("acc", 1, 0, 1)?,
    };
    let scope_a2 = StatementScope {
        org: org_a,
        account: PrefixedUlid::from_parts("acc", 1, 0, 2)?,
    };
    let scope_b1 = StatementScope {
        org: org_b,
        account: PrefixedUlid::from_parts("acc", 1, 0, 1)?,
    };
    let mut seq = 0u64;
    let mut next_id = || {
        seq += 1;
        PaymentId::from_parts(1, 0, seq).into()
    };
    let r = make_entry("bank-r", false, Some("r"), 7_000_000, "Rent")?;
    let seeded = StatementDedupEngine::merge_complete_with_ids(
        &scope_a1,
        &[],
        std::slice::from_ref(&r),
        &mut next_id,
    )?
    .rows;

    // Amount mismatch on the same stable rail reference must fail closed.
    let tampered = make_entry("bank-r", false, Some("r"), 7_000_001, "Rent")?;
    let err = StatementDedupEngine::merge_complete_with_ids(
        &scope_a1,
        &seeded,
        &[tampered],
        &mut next_id,
    )
    .expect_err("amount conflict must be rejected");
    assert!(matches!(err, DedupError::Conflict));
    assert_eq!(seeded[0].entry.amount.minor, 7_000_000);

    // Original row replays cleanly with same ID.
    let replay = StatementDedupEngine::merge_complete_with_ids(
        &scope_a1,
        &seeded,
        std::slice::from_ref(&r),
        &mut next_id,
    )?;
    assert_eq!(replay.rows, seeded);

    // Identical economic features + rail ref on another account and another org get independent IDs.
    let with_a2 = StatementDedupEngine::merge_complete_with_ids(
        &scope_a2,
        &replay.rows,
        std::slice::from_ref(&r),
        &mut next_id,
    )?;
    let with_b1 = StatementDedupEngine::merge_complete_with_ids(
        &scope_b1,
        &with_a2.rows,
        std::slice::from_ref(&r),
        &mut next_id,
    )?;
    assert_eq!(with_b1.rows.len(), 3);
    assert_ne!(with_b1.rows[0].id, with_b1.rows[1].id);
    assert_ne!(with_b1.rows[1].id, with_b1.rows[2].id);
    assert_ne!(
        with_b1.rows[0].econ_fp_sha256,
        with_b1.rows[1].econ_fp_sha256
    );
    assert_ne!(
        with_b1.rows[0].econ_fp_sha256,
        with_b1.rows[2].econ_fp_sha256
    );
    Ok(())
}
