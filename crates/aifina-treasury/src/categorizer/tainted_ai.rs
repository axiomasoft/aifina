//! A model can select one pre-authorized category for a draft.
use super::rule_engine::{Category, L2RuleEngine, RuleFacts};
use aifina_authz::{
    PiiScrubber,
    bank_memo::{FrozenPlanBounds, SpotlightingEncoder},
};
use aifina_core::{JcsError, Money, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ports::RawBankStatementEntry;
use serde::{Deserialize, Serialize};

/// Draft account selection with amount bound to the source entry.
#[derive(Debug, PartialEq, Eq)]
pub struct CategoryDraft {
    /// Validated chart account code.
    pub account_code: String,
    /// Exact source amount.
    pub amount: Money,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    account_code: String,
}

/// A frozen prompt and validation context for one trusted statement amount.
#[derive(Serialize)]
pub struct TaintedAiCategorizer<'a> {
    bounds: FrozenPlanBounds,
    allowed_accounts: &'a [String],
    memo: String,
    #[serde(skip)]
    amount: Money,
}
impl<'a> TaintedAiCategorizer<'a> {
    /// Freeze capabilities, then read and scrub the bank memo.
    pub fn prepare<'r>(
        entry: &RawBankStatementEntry,
        facts: &RuleFacts<'r>,
        allowed_accounts: &'a [String],
        scrubber: &mut PiiScrubber,
    ) -> Result<Self, Category<'r>> {
        let decision = L2RuleEngine::categorize(entry, facts);
        if decision != Category::DraftOnly {
            return Err(decision);
        }
        let bounds = FrozenPlanBounds::bank_draft();
        let memo = SpotlightingEncoder::bank_memo(&bounds, scrubber, &entry.purpose);
        Ok(Self {
            bounds,
            allowed_accounts,
            memo,
            amount: entry.amount,
        })
    }
    /// Canonical bounded request for the draft classifier.
    pub fn request_jcs(&self) -> Result<Vec<u8>, JcsError> {
        canonicalize_jcs_bytes(self)
    }
    /// Accept only the closed schema and a previously authorized account.
    pub fn accept(&self, reply: &[u8]) -> Option<CategoryDraft> {
        // Serde also accepts positional arrays for structs. The wire schema is an object.
        if reply.len() > 4096 || reply.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return None;
        }
        scan_json_strict(reply).ok()?;
        let selection: Selection = serde_json::from_slice(reply).ok()?;
        self.allowed_accounts
            .contains(&selection.account_code)
            .then_some(CategoryDraft {
                account_code: selection.account_code,
                amount: self.amount,
            })
    }
}
