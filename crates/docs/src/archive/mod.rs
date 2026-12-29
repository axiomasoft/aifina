//! Archive retention and immutable manifest identity.

pub use aifina_sdk_documents::archive::retention_policy;
pub mod org_archive_v1;
pub mod worm_custody_service;

#[cfg(test)]
mod tests {
    use super::{retention_policy::*, worm_custody_service::*};
    use aifina_core::BusinessDate;

    #[test]
    fn archive_core_smoke_retention_and_worm_guard() -> Result<(), Box<dyn std::error::Error>> {
        let closed = BusinessDate::parse("2024-02-29")?;
        for (rule, end_year) in [
            (RetentionRule::FiveYears, 2029),
            (RetentionRule::SixYears, 2030),
            (RetentionRule::LossCarry15y, 2039),
            (RetentionRule::FiftyYears, 2074),
            (RetentionRule::SeventyFiveYears, 2099),
        ] {
            assert_eq!(
                rule.horizon(closed, Some(closed))?,
                Some(BusinessDate::new(end_year, 12, 31)?)
            );
        }
        let exit = BusinessDate::parse("2027-01-12")?;
        let until = BusinessDate::parse("2032-12-31")?;
        assert_eq!(
            RetentionRule::Fa5yPostExit.horizon(closed, Some(exit))?,
            Some(until)
        );
        for rule in [
            RetentionRule::Fa5yPostExit,
            RetentionRule::LossCarry15y,
            RetentionRule::OpenHold,
        ] {
            assert_eq!(rule.horizon(closed, None)?, None);
        }
        assert_eq!(extend_hold(Some(closed), Some(until))?, Some(until));
        assert!(extend_hold(Some(until), Some(closed)).is_err());
        assert_eq!(extend_hold(Some(until), None)?, None);
        assert!(extend_hold(None, Some(until)).is_err());
        for op in [
            CustodyMutation::DeleteBlob,
            CustodyMutation::CommitNewVersion,
            CustodyMutation::RestoreRevision,
        ] {
            for horizon in [None, Some(until)] {
                let err = guard_mutation(op, horizon, until).expect_err("held on the last day");
                assert_eq!(
                    (err.status, err.code.as_str()),
                    (423, "aifina.archive.legal_hold_locked")
                );
            }
            guard_mutation(op, Some(until), until.checked_add_days(1)?)?;
        }
        let hash = manifest_blake3(br#"{ "b": 2, "a": 1 }"#)?;
        assert_eq!(hash, *blake3::hash(br#"{"a":1,"b":2}"#).as_bytes());
        assert!(manifest_blake3(br#"{"a":1,"a":2}"#).is_err());
        Ok(())
    }
}
