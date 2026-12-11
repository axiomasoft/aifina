//! Typed command and query data for saga execution and statement categorization.
use aifina_core::{ActorId, BusinessDate, CommandReceiptId, Money, OrgId, PartyId, PrefixedUlid};
use serde::{Deserialize, Serialize};

/// Recovery contract of an accounting step.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepSemantics {
    /// Undo committed effects if the pivot has not committed.
    Compensable,
    /// Irreversible transition to forward recovery.
    Pivot,
    /// Replay with the original execution key after the pivot.
    Retriable,
}

/// One catalog invocation in a frozen scenario.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioStep {
    /// Stable local identity used across retries.
    pub step_id: String,
    /// Canonical MCP wire name.
    pub tool: String,
    /// Position relative to the irreversible commit.
    pub semantics: StepSemantics,
    /// Inverse operation for a compensable write.
    pub compensate_tool: Option<String>,
}

/// Frozen start command payload. Tenant and actor come from the command context.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioSpec {
    /// Canonical scenario identifier.
    pub scenario_code: String,
    /// Ordered invocations validated together before execution.
    pub steps: Vec<ScenarioStep>,
}

/// Limits signed by a human at grant issuance, enforced on each statement posting.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StandingAuthorization {
    /// Unique revocable grant.
    pub id: PrefixedUlid,
    /// Owning organization.
    pub org_id: OrgId,
    /// Bank account covered by the grant.
    pub account_id: PrefixedUlid,
    /// Human grantor.
    pub grantor_id: ActorId,
    /// Inclusive limit per transaction, in the statement currency.
    pub max_amount: Money,
    /// Minimum confirmed examples of the proposed category.
    pub minimum_confirmations: u32,
    /// Minimum confidence scaled by one billion.
    pub minimum_confidence_nano: i64,
    /// Maximum modified Z-score scaled by one billion.
    pub maximum_z_nano: i64,
    /// Inclusive start in epoch seconds.
    pub starts_at: i64,
    /// Exclusive expiry in epoch seconds.
    pub expires_at: i64,
}

/// Confirmed categorization observed on this tenant's account.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CategorizationMemory {
    /// Tenant owning this evidence.
    pub org_id: OrgId,
    /// Account on which the category was confirmed.
    pub account_id: PrefixedUlid,
    /// Counterparty on the statement.
    pub party_id: PartyId,
    /// Normalized purpose fingerprint.
    pub purpose_key: String,
    /// Previously confirmed category.
    pub category: String,
    /// Number of human confirmations.
    pub confirmed_count: u32,
}

/// Read-side evidence for one posted bank statement line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReviewedPosting {
    /// Tenant owning the receipt.
    pub org_id: OrgId,
    /// Command receipt used to drill into supporting evidence.
    pub receipt_id: CommandReceiptId,
    /// Business date of the automatic posting.
    pub posted_on: BusinessDate,
    /// Exact posted amount.
    pub amount: Money,
    /// Confirmed category used.
    pub category: String,
}

/// Query for the morning review of one accounting day in the current tenant.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ReviewDigestQuery {
    /// Day selected in the tenant's business calendar.
    pub posted_on: BusinessDate,
}

/// Human-readable review data with one entry per committed receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MorningPostHocReviewDigest {
    /// Owning organization.
    pub org_id: OrgId,
    /// Day covered.
    pub posted_on: BusinessDate,
    /// Stable receipt order for canonical serialization.
    pub postings: Vec<ReviewedPosting>,
}

/// Discriminator in the canonical idempotency preimage.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Forward invocation, including all retries.
    Execute,
    /// Reverse invocation, including all retries.
    Compensate,
}

/// Stable key shared by both stores and the validated plan.
pub fn receipt_key(
    org: &OrgId,
    run: &PrefixedUlid,
    step_id: &str,
    direction: Direction,
) -> Result<String, aifina_core::JcsError> {
    #[derive(Serialize)]
    struct Preimage<'a> {
        org_id: &'a OrgId,
        scenario_run_id: &'a PrefixedUlid,
        step_id: &'a str,
        direction: Direction,
    }
    aifina_core::jcs_sha256_hex(&Preimage {
        org_id: org,
        scenario_run_id: run,
        step_id,
        direction,
    })
}
