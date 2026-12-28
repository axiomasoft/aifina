//! AiFina 2.0 Platform Module — B2B2C Partner Outsourcer Conveyor facade over [`erp_sdk_partners`].
#![forbid(unsafe_code)]

pub use erp_sdk_partners::{
    PartnerError, assertion, client_handover, conveyor, epoch_cache, radar_projector,
    staff_epoch_revoker,
};
pub mod oklch_brand_compiler;
