//! Contract versioning, acyclic approval routing with idempotent SLA escalation,
//! and optional capability guards that preserve historical documents.
use super::{ProblemDetails, Result, conflict, invalid};
use std::collections::{BTreeMap, BTreeSet};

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
    /// Create a validated contract version.
    pub fn new(
        contract_id: impl Into<String>,
        version: u32,
        effective_from_ms: i64,
        required_capability: Option<String>,
        terms_digest: impl Into<String>,
    ) -> Result<Self> {
        let contract_id = contract_id.into();
        let terms_digest = terms_digest.into();
        if contract_id.trim().is_empty() || version == 0 || terms_digest.trim().is_empty() {
            return Err(invalid("contract version fields must be valid"));
        }
        Ok(Self {
            contract_id,
            version,
            effective_from_ms,
            required_capability,
            terms_digest,
        })
    }

    /// Create the next monotonic version superseding `self`.
    pub fn next_version(
        &self,
        effective_from_ms: i64,
        required_capability: Option<String>,
        terms_digest: impl Into<String>,
    ) -> Result<Self> {
        let version = self
            .version
            .checked_add(1)
            .ok_or_else(|| conflict("aifina.enterprise.version_overflow"))?;
        Self::new(
            self.contract_id.clone(),
            version,
            effective_from_ms,
            required_capability,
            terms_digest,
        )
    }
}

/// A single step in an approval routing graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalNode {
    /// Unique node identifier within the graph.
    pub id: String,
    /// Role expected to approve this step.
    pub approver_role: String,
    /// SLA duration in milliseconds (must be strictly positive).
    pub sla_ms: i64,
    /// Downstream node identifiers for branching/parallel routing.
    pub next: Vec<String>,
    /// Optional escalation target role or queue.
    pub escalate_to: Option<String>,
}

/// Directed acyclic approval routing graph with SLA metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalGraph {
    nodes: BTreeMap<String, ApprovalNode>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Visited,
}

impl ApprovalGraph {
    /// Build and validate an acyclic approval graph.
    /// Rejects duplicate IDs, non-positive SLAs, dangling edges, and any cycle.
    pub fn new(nodes: Vec<ApprovalNode>) -> Result<Self> {
        if nodes.is_empty() {
            return Err(invalid("approval graph must not be empty"));
        }
        let mut map = BTreeMap::new();
        for node in nodes {
            if node.id.trim().is_empty() || node.approver_role.trim().is_empty() {
                return Err(invalid("approval node id and role must be non-empty"));
            }
            if node.sla_ms <= 0 {
                return Err(invalid("approval node sla_ms must be positive"));
            }
            if map.insert(node.id.clone(), node).is_some() {
                return Err(invalid("duplicate approval node id"));
            }
        }
        for node in map.values() {
            for target in &node.next {
                if !map.contains_key(target) {
                    return Err(invalid("approval graph edge targets unknown node"));
                }
            }
        }
        let graph = Self { nodes: map };
        graph.validate_acyclic()?;
        Ok(graph)
    }

    /// Look up a node by identifier.
    pub fn node(&self, id: &str) -> Option<&ApprovalNode> {
        self.nodes.get(id)
    }

    /// Reject any directed cycle using 3-color depth-first search.
    pub fn validate_acyclic(&self) -> Result<()> {
        let mut state: BTreeMap<&str, VisitState> = BTreeMap::new();
        for id in self.nodes.keys() {
            if !state.contains_key(id.as_str()) {
                self.dfs(id.as_str(), &mut state)?;
            }
        }
        Ok(())
    }

    fn dfs<'a>(
        &'a self,
        current: &'a str,
        state: &mut BTreeMap<&'a str, VisitState>,
    ) -> Result<()> {
        state.insert(current, VisitState::Visiting);
        if let Some(node) = self.nodes.get(current) {
            for next in &node.next {
                match state.get(next.as_str()).copied() {
                    Some(VisitState::Visiting) => {
                        return Err(ProblemDetails::from_code(
                            "aifina.enterprise.approval_cycle",
                            "Approval routing graph contains a cycle",
                        )
                        .with_status(422));
                    }
                    Some(VisitState::Visited) => {}
                    None => self.dfs(next.as_str(), state)?,
                }
            }
        }
        state.insert(current, VisitState::Visited);
        Ok(())
    }
}

/// Lifecycle state of a single approval step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    /// Waiting for approval or SLA expiration.
    Pending,
    /// Approved and closed.
    Completed,
    /// Escalated after SLA expiration.
    Escalated,
}

/// Result of attempting a completion or SLA timer transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// Step transitioned to completed.
    Completed,
    /// Step transitioned to escalated.
    Escalated,
    /// No state transition occurred.
    NoOp,
}

/// Recorded SLA escalation event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscalationEvent {
    /// Contract identifier.
    pub contract_id: String,
    /// Contract version number.
    pub version: u32,
    /// Node identifier that exceeded its SLA.
    pub node_id: String,
    /// Target role or queue receiving the escalation.
    pub target: String,
    /// Timestamp when the escalation fired (Unix epoch ms).
    pub fired_at_ms: i64,
}

/// Stateful approval runner enforcing at-most-one escalation per node
/// under concurrent completion and repeated SLA timer firings.
#[derive(Debug, Clone)]
pub struct ApprovalInstance {
    contract: ContractVersion,
    graph: ApprovalGraph,
    started_at_ms: i64,
    step_states: BTreeMap<String, StepState>,
    escalations: Vec<EscalationEvent>,
}

impl ApprovalInstance {
    /// Start a new approval workflow instance for a contract version.
    pub fn new(contract: ContractVersion, graph: ApprovalGraph, started_at_ms: i64) -> Self {
        let step_states = graph
            .nodes
            .keys()
            .map(|id| (id.clone(), StepState::Pending))
            .collect();
        Self {
            contract,
            graph,
            started_at_ms,
            step_states,
            escalations: Vec::new(),
        }
    }

    /// Complete a pending approval step. Repeated completions are idempotent no-ops.
    pub fn complete_step(&mut self, node_id: &str) -> Result<TransitionOutcome> {
        let state = self
            .step_states
            .get_mut(node_id)
            .ok_or_else(|| invalid("unknown approval node"))?;
        match *state {
            StepState::Pending => {
                *state = StepState::Completed;
                Ok(TransitionOutcome::Completed)
            }
            StepState::Completed | StepState::Escalated => Ok(TransitionOutcome::NoOp),
        }
    }

    /// Fire the SLA timer for a node at `now_ms`.
    /// Produces strictly one escalation if the node is still pending and past its SLA deadline.
    pub fn fire_sla_timer(&mut self, node_id: &str, now_ms: i64) -> Result<TransitionOutcome> {
        let node = self
            .graph
            .node(node_id)
            .ok_or_else(|| invalid("unknown approval node"))?;
        let deadline = self.started_at_ms.saturating_add(node.sla_ms);
        if now_ms < deadline {
            return Ok(TransitionOutcome::NoOp);
        }
        let state = self
            .step_states
            .get_mut(node_id)
            .ok_or_else(|| invalid("unknown approval node"))?;
        match *state {
            StepState::Pending => {
                *state = StepState::Escalated;
                let target = node
                    .escalate_to
                    .clone()
                    .unwrap_or_else(|| node.approver_role.clone());
                self.escalations.push(EscalationEvent {
                    contract_id: self.contract.contract_id.clone(),
                    version: self.contract.version,
                    node_id: node_id.to_owned(),
                    target,
                    fired_at_ms: now_ms,
                });
                Ok(TransitionOutcome::Escalated)
            }
            StepState::Completed | StepState::Escalated => Ok(TransitionOutcome::NoOp),
        }
    }

    /// Current state of a step.
    pub fn step_state(&self, node_id: &str) -> Option<StepState> {
        self.step_states.get(node_id).copied()
    }

    /// Recorded escalations (at most one per node).
    pub fn escalations(&self) -> &[EscalationEvent] {
        &self.escalations
    }
}

/// Guard for optional configuration capabilities.
/// Disabling a capability blocks *new* documents requiring it while preserving
/// read access to existing historical documents.
#[derive(Debug, Clone, Default)]
pub struct OptionalCapabilityGuard {
    enabled: BTreeSet<String>,
}

impl OptionalCapabilityGuard {
    /// Create a guard with the given initially enabled capabilities.
    pub fn new(caps: impl IntoIterator<Item = String>) -> Self {
        Self {
            enabled: caps.into_iter().collect(),
        }
    }

    /// Disable an optional capability.
    pub fn disable(&mut self, cap: &str) {
        self.enabled.remove(cap);
    }

    /// Check whether a capability is currently enabled.
    pub fn is_enabled(&self, cap: &str) -> bool {
        self.enabled.contains(cap)
    }

    /// Guard creation of a new document requiring an optional capability.
    pub fn check_create(&self, required: Option<&str>) -> Result<()> {
        if let Some(cap) = required
            && !self.enabled.contains(cap)
        {
            return Err(conflict("aifina.enterprise.capability_disabled"));
        }
        Ok(())
    }

    /// Reading an existing/historical document is always allowed even if its
    /// optional capability has since been disabled.
    pub fn check_read_historical(&self, _doc: &ContractVersion) -> Result<()> {
        Ok(())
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

        // Repeated timer firings produce strictly one escalation.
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

        // Concurrent completion and repeated timer firings yield <= 1 escalation.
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

        // New document requiring the disabled capability is rejected.
        assert_eq!(
            guard
                .check_create(existing.required_capability.as_deref())
                .unwrap_err()
                .code,
            "aifina.enterprise.capability_disabled"
        );
        // Existing historical document remains readable.
        guard.check_read_historical(&existing).unwrap();
    }
}
