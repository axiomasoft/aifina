//! Retention math facade over [`erp_sdk_org::pii_vault::retention`].

use crate::pii_vault::records::SubjectRecord;
use crate::pii_vault::ru_profile::Ru152FzProfile;
use crate::pii_vault::types::PiiVaultError;

pub use erp_sdk_org::pii_vault::retention::{
    compute_act_retain_until, compute_candidate_30d_deadline, compute_release_retain_until,
    extend_retention_deadline, parse_iso_date, retention_bucket_for_iso_date,
    utc_date_from_epoch_secs,
};

/// Verifies whether `subject` is eligible for full destruction under `Ru152FzProfile`.
pub fn check_full_shred_eligibility(
    subject: &SubjectRecord,
    open_hold_count: usize,
    today_utc_iso: &str,
) -> Result<(), PiiVaultError> {
    erp_sdk_org::pii_vault::retention::check_full_shred_eligibility::<Ru152FzProfile>(
        subject,
        open_hold_count,
        today_utc_iso,
    )
}

/// Checks SOD-10 separation between litigation-hold release and full shredding.
pub fn check_sod10_litigation_release_vs_shred(
    holds: &[crate::pii_vault::records::RetentionHoldRecord],
    shred_principal_id: &str,
) -> Result<(), PiiVaultError> {
    erp_sdk_org::pii_vault::retention::check_sod10_litigation_release_vs_shred::<Ru152FzProfile>(
        holds,
        shred_principal_id,
    )
}
