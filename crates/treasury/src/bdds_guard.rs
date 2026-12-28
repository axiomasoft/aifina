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

    /// Configured ceiling for this budget line.
    pub fn limit(&self) -> Money {
        self.limit
    }

    /// Configured overrun policy for this budget line.
    pub fn policy(&self) -> LimitPolicy {
        self.policy
    }

    /// Outstanding commitments and settled expenditure.
    pub fn balances(&self) -> (Money, Money) {
        (self.reserved, self.consumed)
    }

    /// Compute `(available_before, overrun)` in the budget line's currency without mutating state.
    pub fn available_and_overrun(&self, amount: Money) -> Result<(Money, Money), ProblemDetails> {
        if amount.minor <= 0 {
            return Err(invalid("Reservation must be positive"));
        }
        if amount.currency != self.limit.currency {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.budget_currency_mismatch",
                "Payment currency does not match budget line currency",
            )
            .with_status(422));
        }
        let used = self.consumed.checked_add(self.reserved).map_err(invalid)?;
        let available_minor = self
            .limit
            .minor
            .checked_sub(used.minor)
            .ok_or_else(|| invalid("budget available overflow"))?
            .max(0);
        let projected = used.checked_add(amount).map_err(invalid)?;
        let overrun_minor = projected
            .minor
            .checked_sub(self.limit.minor)
            .ok_or_else(|| invalid("budget overrun overflow"))?
            .max(0);
        Ok((
            Money::new(available_minor, self.limit.currency).map_err(invalid)?,
            Money::new(overrun_minor, self.limit.currency).map_err(invalid)?,
        ))
    }

    /// Reserve the whole amount, or leave both counters untouched on blocking escalation.
    pub fn reserve(&mut self, amount: Money) -> Result<Reservation, ProblemDetails> {
        let (_, overrun) = self.available_and_overrun(amount)?;
        let reserved = self.reserved.checked_add(amount).map_err(invalid)?;
        let over = overrun.minor > 0;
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
