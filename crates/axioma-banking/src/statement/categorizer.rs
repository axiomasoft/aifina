//! XPIA/taint-safe draft-only statement categorization guard.
//!
//! Trusted statement amounts, dates, and directions are frozen outside model control;
//! untrusted bank remittance memos are PII-scrubbed and spotlight-encoded before inference,
//! and model replies may only select from a pre-authorized closed account list.

use aifina_authz::{
    PiiScrubber,
    bank_memo::{FrozenPlanBounds, SpotlightingEncoder},
};
use aifina_core::{JcsError, Money, canonicalize_jcs_bytes, scan_json_strict};
use serde::{Deserialize, Serialize};

use crate::domain::{NormalizedStatementEntry, StatementEntryStatus};

/// Validated draft category suggestion bound to the trusted source statement amount.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaintedCategoryDraft {
    /// Pre-authorized account code selected from `allowed_accounts`.
    pub account_code: String,
    /// Exact trusted source statement amount (never sourced from model output).
    pub amount: Money,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClosedSelection {
    account_code: String,
}

/// Frozen prompt and closed-schema validation guard for draft-only AI statement classification.
#[derive(Serialize)]
pub struct TaintedDraftClassifier<'a> {
    bounds: FrozenPlanBounds,
    allowed_accounts: &'a [String],
    memo: String,
    #[serde(skip)]
    amount: Money,
}

impl<'a> TaintedDraftClassifier<'a> {
    /// Prepares a scrubbed, spotlight-encoded classification prompt for a settled entry.
    /// Returns `None` if the entry is still a `PendingHold` or `allowed_accounts` is empty.
    pub fn prepare(
        entry: &NormalizedStatementEntry,
        allowed_accounts: &'a [String],
        scrubber: &mut PiiScrubber,
    ) -> Option<Self> {
        if entry.status != StatementEntryStatus::PostedSettled || allowed_accounts.is_empty() {
            return None;
        }
        let bounds = FrozenPlanBounds::bank_draft();
        let memo = SpotlightingEncoder::bank_memo(&bounds, scrubber, &entry.purpose);
        Some(Self {
            bounds,
            allowed_accounts,
            memo,
            amount: entry.amount,
        })
    }

    /// Encodes the frozen prompt as canonical RFC 8785 JCS bytes.
    pub fn request_jcs(&self) -> Result<Vec<u8>, JcsError> {
        canonicalize_jcs_bytes(self)
    }

    /// Accepts only a strict closed-schema reply selecting a pre-authorized account code.
    #[must_use]
    pub fn accept(&self, reply: &[u8]) -> Option<TaintedCategoryDraft> {
        scan_json_strict(reply).ok()?;
        let selection: ClosedSelection = serde_json::from_slice(reply).ok()?;
        self.allowed_accounts
            .contains(&selection.account_code)
            .then_some(TaintedCategoryDraft {
                account_code: selection.account_code,
                amount: self.amount,
            })
    }
}
