//! Declarative `ComplianceWorkflowFSM` executor.

use std::collections::BTreeSet;

use aifina_core::{BusinessDate, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::approval::forbidden;
use crate::calendar::{CalendarDeadlineCalculator, CalendarYear, DeadlineCalculator};
use crate::{conflict, invalid};

/// Single declarative transition rule in a [`WorkflowSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTransition {
    /// Required current state.
    pub from_state: String,
    /// Triggering event name.
    pub event: String,
    /// Destination state.
    pub to_state: String,
    /// Whether this transition requires an active human approval.
    pub requires_approval: bool,
    /// Optional business-day deadline offset applied upon entering `to_state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_offset_days: Option<u32>,
}

/// Declarative compliance workflow definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowSpec {
    /// Initial state for newly created instances.
    pub initial_state: String,
    /// Terminal states from which no further transitions are allowed.
    pub terminal_states: BTreeSet<String>,
    /// Allowed state transitions.
    pub transitions: Vec<WorkflowTransition>,
}

/// Audit record of one executed transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepRecord {
    /// Previous state.
    pub from_state: String,
    /// Event applied.
    pub event: String,
    /// Resulting state.
    pub to_state: String,
    /// Business date of the transition.
    pub on_date: BusinessDate,
}

/// Mutable state of a single compliance workflow instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowInstance {
    /// Current state name.
    pub current_state: String,
    /// Optional active business-day deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<BusinessDate>,
    /// Chronological transition history.
    pub history: Vec<WorkflowStepRecord>,
}

/// Outcome returned by [`ComplianceWorkflowFSM::apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowTransitionOutcome {
    /// Resulting state name.
    pub new_state: String,
    /// Computed or retained deadline, if any.
    pub deadline: Option<BusinessDate>,
}

/// Declarative workflow executor over a [`WorkflowSpec`].
#[derive(Debug, Clone)]
pub struct ComplianceWorkflowFSM {
    spec: WorkflowSpec,
}

impl ComplianceWorkflowFSM {
    /// Validates and constructs a [`ComplianceWorkflowFSM`].
    pub fn new(spec: WorkflowSpec) -> Result<Self, ProblemDetails> {
        if spec.initial_state.trim().is_empty() || spec.transitions.is_empty() {
            return Err(invalid(
                "workflow spec requires initialState and transitions",
            ));
        }
        Ok(Self { spec })
    }

    /// Creates a new [`WorkflowInstance`] in `initial_state`.
    #[must_use]
    pub fn start(&self) -> WorkflowInstance {
        WorkflowInstance {
            current_state: self.spec.initial_state.clone(),
            deadline: None,
            history: Vec::new(),
        }
    }

    /// Applies `event` to `instance`, enforcing terminal-state, approval, and
    /// optional business-day deadline rules.
    pub fn apply(
        &self,
        instance: &mut WorkflowInstance,
        event: &str,
        approved: bool,
        event_date: BusinessDate,
        calendar: Option<&CalendarYear>,
    ) -> Result<WorkflowTransitionOutcome, ProblemDetails> {
        if self.spec.terminal_states.contains(&instance.current_state) {
            return Err(conflict(format!(
                "workflow is already in terminal state `{}`",
                instance.current_state
            )));
        }
        let rule = self
            .spec
            .transitions
            .iter()
            .find(|t| t.from_state == instance.current_state && t.event == event)
            .ok_or_else(|| {
                conflict(format!(
                    "no transition from `{}` on event `{event}`",
                    instance.current_state
                ))
            })?;
        if rule.requires_approval && !approved {
            return Err(forbidden());
        }
        if let Some(offset) = rule.deadline_offset_days {
            let cal = calendar.ok_or_else(|| {
                invalid("calendar_<year>.json is required to compute workflow deadline")
            })?;
            let calc = CalendarDeadlineCalculator::new(cal);
            instance.deadline = Some(calc.add_working_days(event_date, offset)?);
        }
        let from_state = std::mem::replace(&mut instance.current_state, rule.to_state.clone());
        instance.history.push(WorkflowStepRecord {
            from_state,
            event: event.to_owned(),
            to_state: rule.to_state.clone(),
            on_date: event_date,
        });
        Ok(WorkflowTransitionOutcome {
            new_state: instance.current_state.clone(),
            deadline: instance.deadline,
        })
    }
}
