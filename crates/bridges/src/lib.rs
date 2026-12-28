//! Offline validation of ecosystem contracts and thin Layer-1 adapters over `axioma-integrations`.
#![forbid(unsafe_code)]

pub mod airesto;
pub mod construction;
pub mod fact_adapters;
pub mod finbridge;

mod agelto;
pub mod flexcrm;
pub mod procurement;
pub mod sdk_adapters;
pub mod shift_close;
pub mod sibling;

pub use erp_sdk_integrations::facts::{
    CanonicalFactEnvelope, CanonicalFactPayload, ExternalIdentityRef, FactTopic,
};
