//! Frozen Sibling closing requests and their cross-runtime receipt keys.
use super::{VerifiedLaunch, deal::invalid, denied, uuid_v7};
use aifina_core::{
    ActorId, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, TenantId, jcs_sha256_hex,
};
use aifina_ports::scenario::Direction;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

/// Stable subject and the signed CRM observation from this launch.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Subject {
    /// Identity namespace of the admitted placement.
    #[serde(default = "super::default_external_system")]
    pub external_system: String,
    /// Original signed identity, before local alias resolution.
    pub subject_id: String,
    /// External policy generation for audit.
    #[serde(alias = "crm_policy_epoch")]
    pub sibling_policy_epoch: u64,
}
impl Subject {
    /// Bind the signed subject to its admitted placement.
    pub fn admitted(v: &VerifiedLaunch, placement: &super::Placement) -> Self {
        Self {
            external_system: placement.external_system.clone(),
            subject_id: v.claims().subject_id.clone(),
            sibling_policy_epoch: v.claims().sibling_policy_epoch,
        }
    }

    /// Converts this bridge subject into the product-agnostic `axioma_integrations` subject.
    #[must_use]
    pub fn to_admitted_subject(&self) -> axioma_integrations::sibling::AdmittedSubject {
        axioma_integrations::sibling::AdmittedSubject {
            external_system: self.external_system.clone(),
            subject_id: self.subject_id.clone(),
            sibling_policy_epoch: self.sibling_policy_epoch,
        }
    }
}

impl From<axioma_integrations::sibling::AdmittedSubject> for Subject {
    fn from(s: axioma_integrations::sibling::AdmittedSubject) -> Self {
        Self {
            external_system: s.external_system,
            subject_id: s.subject_id,
            sibling_policy_epoch: s.sibling_policy_epoch,
        }
    }
}

/// The only effect supported by this saga is a chief-accountant closing request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosingRequest {
    /// External deal bound to the local organization.
    #[serde(rename = "dealUuid")]
    pub deal_uuid: String,
}

/// Wire plan and selected step. All steps share the pinned closing request.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Wire identifier used verbatim in the PHP key.
    pub run_id: String,
    /// Stable external scenario name.
    pub scenario_id: String,
    /// Ordered, distinct step identifiers.
    pub steps: Vec<String>,
    /// Step addressed by this invocation.
    pub step_id: String,
    /// Pinned command arguments.
    pub payload: ClosingRequest,
}
impl Step {
    /// Validate the complete plan before acquiring a lease.
    pub fn key(&self, phase: Direction) -> Result<String, ProblemDetails> {
        let identifier =
            |s: &str| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_whitespace);
        if !identifier(&self.scenario_id)
            || !identifier(&self.run_id)
            || !(1..=64).contains(&self.steps.len())
            || !self.steps.contains(&self.step_id)
            || self.steps.iter().any(|id| !identifier(id))
            || self.steps.iter().collect::<BTreeSet<_>>().len() != self.steps.len()
        {
            return Err(invalid("expected a bounded run with 1–64 distinct steps"));
        }
        uuid_v7(&self.payload.deal_uuid).map_err(invalid)?;
        let digest = jcs_sha256_hex(&json!({"phase":phase,"run_id":self.run_id,"scenario_id":self.scenario_id,"spec_rev":"v1","step_id":self.step_id})).map_err(invalid)?;
        Ok(format!("agt_step_{digest}"))
    }

    /// Organization-scoped internal run, independent of the selected step and direction.
    pub fn run(&self, org: &OrgId) -> Result<PrefixedUlid, ProblemDetails> {
        let hash = jcs_sha256_hex(&(org, &self.scenario_id, &self.run_id)).map_err(invalid)?;
        PrefixedUlid::from_parts(
            "run",
            u64::from_str_radix(&hash[..12], 16).map_err(invalid)?,
            u16::from_str_radix(&hash[12..16], 16).map_err(invalid)?,
            u64::from_str_radix(&hash[16..32], 16).map_err(invalid)?,
        )
        .map_err(invalid)
    }
}

/// Durable identity and immutable input recorded on the first arrival in either direction.
#[derive(Serialize, Deserialize)]
pub struct Plan {
    run_id: String,
    scenario_id: String,
    steps: Vec<String>,
    payload: ClosingRequest,
    tenant: TenantId,
    org: OrgId,
    actor: ActorId,
    subject: Subject,
    epoch: u64,
}
impl Plan {
    /// Capture the first admitted session.
    pub fn freeze(step: &Step, ctx: &TenantCtx, subject: Subject) -> Self {
        Self {
            run_id: step.run_id.clone(),
            scenario_id: step.scenario_id.clone(),
            steps: step.steps.clone(),
            payload: step.payload.clone(),
            tenant: ctx.tenant_id.clone(),
            org: ctx.org_id.clone(),
            actor: ctx.actor_id.clone(),
            subject,
            epoch: ctx.policy_epoch,
        }
    }
    /// Reauthorize continuation before disclosing a stored result.
    pub fn check(
        &self,
        step: &Step,
        ctx: &TenantCtx,
        subject: &Subject,
    ) -> Result<(), ProblemDetails> {
        if self.tenant != ctx.tenant_id
            || self.org != ctx.org_id
            || self.actor != ctx.actor_id
            || self.subject.external_system != subject.external_system
            || self.subject.subject_id != subject.subject_id
            || self.epoch > ctx.policy_epoch
        {
            return Err(denied());
        }
        if self.run_id != step.run_id
            || self.scenario_id != step.scenario_id
            || self.steps != step.steps
            || self.payload != step.payload
        {
            return Err(invalid("scenario plan or payload changed").with_status(409));
        }
        Ok(())
    }
}
