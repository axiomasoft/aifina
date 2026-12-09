//! Ordering, additive journal deltas and posting failure classification.
use aifina_core::{AccountId, ExtensionId, Money, PrefixedUlid, ProblemDetails};
use std::collections::{BTreeMap, BTreeSet};

/// An installed posting extension.
#[derive(Clone, Debug)]
pub struct Hook {
    /// Lower values run first.
    pub priority: i32,
    /// Stable tie breaker.
    pub extension_id: ExtensionId,
}

/// Return a single, deterministic invocation order. Duplicate registrations are invalid.
pub fn ordered_hooks(hooks: &mut [Hook]) -> Result<(), HookFailure> {
    let mut ids = BTreeSet::new();
    if hooks.iter().any(|hook| !ids.insert(&hook.extension_id)) {
        return Err(HookFailure::Domain(
            "Duplicate extension registration".into(),
        ));
    }
    hooks
        .sort_unstable_by(|a, b| (a.priority, &a.extension_id).cmp(&(b.priority, &b.extension_id)));
    Ok(())
}

/// A proposed addition to the journal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PostingLine {
    /// Immutable journal line identity.
    pub line_id: PrefixedUlid,
    /// Target ledger account.
    pub account_id: AccountId,
    /// Debit in the booking currency.
    pub debit: Money,
    /// Credit in the booking currency.
    pub credit: Money,
}

/// Append-only result of on-post.
#[derive(Default, Debug)]
pub struct PostingDelta {
    /// Lines supplied by this extension.
    pub lines: Vec<PostingLine>,
}

impl PostingDelta {
    /// Validate before writing any additions. Existing includes preceding hooks' additions.
    pub fn validate(&self, existing: &[PostingLine]) -> Result<(), HookFailure> {
        let mut ids: BTreeSet<_> = existing.iter().map(|line| &line.line_id).collect();
        let mut totals = BTreeMap::new();
        for line in &self.lines {
            if !ids.insert(&line.line_id) {
                return Err(HookFailure::Domain(
                    "Posting line identity already exists".into(),
                ));
            }
            if line.debit.currency != line.credit.currency {
                return Err(HookFailure::Domain("Posting currency mismatch".into()));
            }
            *totals.entry(line.debit.currency).or_insert(0_i128) +=
                i128::from(line.debit.minor) - i128::from(line.credit.minor);
        }
        if totals.values().any(|&net| net != 0) {
            return Err(HookFailure::Domain("Unbalanced posting delta".into()));
        }
        Ok(())
    }
}

/// Distinguish retryable infrastructure failure from a guest's accounting rejection.
#[derive(Debug)]
pub enum HookFailure {
    /// Wall-clock interruption.
    Epoch,
    /// A guest or accounting rejection with a remediation hint.
    Domain(String),
    /// Preserve other host or transaction errors.
    Host(Box<ProblemDetails>),
}

impl HookFailure {
    /// External problem with an actionable hint.
    pub fn problem(self) -> ProblemDetails {
        match self {
            Self::Epoch => {
                let mut problem =
                    ProblemDetails::from_code("INFRA_RETRYABLE", "Posting hook epoch expired")
                        .with_status(503)
                        .with_retryable(true)
                        .with_hint("Retry with the same idempotency key");
                problem.problem_type = "urn:aifina:problem:wasm:epoch-timeout".into();
                problem.title = "Posting hook deadline exceeded".into();
                problem
            }
            Self::Domain(hint) => crate::domain::ir_problem("posting-error").with_hint(hint),
            Self::Host(problem) => *problem,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;

    #[test]
    fn posting_hook_order_delta_and_epoch() -> Result<(), Box<dyn std::error::Error>> {
        let hook = |n, priority| Hook {
            priority,
            extension_id: ExtensionId::from_parts(1, 0, n),
        };
        let mut hooks = [hook(3, 2), hook(2, 1), hook(1, 2)];
        ordered_hooks(&mut hooks).map_err(HookFailure::problem)?;
        assert_eq!(
            hooks.map(|h| h.extension_id),
            [2, 1, 3].map(|n| hook(n, 0).extension_id)
        );
        let usd = CurrencyCode::USD;
        let line = |n, dr, cr| -> Result<_, Box<dyn std::error::Error>> {
            Ok(PostingLine {
                line_id: PrefixedUlid::from_parts("jln", 1, 0, n)?,
                account_id: AccountId::from_parts(1, 0, n),
                debit: Money::new(dr, usd)?,
                credit: Money::new(cr, usd)?,
            })
        };
        let base = [line(1, 3, 0)?];
        let mut delta = PostingDelta {
            lines: vec![line(2, 10, 0)?, line(3, 0, 10)?],
        };
        delta.validate(&base).map_err(HookFailure::problem)?;
        delta.lines[1].credit = Money::new(9, usd)?;
        assert!(delta.validate(&base).is_err());
        delta.lines[1] = line(1, 0, 10)?;
        assert!(delta.validate(&base).is_err());
        let epoch = HookFailure::Epoch.problem();
        assert_eq!(
            (epoch.status, epoch.code.as_str()),
            (503, "INFRA_RETRYABLE")
        );
        assert!(epoch.retryable && epoch.same_key);
        let domain = HookFailure::Domain("check tax".into()).problem();
        assert_eq!(
            (domain.status, domain.hint.as_deref()),
            (422, Some("check tax"))
        );
        Ok(())
    }
}
