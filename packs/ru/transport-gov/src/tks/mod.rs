//! Pure TKS document preparation and operator gateway.

pub mod operator;

pub use aifina_pack_ru_connector::tks::{
    approval, delivery, demand_504_builder, mchd_envelope, submission_orchestrator,
};
pub use operator::TksOperator;
