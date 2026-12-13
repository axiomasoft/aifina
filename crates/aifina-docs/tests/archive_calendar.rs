//! Inclusive calendar years, event floors and irreversible ordinary holds.
#![forbid(unsafe_code)]
use aifina_core::BusinessDate;
use aifina_docs::archive::{
    retention_policy::{RetentionRule::*, extend_hold},
    worm_custody_service::{CustodyMutation::*, guard_mutation},
};

#[test]
fn closing_events_and_contested_horizons() -> Result<(), Box<dyn std::error::Error>> {
    let date = BusinessDate::parse;
    for (rule, period, event, expected) in [
        (
            FiveYears,
            "2026-12-31",
            Some("2028-02-29"),
            Some("2033-12-31"),
        ),
        (
            FiveYears,
            "2026-01-01",
            Some("2025-12-31"),
            Some("2031-12-31"),
        ),
        (
            SixYears,
            "2026-12-31",
            Some("2028-02-29"),
            Some("2032-12-31"),
        ),
        (Fa5yPostExit, "2024-02-29", None, None),
        (
            Fa5yPostExit,
            "2024-02-29",
            Some("2029-01-01"),
            Some("2034-12-31"),
        ),
        (LossCarry15y, "2026-12-31", None, None),
        (
            LossCarry15y,
            "2026-12-31",
            Some("2032-02-29"),
            Some("2047-12-31"),
        ),
        (SeventyFiveYears, "2002-12-31", None, Some("2077-12-31")),
        (FiftyYears, "2003-01-01", None, Some("2053-12-31")),
        (
            FiftyYears,
            "2003-01-01",
            Some("2024-02-29"),
            Some("2074-12-31"),
        ),
        (OpenHold, "2026-01-01", Some("2029-12-31"), None),
    ] {
        let end = rule.horizon(date(period)?, event.map(date).transpose()?)?;
        assert_eq!(end, expected.map(date).transpose()?, "{rule:?}");
        for op in [DeleteBlob, CommitNewVersion, RestoreRevision] {
            let last = end.unwrap_or(date("9999-12-31")?);
            for today in [last.checked_add_days(-1)?, last] {
                let e = guard_mutation(op, end, today).err().ok_or("held")?;
                assert_eq!(
                    (e.status, e.code.as_str()),
                    (423, "aifina.archive.legal_hold_locked")
                );
            }
            if let Some(day) = end {
                guard_mutation(op, end, day.checked_add_days(1)?)?;
            }
        }
    }
    let end = Some(date("2033-12-31")?);
    let earlier = Some(date("2032-12-31")?);
    let overflow = SeventyFiveYears
        .horizon(date("9925-12-31")?, None)
        .err()
        .ok_or("year 10000")?;
    assert_eq!(
        (overflow.status, overflow.code.as_str()),
        (400, "aifina.validation.invalid_payload")
    );
    assert_eq!(extend_hold(None, None)?, None);
    assert_eq!(extend_hold(earlier, end)?, end);
    assert_eq!(extend_hold(end, end)?, end);
    assert_eq!(extend_hold(end, None)?, None);
    for (old, new) in [(None, end), (end, earlier)] {
        let e = extend_hold(old, new).err().ok_or("shortening")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (423, "aifina.archive.legal_hold_locked")
        );
    }
    Ok(())
}
