//! Universal submission approval guard, crash-safe `deliver()` FSM,
//! declarative `ComplianceWorkflowFSM`, and pluggable business-day deadline
//! calculator over `calendar_<year>.json`.
#![forbid(unsafe_code)]

pub mod approval;
pub mod calendar;
pub mod delivery;
pub mod registry;
pub mod workflow;

pub use approval::SubmissionApprovalGuard;
pub use calendar::{
    CalendarDay, CalendarDeadlineCalculator, CalendarYear, DayKind, DeadlineCalculator,
};
pub use delivery::{DeliveryClaim, DeliveryEndpoint, DeliveryStore, deliver};
pub use registry::{
    SubmissionGatewayPlugin, SubmissionGatewayReceipt, SubmissionGatewayRegistry,
    SubmissionGatewayRequest,
};
pub use workflow::{
    ComplianceWorkflowFSM, WorkflowInstance, WorkflowSpec, WorkflowStepRecord, WorkflowTransition,
    WorkflowTransitionOutcome,
};

use aifina_core::ProblemDetails;

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

pub(crate) fn conflict(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.submission.conflict", detail.to_string()).with_status(409)
}

#[cfg(test)]
mod tests;
