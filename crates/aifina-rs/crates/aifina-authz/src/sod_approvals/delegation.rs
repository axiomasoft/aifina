use super::*;

/// One-hop delegation record (`max_delegation_depth = 1`, `re_delegable = false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationRecord {
    /// Delegation ID (`del_...`).
    pub id: String,
    /// Organization ID.
    pub org_id: OrgId,
    /// Original delegating principal (`from_user_id`).
    pub from_user_id: String,
    /// Delegatee user (`to_user_id`).
    pub to_user_id: String,
    /// Delegated ability key.
    pub ability_key: String,
    /// Expiration timestamp.
    pub expires_at_secs: i64,
    /// Always `false` (`max_delegation_depth = 1`).
    pub re_delegable: bool,
    /// Delegator's `pool_epoch` at delegation issuance.
    pub delegator_pool_epoch: u64,
    /// Whether revoked (`Some(ts)`).
    pub revoked_at_secs: Option<i64>,
}

impl DelegationRecord {
    /// Validates creating a new 1-hop delegation (rejecting re-delegation of delegated rights).
    #[allow(clippy::too_many_arguments)]
    pub fn create_one_hop(
        org_id: OrgId,
        from_user_id: impl Into<String>,
        to_user_id: impl Into<String>,
        ability_key: impl Into<String>,
        expires_at_secs: i64,
        delegator_pool_epoch: u64,
        from_is_already_delegated: bool,
        delegator_currently_holds_ability: bool,
    ) -> Result<Self, ProblemDetails> {
        if from_is_already_delegated {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "max_delegation_depth = 1: delegated rights cannot be re-delegated (re_delegable = false)",
            ));
        }
        let ability_key = ability_key.into();
        if lookup_ability(&ability_key).is_none_or(|s| s.ai_forbidden) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!("ability `{ability_key}` cannot be delegated"),
            ));
        }
        if !delegator_currently_holds_ability {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "delegator does not currently hold the delegated ability",
            ));
        }
        let id = PrefixedUlid::generate("del")
            .map_err(|e| {
                ProblemDetails::from_code("aifina.infra.id_generation_failed", e.to_string())
            })?
            .to_string();
        Ok(Self {
            id,
            org_id,
            from_user_id: from_user_id.into(),
            to_user_id: to_user_id.into(),
            ability_key,
            expires_at_secs,
            re_delegable: false,
            delegator_pool_epoch,
            revoked_at_secs: None,
        })
    }

    /// Validates whether this delegation is active at `now_secs` with current delegator rights &
    /// matching `pool_epoch`, returning the pair of principals `(to_user_id, from_user_id)` for SoD.
    pub fn verify_active(
        &self,
        now_secs: i64,
        live_delegator_pool_epoch: u64,
        delegator_currently_holds_ability: bool,
    ) -> Result<BTreeSet<String>, ProblemDetails> {
        if self.revoked_at_secs.is_some() || self.expires_at_secs <= now_secs {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "delegation expired or revoked",
            ));
        }
        if self.delegator_pool_epoch != live_delegator_pool_epoch {
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                format!(
                    "delegator pool_epoch changed {} -> {}",
                    self.delegator_pool_epoch, live_delegator_pool_epoch
                ),
            ));
        }
        if !delegator_currently_holds_ability {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "delegator no longer holds delegated ability",
            ));
        }
        let mut principals = BTreeSet::new();
        principals.insert(self.to_user_id.clone());
        principals.insert(self.from_user_id.clone());
        Ok(principals)
    }
}

/// Execution status of a background `DurableJobStorage` `run_as` task (`Access 02 §1.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BackgroundJobStatus {
    /// Step allowed and executed.
    Completed,
    /// Suspended because initiator rights, `staff_epoch`, or `placement_epoch` were revoked.
    SuspendedAuthz,
}

/// Background job step revalidated live before each step execution (`Access 02 §1.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundRunAsStep {
    /// Job ID.
    pub job_id: String,
    /// Step ability key.
    pub ability_key: String,
    /// ABAC attributes for the step.
    pub abac: AbacContext,
    /// Initiator `staff_epoch` captured when queued.
    pub queued_staff_epoch: u64,
    /// Organization `placement_epoch` captured when queued.
    pub queued_placement_epoch: i64,
}

/// Re-validates a background `run_as` step against current `SubjectSnapshot`, `rules_version`,
/// `staff_epoch`, and `placement_epoch`. Revoked work returns `BackgroundJobStatus::SuspendedAuthz`.
#[must_use]
pub fn revalidate_background_step(
    pdp: &Pdp,
    step: &BackgroundRunAsStep,
    live_snapshot: &SubjectSnapshot,
    live_rules_version: u64,
    live_staff_epoch: u64,
    live_placement_epoch: i64,
) -> BackgroundJobStatus {
    if step.queued_staff_epoch != live_staff_epoch
        || step.queued_placement_epoch != live_placement_epoch
    {
        return BackgroundJobStatus::SuspendedAuthz;
    }
    let decision = pdp.evaluate(
        live_snapshot,
        live_rules_version,
        &step.ability_key,
        &step.abac,
    );
    if decision.effect == crate::pdp::DecisionEffect::Allow {
        BackgroundJobStatus::Completed
    } else {
        BackgroundJobStatus::SuspendedAuthz
    }
}
