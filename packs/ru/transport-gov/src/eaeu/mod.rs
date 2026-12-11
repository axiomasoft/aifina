//! RU EAEU dual-track compliance policy, StatForm XML generator, and Outbox submitter.

pub mod policy;
pub mod statform_xml;
pub mod submitter;

pub use policy::{
    EaeuClassification, EaeuCompliancePolicy, EaeuCountry, MISSING_TNVED_OR_WEIGHT_CODE,
    classify_line, missing_tnved_or_weight, queue_status_code, validate_tnved_and_weight,
};

pub(crate) fn bad422(e: impl ToString) -> aifina_core::ProblemDetails {
    aifina_config_marketplaces::invalid(e).with_status(422)
}
