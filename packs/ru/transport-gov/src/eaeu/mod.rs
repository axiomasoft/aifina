//! RU EAEU dual-track compliance policy and Outbox submitter.

pub mod submitter;

pub use aifina_pack_ru_connector::eaeu::{
    EaeuClassification, EaeuCompliancePolicy, EaeuCountry, MISSING_TNVED_OR_WEIGHT_CODE,
    missing_tnved_or_weight, statform_xml,
};

pub(crate) fn bad422(e: impl ToString) -> aifina_core::ProblemDetails {
    aifina_config_marketplaces::invalid(e).with_status(422)
}
