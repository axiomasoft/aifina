//! Bitemporal visibility, error precedence, signed delta, and safe-harbor tests for amendments.

use aifina_core::{
    BusinessDate, CurrencyCode, MAX_SAFE_MONEY_MINOR, Money, OrgId, TaxId,
    domain::temporal::{TemporalSlice, ValidInterval},
    money::MoneyError,
};

use super::{
    AmendmentError, AmendmentProposalEngine, Coverage, FilingSnapshot, FilingState, Reassessment,
    RevokedPackImpactScanner, SafeHarborInterlock,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct VersionedRevision {
    reassessment: Reassessment,
    superseded_at_ms: Option<i64>,
}

fn ccy(code: &str) -> Result<CurrencyCode, MoneyError> {
    CurrencyCode::parse(code)
}

fn date(y: i16, m: i8, d: i8) -> Result<BusinessDate, MoneyError> {
    BusinessDate::new(y, m, d)
}

fn snap(
    ccy: CurrencyCode,
    minor: i64,
    valid_on: BusinessDate,
    rec: i64,
) -> Result<FilingSnapshot, MoneyError> {
    Ok(FilingSnapshot {
        org_id: OrgId::from_parts(1, 0, 10),
        snapshot_id: TaxId::from_parts(1, 0, 20),
        valid_on,
        recorded_at_ms: rec,
        pack_sha256: [0x11; 32],
        rule_snapshot_hash: [0x22; 32],
        liability: Money::new(minor, ccy)?,
    })
}

fn reassess(
    base: &FilingSnapshot,
    validity: ValidInterval,
    recorded_at_ms: i64,
    pack_sha256: [u8; 32],
    rule_snapshot_hash: [u8; 32],
    liability: Money,
) -> Reassessment {
    Reassessment {
        snapshot_id: base.snapshot_id.clone(),
        org_id: base.org_id.clone(),
        validity,
        recorded_at_ms,
        pack_sha256,
        rule_snapshot_hash,
        liability,
    }
}

fn select_visible(
    revisions: &[VersionedRevision],
    valid_on: BusinessDate,
    known_at_ms: i64,
) -> Option<&Reassessment> {
    let slice = TemporalSlice {
        valid_on,
        known_at_ms,
    };
    revisions.iter().find_map(|entry| {
        entry
            .reassessment
            .validity
            .visible(
                slice,
                entry.reassessment.recorded_at_ms,
                entry.superseded_at_ms,
            )
            .then_some(&entry.reassessment)
    })
}

#[test]
fn mismatch_precedes_invalid_interval_and_empty_or_reversed_intervals_fail() -> TestResult {
    let xxx = ccy("XXX")?;
    let march = date(2026, 3, 1)?;
    let orig = snap(xxx, 500, march, 100)?;
    let empty = ValidInterval {
        valid_from: march,
        valid_to: Some(march),
    };
    let reversed = ValidInterval {
        valid_from: date(2026, 3, 10)?,
        valid_to: Some(march),
    };
    let m400 = Money::new(400, xxx)?;

    let mut wrong_org = reassess(&orig, empty, 110, [0x33; 32], [0x44; 32], m400);
    wrong_org.org_id = OrgId::from_parts(1, 0, 99);
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &wrong_org, 200),
        Err(AmendmentError::SnapshotMismatch)
    );

    let mut wrong_snap = reassess(&orig, reversed, 110, [0x33; 32], [0x44; 32], m400);
    wrong_snap.snapshot_id = TaxId::from_parts(1, 0, 99);
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::Open, &orig, &wrong_snap, 50),
        Err(AmendmentError::SnapshotMismatch)
    );

    for bad in [empty, reversed] {
        let rev = reassess(&orig, bad, 110, [0x33; 32], [0x44; 32], m400);
        assert_eq!(
            AmendmentProposalEngine::propose(FilingState::Open, &orig, &rev, 50),
            Err(AmendmentError::InvalidInterval)
        );
        assert_eq!(
            AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &rev, 200),
            Err(AmendmentError::InvalidInterval)
        );
    }
    Ok(())
}

#[test]
fn open_invisible_and_suppression_boundaries() -> TestResult {
    let xxx = ccy("XXX")?;
    let (m1, m15, m16) = (date(2026, 3, 1)?, date(2026, 3, 15)?, date(2026, 3, 16)?);
    let orig = snap(xxx, 1_000, m15, 100)?;
    let open_end = ValidInterval {
        valid_from: m1,
        valid_to: None,
    };
    let m900 = Money::new(900, xxx)?;

    let changed = reassess(&orig, open_end, 200, [0x33; 32], [0x44; 32], m900);
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::Open, &orig, &changed, 200)?,
        None
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &changed, 99)?,
        None
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &changed, 199)?,
        None
    );

    let starts_after = reassess(
        &orig,
        ValidInterval {
            valid_from: m16,
            valid_to: None,
        },
        200,
        [0x33; 32],
        [0x44; 32],
        m900,
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &starts_after, 200)?,
        None
    );

    let ends_on = reassess(
        &orig,
        ValidInterval {
            valid_from: m1,
            valid_to: Some(m15),
        },
        200,
        [0x33; 32],
        [0x44; 32],
        m900,
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &ends_on, 200)?,
        None
    );

    let identical = reassess(
        &orig,
        open_end,
        200,
        orig.pack_sha256,
        orig.rule_snapshot_hash,
        orig.liability,
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &identical, 200)?,
        None
    );

    let pack_only = reassess(
        &orig,
        open_end,
        200,
        [0x55; 32],
        orig.rule_snapshot_hash,
        orig.liability,
    );
    let p_pack =
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &pack_only, 200)?
            .ok_or("expected proposal when pack hash changes at zero delta")?;
    assert_eq!(p_pack.liability_delta, Money::zero(xxx));
    assert_eq!(p_pack.proposed_pack_sha256, [0x55; 32]);
    assert_eq!(p_pack.original, orig);

    let rule_only = reassess(
        &orig,
        open_end,
        200,
        orig.pack_sha256,
        [0x66; 32],
        orig.liability,
    );
    let p_rule =
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &rule_only, 200)?
            .ok_or("expected proposal when rule hash changes at zero delta")?;
    assert_eq!(p_rule.liability_delta, Money::zero(xxx));
    assert_eq!(p_rule.proposed_snapshot_hash, [0x66; 32]);
    assert_eq!(p_rule.original, orig);
    Ok(())
}

#[test]
fn signed_unit_deltas_cross_currency_and_overflow_errors() -> TestResult {
    let (xxx, yyy) = (ccy("XXX")?, ccy("YYY")?);
    let march = date(2026, 3, 1)?;
    let orig = snap(xxx, 1_000, march, 10)?;
    let iv = ValidInterval {
        valid_from: march,
        valid_to: Some(date(2026, 4, 1)?),
    };

    for delta in [-1_i64, 1_i64] {
        let rev = reassess(
            &orig,
            iv,
            20,
            orig.pack_sha256,
            orig.rule_snapshot_hash,
            Money::new(orig.liability.minor + delta, xxx)?,
        );
        let prop = AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &rev, 20)?
            .ok_or("expected signed unit-delta proposal")?;
        assert_eq!(prop.liability_delta, Money::new(delta, xxx)?);
        assert_eq!(prop.original, orig);
    }

    let wrong_ccy = reassess(
        &orig,
        iv,
        20,
        [0x33; 32],
        [0x44; 32],
        Money::new(1_000, yyy)?,
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, &wrong_ccy, 20),
        Err(AmendmentError::Amount(MoneyError::CurrencyMismatch {
            left: yyy,
            right: xxx
        }))
    );

    let neg_unit = snap(xxx, -1, march, 10)?;
    let ceiling = reassess(
        &neg_unit,
        iv,
        20,
        [0x33; 32],
        [0x44; 32],
        Money::new(MAX_SAFE_MONEY_MINOR, xxx)?,
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &neg_unit, &ceiling, 20),
        Err(AmendmentError::Amount(MoneyError::AmountOutOfRange(
            MAX_SAFE_MONEY_MINOR + 1
        )))
    );

    let i64_max = reassess(
        &neg_unit,
        iv,
        20,
        [0x33; 32],
        [0x44; 32],
        Money {
            minor: i64::MAX,
            currency: xxx,
        },
    );
    assert_eq!(
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &neg_unit, &i64_max, 20),
        Err(AmendmentError::Amount(MoneyError::Overflow))
    );
    Ok(())
}

#[test]
fn bitemporal_visibility_selects_recorded_and_superseded_boundaries() -> TestResult {
    let xxx = ccy("XXX")?;
    let m10 = date(2026, 3, 10)?;
    let orig = snap(xxx, 2_000, m10, 100)?;
    let iv = ValidInterval {
        valid_from: date(2026, 3, 1)?,
        valid_to: Some(date(2026, 4, 1)?),
    };

    let revisions = [
        VersionedRevision {
            reassessment: reassess(
                &orig,
                iv,
                200,
                [0x31; 32],
                [0x41; 32],
                Money::new(1_700, xxx)?,
            ),
            superseded_at_ms: Some(300),
        },
        VersionedRevision {
            reassessment: reassess(
                &orig,
                iv,
                300,
                [0x32; 32],
                [0x42; 32],
                Money::new(1_500, xxx)?,
            ),
            superseded_at_ms: None,
        },
    ];

    assert!(select_visible(&revisions, m10, 199).is_none());

    let at_rec = select_visible(&revisions, m10, 200).ok_or("v1 visible at recorded")?;
    let p_rec = AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, at_rec, 200)?
        .ok_or("v1 proposal at recorded")?;
    assert_eq!(p_rec.proposed_pack_sha256, [0x31; 32]);
    assert_eq!(p_rec.liability_delta, Money::new(-300, xxx)?);

    let before_sup = select_visible(&revisions, m10, 299).ok_or("v1 visible at superseded-1")?;
    let p_before =
        AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, before_sup, 299)?
            .ok_or("v1 proposal at superseded-1")?;
    assert_eq!(p_before.proposed_pack_sha256, [0x31; 32]);
    assert_eq!(p_before.recorded_at_ms, 299);

    let at_sup = select_visible(&revisions, m10, 300).ok_or("v2 visible at superseded")?;
    let p_sup = AmendmentProposalEngine::propose(FilingState::FiledLocked, &orig, at_sup, 300)?
        .ok_or("v2 proposal at superseded")?;
    assert_eq!(p_sup.proposed_pack_sha256, [0x32; 32]);
    assert_eq!(p_sup.liability_delta, Money::new(-500, xxx)?);
    assert_eq!(p_sup.original, orig);

    let archived = [orig.clone()];
    let affected: Vec<_> =
        RevokedPackImpactScanner::affected(&orig.org_id, &orig.pack_sha256, 300, &archived)
            .collect();
    assert_eq!(affected, [&orig]);
    Ok(())
}

#[test]
fn safe_harbor_interlock_requires_independent_confirmed_coverage() -> TestResult {
    let (xxx, yyy) = (ccy("XXX")?, ccy("YYY")?);
    let cov = |due, confirmed| Coverage { due, confirmed };
    let d100 = Money::new(100, xxx)?;
    let exact = cov(d100, Some(d100));

    assert_eq!(
        SafeHarborInterlock::check(cov(d100, None), exact),
        Err(AmendmentError::UnconfirmedCoverage)
    );
    assert_eq!(
        SafeHarborInterlock::check(cov(d100, Some(Money::new(99, xxx)?)), cov(d100, Some(d100))),
        Err(AmendmentError::UnconfirmedCoverage)
    );
    SafeHarborInterlock::check(cov(Money::zero(xxx), None), cov(d100, Some(d100)))?;
    assert_eq!(
        SafeHarborInterlock::check(
            cov(Money::new(-1, xxx)?, Some(Money::zero(xxx))),
            cov(d100, Some(d100))
        ),
        Err(AmendmentError::UnconfirmedCoverage)
    );
    assert_eq!(
        SafeHarborInterlock::check(
            cov(d100, Some(Money::new(100, yyy)?)),
            cov(d100, Some(d100))
        ),
        Err(AmendmentError::Amount(MoneyError::CurrencyMismatch {
            left: yyy,
            right: xxx
        }))
    );
    assert_eq!(
        SafeHarborInterlock::check(
            cov(d100, Some(d100)),
            cov(Money::new(100, yyy)?, Some(Money::new(100, yyy)?))
        ),
        Err(AmendmentError::UnconfirmedCoverage)
    );
    assert_eq!(
        SafeHarborInterlock::check(
            cov(d100, Some(Money::new(500, xxx)?)),
            cov(d100, Some(Money::new(99, xxx)?))
        ),
        Err(AmendmentError::UnconfirmedCoverage)
    );
    assert_eq!(
        SafeHarborInterlock::check(
            cov(d100, Some(Money::new(99, xxx)?)),
            cov(d100, Some(Money::new(500, xxx)?))
        ),
        Err(AmendmentError::UnconfirmedCoverage)
    );
    Ok(())
}

#[test]
fn revoked_pack_scanner_filters_digest_org_and_inclusive_known_time() -> TestResult {
    let xxx = ccy("XXX")?;
    let march = date(2026, 3, 1)?;
    let (org_a, org_b) = (OrgId::from_parts(1, 0, 10), OrgId::from_parts(1, 0, 11));
    let revoked = [0xAA; 32];

    let before = FilingSnapshot {
        org_id: org_a.clone(),
        snapshot_id: TaxId::from_parts(1, 0, 1),
        valid_on: march,
        recorded_at_ms: 99,
        pack_sha256: revoked,
        rule_snapshot_hash: [0x21; 32],
        liability: Money::new(100, xxx)?,
    };
    let exact = FilingSnapshot {
        snapshot_id: TaxId::from_parts(1, 0, 2),
        recorded_at_ms: 100,
        ..before.clone()
    };
    let future = FilingSnapshot {
        snapshot_id: TaxId::from_parts(1, 0, 3),
        recorded_at_ms: 101,
        ..before.clone()
    };
    let other_org = FilingSnapshot {
        org_id: org_b,
        snapshot_id: TaxId::from_parts(1, 0, 4),
        ..exact.clone()
    };
    let other_pack = FilingSnapshot {
        snapshot_id: TaxId::from_parts(1, 0, 5),
        pack_sha256: [0xBB; 32],
        ..exact.clone()
    };

    let history = [before.clone(), exact.clone(), future, other_org, other_pack];
    let affected: Vec<_> =
        RevokedPackImpactScanner::affected(&org_a, &revoked, 100, &history).collect();
    assert_eq!(affected, [&before, &exact]);
    Ok(())
}
