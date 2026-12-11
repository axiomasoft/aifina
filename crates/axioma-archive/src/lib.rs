//! Universal WORM archive sealing, retention horizon calculation, and detached
//! signature restamp outbox draining over [`aifina_ports::DualDbSqlTx`],
//! [`aifina_ports::FileCustodyPort`], and [`aifina_ports::SignatureRestampPort`].
#![forbid(unsafe_code)]

pub mod restamp;
pub mod retention;
pub mod sealing;

pub use restamp::{
    RESTAMP_OUTBOX_TOPIC, RESTAMP_WINDOW_MS, RestampDrainOutcome, RestampJobPayload,
    drain_restamp_outbox, schedule_restamp_job,
};
pub use retention::{
    CustodyMutation, RetentionHorizonCalculator, RetentionRule, extend_hold, guard_mutation,
    manifest_blake3,
};
pub use sealing::{
    SealArtifactInput, SealedArtifactRecord, WormSealRequest, WormSealResult, seal_worm_document,
};

use aifina_core::ProblemDetails;

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

#[cfg(test)]
mod tests;
