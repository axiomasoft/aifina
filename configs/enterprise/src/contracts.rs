//! Contract versioning, acyclic approval routing with idempotent SLA escalation,
//! and optional capability guards delegating directly to `erp-sdk-workflow` (`aifina-sdk`).

use super::{ProblemDetails, Result};
use aifina_sdk::aifina_sdk_workflow::{
    ApprovalGraph as SdkApprovalGraph, ApprovalInstance as SdkApprovalInstance,
    OptionalCapabilityGuard as SdkOptionalCapabilityGuard, VersionedRecord,
};
pub use aifina_sdk::aifina_sdk_workflow::{
    ApprovalNode, EscalationEvent, StepState, TransitionOutcome,
};

fn map_enterprise_error(err: ProblemDetails) -> ProblemDetails {
    match err.code.as_str() {
        "axioma.workflow.approval_cycle" => {
            ProblemDetails::from_code("aifina.enterprise.approval_cycle", err.detail)
                .with_status(err.status)
        }
        "axioma.workflow.capability_disabled" => {
            ProblemDetails::from_code("aifina.enterprise.capability_disabled", err.detail)
                .with_status(err.status)
        }
        "axioma.workflow.version_overflow" => {
            ProblemDetails::from_code("aifina.enterprise.version_overflow", err.detail)
                .with_status(err.status)
        }
        _ => err,
    }
}

/// A versioned contract record with an optional capability tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractVersion {
    /// Contract identifier (`ctr_...`).
    pub contract_id: String,
    /// Monotonic version number (starts at 1).
    pub version: u32,
    /// Effective timestamp in Unix epoch milliseconds.
    pub effective_from_ms: i64,
    /// Optional capability required to create new versions of this contract.
    pub required_capability: Option<String>,
    /// Canonical terms digest or summary string.
    pub terms_digest: String,
}

impl ContractVersion {
    /// Creates a validated contract version.
    pub fn new(
        contract_id: impl Into<String>,
        version: u32,
        effective_from_ms: i64,
        required_capability: Option<String>,
        terms_digest: impl Into<String>,
    ) -> Result<Self> {
        let rec = VersionedRecord::new(
            contract_id,
            version,
            effective_from_ms,
            required_capability,
            terms_digest,
        )
        .map_err(map_enterprise_error)?;
        Ok(Self::from_record(rec))
    }

    fn from_record(rec: VersionedRecord) -> Self {
        Self {
            contract_id: rec.record_id,
            version: rec.version,
            effective_from_ms: rec.effective_from_ms,
            required_capability: rec.required_capability,
            terms_digest: rec.terms_digest,
        }
    }

    fn to_record(&self) -> Result<VersionedRecord> {
        VersionedRecord::new(
            self.contract_id.clone(),
            self.version,
            self.effective_from_ms,
            self.required_capability.clone(),
            self.terms_digest.clone(),
        )
        .map_err(map_enterprise_error)
    }

    /// Creates the next monotonic version superseding `self`.
    pub fn next_version(
        &self,
        effective_from_ms: i64,
        required_capability: Option<String>,
        terms_digest: impl Into<String>,
    ) -> Result<Self> {
        let next = self
            .to_record()?
            .next_version(effective_from_ms, required_capability, terms_digest)
            .map_err(map_enterprise_error)?;
        Ok(Self::from_record(next))
    }
}

/// Directed acyclic approval routing graph delegating cycle detection to [`SdkApprovalGraph`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalGraph(SdkApprovalGraph);

impl ApprovalGraph {
    /// Builds and validates an acyclic approval graph.
    pub fn new(nodes: Vec<ApprovalNode>) -> Result<Self> {
        SdkApprovalGraph::new(nodes)
            .map(Self)
            .map_err(map_enterprise_error)
    }

    /// Looks up a node by identifier.
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&ApprovalNode> {
        self.0.node(id)
    }

    /// Validates acyclicity.
    pub fn validate_acyclic(&self) -> Result<()> {
        self.0.validate_acyclic().map_err(map_enterprise_error)
    }

    /// Exposes the underlying SDK approval graph for registration on `AifinaHost`.
    #[must_use]
    pub fn into_sdk(self) -> SdkApprovalGraph {
        self.0
    }
}

/// Stateful approval runner enforcing at-most-one escalation per node.
#[derive(Debug, Clone)]
pub struct ApprovalInstance(SdkApprovalInstance);

impl ApprovalInstance {
    /// Starts a new approval workflow instance for a contract version.
    #[must_use]
    pub fn new(contract: ContractVersion, graph: ApprovalGraph, started_at_ms: i64) -> Self {
        let rec = VersionedRecord {
            record_id: contract.contract_id,
            version: contract.version,
            effective_from_ms: contract.effective_from_ms,
            required_capability: contract.required_capability,
            terms_digest: contract.terms_digest,
        };
        Self(SdkApprovalInstance::new(rec, graph.0, started_at_ms))
    }

    /// Completes a pending approval step.
    pub fn complete_step(&mut self, node_id: &str) -> Result<TransitionOutcome> {
        self.0.complete_step(node_id).map_err(map_enterprise_error)
    }

    /// Fires the SLA timer for a node at `now_ms`.
    pub fn fire_sla_timer(&mut self, node_id: &str, now_ms: i64) -> Result<TransitionOutcome> {
        self.0
            .fire_sla_timer(node_id, now_ms)
            .map_err(map_enterprise_error)
    }

    /// Current state of a step.
    #[must_use]
    pub fn step_state(&self, node_id: &str) -> Option<StepState> {
        self.0.step_state(node_id)
    }

    /// Recorded escalations (at most one per node).
    #[must_use]
    pub fn escalations(&self) -> &[EscalationEvent] {
        self.0.escalations()
    }
}

/// Guard for optional configuration capabilities delegating to [`SdkOptionalCapabilityGuard`].
#[derive(Debug, Clone, Default)]
pub struct OptionalCapabilityGuard(SdkOptionalCapabilityGuard);

impl OptionalCapabilityGuard {
    /// Creates a guard with the given initially enabled capabilities.
    #[must_use]
    pub fn new(caps: impl IntoIterator<Item = String>) -> Self {
        Self(SdkOptionalCapabilityGuard::new(caps))
    }

    /// Disables an optional capability.
    pub fn disable(&mut self, cap: &str) {
        self.0.disable(cap);
    }

    /// Checks whether a capability is currently enabled.
    #[must_use]
    pub fn is_enabled(&self, cap: &str) -> bool {
        self.0.is_enabled(cap)
    }

    /// Guards creation of a new document requiring an optional capability.
    pub fn check_create(&self, required: Option<&str>) -> Result<()> {
        self.0.check_create(required).map_err(map_enterprise_error)
    }

    /// Reading an existing/historical document is always allowed.
    pub fn check_read_historical(&self, doc: &ContractVersion) -> Result<()> {
        let rec = doc.to_record()?;
        self.0
            .check_read_historical(&rec)
            .map_err(map_enterprise_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn node(id: &str, sla_ms: i64, next: &[&str], escalate_to: Option<&str>) -> ApprovalNode {
        ApprovalNode {
            id: id.to_owned(),
            approver_role: format!("role:{id}"),
            sla_ms,
            next: next.iter().map(|s| (*s).to_owned()).collect(),
            escalate_to: escalate_to.map(str::to_owned),
        }
    }

    #[test]
    fn contract_versions_increment_monotonically() {
        let v1 = ContractVersion::new("ctr_01J0000000000000000000001", 1, 1_000, None, "sha256:a")
            .unwrap();
        let v2 = v1
            .next_version(2_000, Some("cap.approval.sla".to_owned()), "sha256:b")
            .unwrap();
        assert_eq!(v2.version, 2);
        assert_eq!(v2.contract_id, v1.contract_id);
        assert_eq!(v2.required_capability.as_deref(), Some("cap.approval.sla"));
    }

    #[test]
    fn rejects_approval_graph_cycles() {
        let self_loop = ApprovalGraph::new(vec![node("a", 1_000, &["a"], None)]);
        assert_eq!(
            self_loop.unwrap_err().code,
            "aifina.enterprise.approval_cycle"
        );

        let cycle = ApprovalGraph::new(vec![
            node("a", 1_000, &["b"], None),
            node("b", 1_000, &["c"], None),
            node("c", 1_000, &["a"], None),
        ]);
        assert_eq!(cycle.unwrap_err().code, "aifina.enterprise.approval_cycle");
    }

    #[test]
    fn repeated_sla_timer_and_concurrent_completion_produce_at_most_one_escalation() {
        let graph = ApprovalGraph::new(vec![node("legal", 5_000, &[], Some("cfo"))]).unwrap();
        let contract =
            ContractVersion::new("ctr_01J0000000000000000000002", 1, 0, None, "sha256:x").unwrap();

        let mut instance = ApprovalInstance::new(contract.clone(), graph.clone(), 0);
        assert_eq!(
            instance.fire_sla_timer("legal", 4_999).unwrap(),
            TransitionOutcome::NoOp
        );
        assert_eq!(
            instance.fire_sla_timer("legal", 5_000).unwrap(),
            TransitionOutcome::Escalated
        );
        assert_eq!(
            instance.fire_sla_timer("legal", 9_000).unwrap(),
            TransitionOutcome::NoOp
        );
        assert_eq!(instance.escalations().len(), 1);
        assert_eq!(instance.escalations()[0].target, "cfo");

        let shared = Arc::new(Mutex::new(ApprovalInstance::new(contract, graph, 0)));
        let s1 = Arc::clone(&shared);
        let s2 = Arc::clone(&shared);
        let s3 = Arc::clone(&shared);

        let t1 = thread::spawn(move || s1.lock().unwrap().complete_step("legal").unwrap());
        let t2 = thread::spawn(move || s2.lock().unwrap().fire_sla_timer("legal", 6_000).unwrap());
        let t3 = thread::spawn(move || s3.lock().unwrap().fire_sla_timer("legal", 7_000).unwrap());

        let outcomes = [t1.join().unwrap(), t2.join().unwrap(), t3.join().unwrap()];
        let escalation_outcomes = outcomes
            .iter()
            .filter(|o| **o == TransitionOutcome::Escalated)
            .count();
        let final_state = shared.lock().unwrap();
        assert!(escalation_outcomes <= 1);
        assert_eq!(final_state.escalations().len(), escalation_outcomes);
    }

    #[test]
    fn disabling_optional_capability_preserves_historical_documents() {
        let mut guard =
            OptionalCapabilityGuard::new(["cap.approval.sla".to_owned(), "cap.mrp".to_owned()]);
        let existing = ContractVersion::new(
            "ctr_01J0000000000000000000003",
            1,
            1_000,
            Some("cap.approval.sla".to_owned()),
            "sha256:hist",
        )
        .unwrap();

        guard
            .check_create(existing.required_capability.as_deref())
            .unwrap();
        guard.disable("cap.approval.sla");

        assert_eq!(
            guard
                .check_create(existing.required_capability.as_deref())
                .unwrap_err()
                .code,
            "aifina.enterprise.capability_disabled"
        );
        guard.check_read_historical(&existing).unwrap();
    }
}
