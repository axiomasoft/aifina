//! Pure rolling reservations for metered assistant rounds. The store owns balances and receipts.

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, RoundingMode, div_rounded, jcs_sha256_hex};

use crate::{
    CreditBudgetInvariant, CreditLeaseState, CreditLeaseToken, CreditReserveRequest,
    CreditSettleRequest, Tx1LeaseBinding, compute_operation_key_uuidv5,
};

fn invalid(message: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", message)
}

/// Observed usage or per-round provider limits, in native provider units.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct AssistantUsage {
    /// Cached input tokens.
    pub cached_input: i64,
    /// Uncached input tokens.
    pub uncached_input: i64,
    /// Output tokens.
    pub output: i64,
    /// Audio duration in milliseconds.
    pub voice_ms: i64,
    /// OCR page count.
    pub ocr_pages: i64,
}

impl AssistantUsage {
    const fn buckets(self) -> [i64; 5] {
        [
            self.cached_input,
            self.uncached_input,
            self.output,
            self.voice_ms,
            self.ocr_pages,
        ]
    }
}

/// Microcredit prices per started unit in each independent usage bucket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AssistantTariff {
    /// Price per 1,000 cached input tokens.
    pub cached_per_thousand: i64,
    /// Price per 1,000 uncached input tokens.
    pub uncached_per_thousand: i64,
    /// Price per 1,000 output tokens.
    pub output_per_thousand: i64,
    /// Price per second of audio.
    pub voice_per_second: i64,
    /// Price per 20 OCR pages.
    pub ocr_per_twenty: i64,
}

impl AssistantTariff {
    const fn rates(self) -> [i64; 5] {
        [
            self.cached_per_thousand,
            self.uncached_per_thousand,
            self.output_per_thousand,
            self.voice_per_second,
            self.ocr_per_twenty,
        ]
    }

    /// Rounds each started unit up independently before applying its tariff.
    pub fn charge(self, usage: AssistantUsage) -> Result<i64, ProblemDetails> {
        Self::charge_buckets(self.rates(), usage.buckets())
    }

    /// Charge the five ordered provider buckets using the same rounding as the domain window.
    pub fn charge_buckets(rates: [i64; 5], usage: [i64; 5]) -> Result<i64, ProblemDetails> {
        let mut total = 0_i128;
        for ((amount, unit), rate) in usage
            .into_iter()
            .zip([1000, 1000, 1000, 1000, 20])
            .zip(rates)
        {
            if amount < 0 || rate < 0 {
                return Err(invalid("Assistant usage and tariff must be nonnegative"));
            }
            let units = div_rounded(i128::from(amount), unit, RoundingMode::Ceil)
                .map_err(|_| invalid("Invalid billing unit"))?;
            // Both factors originate from nonnegative i64 values.
            total = total
                .checked_add(units * i128::from(rate))
                .ok_or_else(|| invalid("Assistant charge overflow"))?;
        }
        i64::try_from(total).map_err(|_| invalid("Assistant charge exceeds i64 microcredits"))
    }
}

/// A plan's immutable identity and its reconciled position.
pub struct AssistantPlan {
    plan_id: PrefixedUlid,
    org_id: OrgId,
    account_id: PrefixedUlid,
    next_step: u32,
    total_steps: u32,
    outstanding: Option<AssistantWindow>,
    last_terminal: Option<(CreditLeaseToken, u32)>,
}

/// Terms retained from intent through settlement. Each provider round uses the same limit.
pub struct AssistantWindow {
    request: CreditReserveRequest,
    rounds: u32,
    limit: AssistantUsage,
    tariff: AssistantTariff,
}

impl AssistantWindow {
    /// Durable TX1-bound request to submit to the entitlement store.
    pub const fn request(&self) -> &CreditReserveRequest {
        &self.request
    }
    /// Maximum number of provider calls covered by this lease.
    pub const fn rounds(&self) -> u32 {
        self.rounds
    }
    /// Provider limits after clamping output to available credits.
    pub const fn limit(&self) -> AssistantUsage {
        self.limit
    }

    fn verify_receipt(&self, receipt: &CreditLeaseToken) -> Result<(), ProblemDetails> {
        let r = &self.request;
        if receipt.tenant_account_id != r.tenant_account_id
            || receipt.billing_month != r.billing_month
            || receipt.operation_key != compute_operation_key_uuidv5(&r.plan_id, &r.step)
            || receipt.reserved_minor != r.max_estimated_minor
            || receipt.lease_token.is_empty()
            || receipt.cmd_receipt_id.as_deref()
                != r.tx1_binding.as_ref().map(|b| b.cmd_receipt_id.as_str())
        {
            return Err(invalid("Credit receipt does not match assistant window"));
        }
        Ok(())
    }

    /// Produce a settle request only for a live reservation. A terminal receipt is authoritative.
    pub fn settle(
        &self,
        receipt: &CreditLeaseToken,
        usage: &[AssistantUsage],
    ) -> Result<Option<CreditSettleRequest>, ProblemDetails> {
        self.verify_receipt(receipt)?;
        if receipt.state != CreditLeaseState::Reserved {
            return Ok(None);
        }
        if usage.len() > self.rounds as usize {
            return Err(invalid("Usage exceeds reserved rounds"));
        }
        let mut actual = 0_i64;
        for round in usage {
            if round
                .buckets()
                .into_iter()
                .zip(self.limit.buckets())
                .any(|(used, cap)| used > cap)
            {
                return Err(invalid("Round usage exceeds reserved limits"));
            }
            actual = actual
                .checked_add(self.tariff.charge(*round)?)
                .ok_or_else(|| invalid("Assistant capture overflow"))?;
        }
        if actual > receipt.reserved_minor {
            return Err(invalid("Capture exceeds reservation"));
        }
        Ok(Some(CreditSettleRequest {
            tenant_account_id: receipt.tenant_account_id.clone(),
            billing_month: receipt.billing_month.clone(),
            operation_key: receipt.operation_key.clone(),
            lease_token: receipt.lease_token.clone(),
            actual_minor: actual,
        }))
    }
}

/// Durable request identity and time constraints supplied by the caller.
pub struct AssistantIntent<'a> {
    /// Billing month of the authenticated account.
    pub billing_month: &'a str,
    /// SHA-256 of the canonicalized, authorized request.
    pub request_fingerprint: &'a str,
    /// Requested lease lifetime in seconds.
    pub ttl_secs: i64,
    /// Current TX1 ownership proof.
    pub binding: Tx1LeaseBinding,
}

impl AssistantPlan {
    /// Start a plan with zero-based decimal step keys.
    pub const fn new(
        plan_id: PrefixedUlid,
        org_id: OrgId,
        account_id: PrefixedUlid,
        total_steps: u32,
    ) -> Self {
        Self {
            plan_id,
            org_id,
            account_id,
            total_steps,
            next_step: 0,
            outstanding: None,
            last_terminal: None,
        }
    }

    /// Inspect outstanding terms for an idempotent retry.
    pub const fn outstanding(&self) -> Option<&AssistantWindow> {
        self.outstanding.as_ref()
    }

    /// Open at most two rounds. Prefer two with clamped output if both can still produce output.
    /// Returns None when the plan has finished.
    pub fn open(
        &mut self,
        balance: CreditBudgetInvariant,
        tariff: AssistantTariff,
        limits: AssistantUsage,
        intent: AssistantIntent<'_>,
    ) -> Result<Option<&AssistantWindow>, ProblemDetails> {
        if self.outstanding.is_some() {
            return Err(invalid(
                "Reconcile the outstanding window before opening another",
            ));
        }
        let remaining = (self.total_steps - self.next_step).min(2);
        if remaining == 0 {
            return Ok(None);
        }
        crate::parse_period_ym(intent.billing_month)?;
        if intent.request_fingerprint.len() != 64
            || !intent
                .request_fingerprint
                .bytes()
                .all(|c| c.is_ascii_hexdigit())
            || intent.ttl_secs <= 0
            || intent.binding.cmd_receipt_id.is_empty()
            || intent.binding.lease_token.is_empty()
        {
            return Err(invalid(
                "A request fingerprint, positive TTL and active TX1 binding are required",
            ));
        }
        balance.verify()?;
        if limits.output < 0 {
            return Err(invalid("Negative output token limit"));
        }
        let fixed = tariff.charge(AssistantUsage {
            output: 0,
            ..limits
        })?;
        let available = balance.limit_minor - balance.spent_minor - balance.reserved_minor;
        for rounds in (1..=remaining).rev() {
            let room = available / i64::from(rounds) - fixed;
            if room < 0 {
                continue;
            }
            let output = if tariff.output_per_thousand > 0 {
                limits
                    .output
                    .min((room / tariff.output_per_thousand).saturating_mul(1000))
            } else {
                limits.output
            };
            if limits.output > 0 && output == 0 {
                continue;
            }
            let limit = AssistantUsage { output, ..limits };
            let estimate = tariff
                .charge(limit)?
                .checked_mul(i64::from(rounds))
                .ok_or_else(|| invalid("Assistant window estimate overflow"))?;
            balance.check_can_reserve(estimate)?;
            let fingerprint = jcs_sha256_hex(&(
                intent.request_fingerprint,
                rounds,
                limit.buckets().map(|v| v.to_string()),
                tariff.rates().map(|v| v.to_string()),
            ))
            .map_err(|_| invalid("Invalid assistant intent fingerprint"))?;
            let request = CreditReserveRequest {
                org_id: self.org_id.to_string(),
                tenant_account_id: self.account_id.to_string(),
                billing_month: intent.billing_month.to_owned(),
                plan_id: self.plan_id.to_string(),
                step: self.next_step.to_string(),
                request_fingerprint: fingerprint,
                max_estimated_minor: estimate,
                requested_ttl_secs: intent.ttl_secs,
                tx1_binding: Some(intent.binding),
            };
            return Ok(Some(self.outstanding.insert(AssistantWindow {
                request,
                rounds,
                limit,
                tariff,
            })));
        }
        let minimum = tariff.charge(AssistantUsage {
            output: limits.output.min(1),
            ..limits
        })?;
        Err(crate::credit_lease::ai_credits_exhausted_problem(
            balance.limit_minor,
            balance.reserved_minor,
            balance.spent_minor,
            minimum,
        )
        .with_hint("Continue in Deterministic mode or replenish AI credits."))
    }

    /// Advance only after a persisted terminal receipt. Release ends the plan without capture.
    pub fn reconcile(
        &mut self,
        receipt: &CreditLeaseToken,
        completed_rounds: u32,
    ) -> Result<(), ProblemDetails> {
        if let Some((last, completed)) = &self.last_terminal
            && last.operation_key == receipt.operation_key
        {
            let mut observed = receipt.clone();
            observed.replayed = last.replayed;
            return if &observed == last && *completed == completed_rounds {
                Ok(())
            } else {
                Err(invalid("Conflicting terminal receipt replay"))
            };
        }
        let window = self
            .outstanding
            .as_ref()
            .ok_or_else(|| invalid("No outstanding assistant window"))?;
        window.verify_receipt(receipt)?;
        if completed_rounds > window.rounds {
            return Err(invalid("Completed rounds exceed the window"));
        }
        match receipt.state {
            CreditLeaseState::Settled
                if receipt
                    .actual_minor
                    .is_some_and(|n| (0..=receipt.reserved_minor).contains(&n)) =>
            {
                if completed_rounds == 0 {
                    if receipt.actual_minor != Some(0) {
                        return Err(invalid("Capture without a completed round"));
                    }
                    self.next_step = self.total_steps;
                } else {
                    self.next_step += completed_rounds;
                }
            }
            CreditLeaseState::ExpiredReleased
                if completed_rounds == 0 && receipt.actual_minor.unwrap_or(0) == 0 =>
            {
                self.next_step = self.total_steps
            }
            _ => {
                return Err(invalid(
                    "A terminal credit receipt is required for reconciliation",
                ));
            }
        }
        self.last_terminal = Some((receipt.clone(), completed_rounds));
        self.outstanding = None;
        Ok(())
    }
}
