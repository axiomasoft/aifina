//! Shared provider billing terms for both database adapters.
use aifina_core::{ProblemDetails, ProblemViolation};
use uuid::Uuid;

/// Fixed denominator of a minor unit.
pub const D: i64 = 3_000_000;

/// The journal plan identifies the request, its step identifies the phase.
pub fn operation_key(request_ulid: &str, phase: &str) -> String {
    Uuid::new_v5(
        &Uuid::NAMESPACE_DNS,
        format!("{request_ulid}{phase}").as_bytes(),
    )
    .to_string()
}

/// Provider events following a successful reserve.
#[derive(Clone, Copy, Debug)]
pub enum CreditEvent {
    /// Mark the lease before sending the provider request.
    Dispatch,
    /// Usage is unknown. Keep the entire hold.
    Cancel,
    /// Confirmed non-delivery or a reconciled zero charge.
    Release,
    /// Provider-confirmed minor units from the existing metering adapter.
    Settle,
    /// Provider-confirmed token count and the quoted rate in ticks.
    Usage {
        /// Measured tokens, never the estimate.
        tokens: i64,
        /// Price per token in ticks.
        ticks_per_token: i64,
        /// Final capture of partial provider output.
        partial: bool,
    },
}

impl CreditEvent {
    /// Only confirmed token reports can match token-priced holds.
    pub fn rate(self) -> Option<i64> {
        match self {
            Self::Usage {
                ticks_per_token, ..
            } => Some(ticks_per_token),
            _ => None,
        }
    }

    /// Target state, whole minor units and fractional ticks before period carry.
    pub fn charge(self, actual: i64) -> Result<(&'static str, i64, i64), ProblemDetails> {
        let invalid = || {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid usage or cost overflow",
            )
            .with_status(422)
        };
        let (target, units, price) = match self {
            Self::Dispatch => return Ok(("DISPATCHING", 0, 0)),
            Self::Cancel => return Ok(("PENDING_RECONCILIATION", 0, 0)),
            Self::Release => return Ok(("RELEASED", 0, 0)),
            Self::Settle => ("SETTLED", actual, D),
            Self::Usage {
                tokens,
                ticks_per_token,
                partial,
            } => (
                if partial {
                    "PARTIALLY_SETTLED"
                } else {
                    "SETTLED"
                },
                tokens,
                ticks_per_token,
            ),
        };
        if units < 0 || price < 0 {
            return Err(invalid());
        }
        let ticks = i128::from(units)
            .checked_mul(i128::from(price))
            .ok_or_else(invalid)?;
        let narrow = |n| i64::try_from(n).map_err(|_| invalid());
        Ok((
            target,
            narrow(ticks / i128::from(D))?,
            narrow(ticks % i128::from(D))?,
        ))
    }
}

/// Select only a signed AI plan. A metered assignment takes precedence during a switch.
pub fn tariff(
    mut entitled: impl FnMut(&'static str) -> bool,
) -> Result<&'static str, ProblemDetails> {
    ["addon:ai_metered", "addon:ai_subscription"]
        .into_iter()
        .find(|s| entitled(s))
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.license.slot_not_entitled", "No active AI plan")
                .with_status(403)
        })
}

/// Shared RFC 9457 error on a failed hold.
pub fn cap_exceeded() -> ProblemDetails {
    ProblemDetails::from_code("CAP_EXCEEDED", "AI credit cap exceeded")
        .with_status(402)
        .with_violations(vec![ProblemViolation {
            field: "monthlyAiCreditsMinor".into(),
            code: "CAP_EXCEEDED".into(),
            message: "Insufficient available AI credits".into(),
        }])
}
