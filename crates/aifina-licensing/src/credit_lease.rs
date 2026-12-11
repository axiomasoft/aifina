//! Two-phase crash-safe `ControLLM` AI credit quota ledger (`RESERVE -> SETTLE | EXPIRE_RELEASE`)
//! with deterministic `UUIDv5(plan_id, step)` operation keys, opaque `lease_token`,
//! TX1 `cmd_receipt_id` binding, and `reserved + spent <= limit` minor-unit invariants (`ADR-065`).

use aifina_core::{ProblemDetails, ProblemViolation};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

/// Fixed namespace UUID (`6ba7b810-9dad-11d1-80b4-00c04fd430c8`) for `UUIDv5(plan_id, step)`.
const CONTROLLM_UUID_NAMESPACE: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];

/// Computes deterministic RFC 4122 UUIDv5 from `(plan_id, step)` for `ControLLM` idempotent reservation.
#[must_use]
pub fn compute_operation_key_uuidv5(plan_id: &str, step: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(CONTROLLM_UUID_NAMESPACE);
    hasher.update(plan_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(step.as_bytes());
    let digest = hasher.finalize();

    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Set version 5 (0101xxxx) and RFC 4122 variant (10xxxxxx).
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Lifecycle states of a `ControLLM` credit reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CreditLeaseState {
    /// Credits reserved until `lease_expires_at_secs`.
    Reserved,
    /// Settled with `0 <= actual_minor <= reserved_minor` (excess returned).
    Settled,
    /// Expired lease released back to available budget (`EXPIRE_RELEASE`).
    ExpiredReleased,
}

impl CreditLeaseState {
    /// Canonical SQL enum string.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::Reserved => "RESERVED",
            Self::Settled => "SETTLED",
            Self::ExpiredReleased => "EXPIRED_RELEASED",
        }
    }

    /// Parses SQL enum string.
    #[must_use]
    pub fn parse_sql_str(s: &str) -> Option<Self> {
        match s {
            "RESERVED" => Some(Self::Reserved),
            "SETTLED" => Some(Self::Settled),
            "EXPIRED_RELEASED" => Some(Self::ExpiredReleased),
            _ => None,
        }
    }
}

/// Opaque lease token & reservation summary returned from `RESERVE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditLeaseToken {
    /// Reservation row ID.
    pub reservation_id: String,
    /// Account ULID (`ten_...`).
    pub tenant_account_id: String,
    /// Billing month (`YYYY-MM`).
    pub billing_month: String,
    /// Deterministic `UUIDv5(plan_id, step)` operation key.
    pub operation_key: String,
    /// Opaque lease generation token required for `SETTLE` / `EXPIRE_RELEASE`.
    pub lease_token: String,
    /// Reserved minor units.
    pub reserved_minor: i64,
    /// Actual settled minor units (present when `SETTLED`).
    pub actual_minor: Option<i64>,
    /// Current reservation state.
    pub state: CreditLeaseState,
    /// Lease expiration Unix epoch seconds (DB time).
    pub lease_expires_at_secs: i64,
    /// Optional linked HTTP TX1 `cmd_receipt_id`.
    pub cmd_receipt_id: Option<String>,
    /// `true` if returned idempotently for an existing matching `RESERVED` entry.
    pub replayed: bool,
}

/// Active TX1 durable idempotency lease binding (`cmd_receipt`) required for lease-bound `RESERVE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tx1LeaseBinding {
    /// Durable TX1 receipt ID (`cmd_receipt.id`).
    pub cmd_receipt_id: String,
    /// Active TX1 lease token (`cmd_receipt.lease_token`) proving current worker ownership.
    pub lease_token: String,
    /// Optional caller-observed TX1 deadline (Unix epoch seconds); server ALWAYS verifies and
    /// clamps against authoritative DB `lease_until_epoch_secs` and DB `now()`.
    pub deadline_epoch_secs: Option<i64>,
}

/// Input for `RESERVE` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditReserveRequest {
    /// Owning organization ULID (`org_...`).
    pub org_id: String,
    /// Verified account ULID (`ten_...`).
    pub tenant_account_id: String,
    /// Billing month (`YYYY-MM`).
    pub billing_month: String,
    /// Plan identifier for `UUIDv5(plan_id, step)`.
    pub plan_id: String,
    /// Step identifier for `UUIDv5(plan_id, step)`.
    pub step: String,
    /// Canonical request fingerprint (SHA-256 hex).
    pub request_fingerprint: String,
    /// Upper bound estimate to hold (`> 0`).
    pub max_estimated_minor: i64,
    /// Requested TTL seconds (clamped to authoritative TX1 lease deadline).
    pub requested_ttl_secs: i64,
    /// Mandatory durable TX1 receipt lease binding (`cmd_receipt_id`, `lease_token`, optional deadline).
    pub tx1_binding: Option<Tx1LeaseBinding>,
}

/// Input for `SETTLE` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditSettleRequest {
    /// Verified account ULID (`ten_...`).
    pub tenant_account_id: String,
    /// Billing month (`YYYY-MM`).
    pub billing_month: String,
    /// `UUIDv5(plan_id, step)` operation key.
    pub operation_key: String,
    /// Opaque lease generation token returned by `RESERVE`.
    pub lease_token: String,
    /// Actual consumed minor units (`0 <= actual_minor <= reserved_minor`).
    pub actual_minor: i64,
}

/// Minor-unit balance invariant verifier (`reserved + spent <= limit`, all `>= 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditBudgetInvariant {
    /// Monthly credit limit in minor units.
    pub limit_minor: i64,
    /// Currently reserved minor units.
    pub reserved_minor: i64,
    /// Permanently settled minor units.
    pub spent_minor: i64,
}

impl CreditBudgetInvariant {
    /// Verifies `limit >= 0 && reserved >= 0 && spent >= 0 && reserved + spent <= limit`.
    pub fn verify(self) -> Result<(), ProblemDetails> {
        if self.limit_minor < 0
            || self.reserved_minor < 0
            || self.spent_minor < 0
            || self
                .reserved_minor
                .checked_add(self.spent_minor)
                .is_none_or(|sum| sum > self.limit_minor)
        {
            return Err(ProblemDetails::from_code(
                "aifina.license.slot_not_entitled",
                format!(
                    "AI credit budget invariant violated: limit={}, reserved={}, spent={}",
                    self.limit_minor, self.reserved_minor, self.spent_minor
                ),
            )
            .with_violations(vec![ProblemViolation {
                field: "monthlyAiCreditsMinor".to_owned(),
                code: "ai_credits_exhausted".to_owned(),
                message: "ControLLM AI credits exhausted or budget invariant violated.".to_owned(),
            }]));
        }
        Ok(())
    }

    /// Checks whether `additional_reserve_minor` fits within remaining budget.
    pub fn check_can_reserve(self, additional_reserve_minor: i64) -> Result<(), ProblemDetails> {
        if additional_reserve_minor <= 0 {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "maxEstimatedMinor must be strictly positive",
            ));
        }
        self.verify()?;
        let available = self
            .limit_minor
            .saturating_sub(self.reserved_minor.saturating_add(self.spent_minor));
        if additional_reserve_minor > available {
            return Err(ai_credits_exhausted_problem(
                self.limit_minor,
                self.reserved_minor,
                self.spent_minor,
                additional_reserve_minor,
            ));
        }
        Ok(())
    }
}

/// Builds the canonical `HTTP 402 aifina.license.slot_not_entitled` with `violations[].code = "ai_credits_exhausted"`.
#[must_use]
pub fn ai_credits_exhausted_problem(
    limit_minor: i64,
    reserved_minor: i64,
    spent_minor: i64,
    requested_minor: i64,
) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.license.slot_not_entitled",
        format!(
            "ControLLM monthly AI credits exhausted: limit={limit_minor}, reserved={reserved_minor}, spent={spent_minor}, requested={requested_minor}"
        ),
    )
    .with_violations(vec![ProblemViolation {
        field: "monthlyAiCreditsMinor".to_owned(),
        code: "ai_credits_exhausted".to_owned(),
        message: "Monthly AI credit balance is insufficient for reservation.".to_owned(),
    }])
}

/// Generates a fresh opaque CSPRNG `lease_token`.
pub fn generate_credit_lease_token() -> Result<String, ProblemDetails> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("CSPRNG failed generating credit lease token: {e}"),
        )
    })?;
    Ok(format!("crl_{}", hex::encode(bytes)))
}
