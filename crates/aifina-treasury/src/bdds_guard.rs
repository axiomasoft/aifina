//! Reservations against one organization's cash-flow budget line.
use aifina_core::{Money, OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

/// How a budget owner handles a projected overrun.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LimitPolicy {
    /// Reserve and signal the overrun.
    Signal,
    /// Leave the reservation pending a CFO decision.
    BlockingEscalate,
}

/// Outcome of testing a reservation against the limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reservation {
    /// Reserved within budget.
    WithinLimit,
    /// Reserved above budget under signal policy.
    Signalled,
    /// No reservation was made.
    EscalatedCfo,
}

/// Opening balance and movements on a single BDDS limit.
#[derive(Debug, Clone)]
pub struct BddsBudgetGuard {
    pub(crate) org_id: OrgId,
    pub(crate) id: PrefixedUlid,
    limit: Money,
    policy: LimitPolicy,
    reserved: Money,
    consumed: Money,
}

impl BddsBudgetGuard {
    /// Load a persisted line. Previously signalled overruns remain valid.
    pub fn new(
        org_id: OrgId,
        id: PrefixedUlid,
        limit: Money,
        reserved: Money,
        consumed: Money,
        policy: LimitPolicy,
    ) -> Result<Self, ProblemDetails> {
        if [limit, reserved, consumed]
            .iter()
            .any(|m| m.minor < 0 || m.currency != limit.currency)
        {
            return Err(invalid("Invalid budget balances"));
        }
        Money::new(limit.minor, limit.currency).map_err(invalid)?;
        reserved.checked_add(consumed).map_err(invalid)?;
        Ok(Self {
            org_id,
            id,
            limit,
            reserved,
            consumed,
            policy,
        })
    }

    /// Outstanding commitments and settled expenditure.
    pub fn balances(&self) -> (Money, Money) {
        (self.reserved, self.consumed)
    }

    /// Reserve the whole amount, or leave both counters untouched on blocking escalation.
    pub fn reserve(&mut self, amount: Money) -> Result<Reservation, ProblemDetails> {
        if amount.minor <= 0 {
            return Err(invalid("Reservation must be positive"));
        }
        let reserved = self.reserved.checked_add(amount).map_err(invalid)?;
        let over = self.consumed.checked_add(reserved).map_err(invalid)?.minor > self.limit.minor;
        if over && self.policy == LimitPolicy::BlockingEscalate {
            return Ok(Reservation::EscalatedCfo);
        }
        self.reserved = reserved;
        Ok(if over {
            Reservation::Signalled
        } else {
            Reservation::WithinLimit
        })
    }

    /// Cancel an outstanding commitment.
    pub fn release(&mut self, amount: Money) -> Result<(), ProblemDetails> {
        if amount.minor <= 0 || amount.minor > self.reserved.minor {
            return Err(invalid("Invalid release amount"));
        }
        self.reserved = self.reserved.checked_sub(amount).map_err(invalid)?;
        Ok(())
    }

    /// Move a settled portion from outstanding to consumed exactly once per caller transaction.
    pub fn consume(&mut self, amount: Money) -> Result<(), ProblemDetails> {
        let consumed = self.consumed.checked_add(amount).map_err(invalid)?;
        self.release(amount)?;
        self.consumed = consumed;
        Ok(())
    }
}
