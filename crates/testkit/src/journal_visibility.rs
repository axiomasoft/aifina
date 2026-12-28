//! Direction-visibility contract for the journal turnover read, shared by the PG and SQLite stores.
//!
//! Both stores seed the same postings and read `fin.trial_balance` under each [`Scope`]; each store's
//! test asserts the same golden totals, so a divergence between the engines fails one of the two.
//! A posting group is visible only when every line's `direction_id` is inside the reader's scope
//! (lines without a direction are always in scope).
use crate::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
use aifina_core::{JournalEntryId, PrefixedUlid};
use serde_json::Value;

/// Which directions a reader may see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Every direction (`*`).
    All,
    /// Only direction A.
    A,
    /// Only direction B.
    B,
    /// Directions A and B.
    Both,
    /// No direction at all (empty list).
    Nothing,
}

impl Scope {
    /// Every scope, in a stable order.
    pub const ALL: [Self; 5] = [Self::All, Self::A, Self::B, Self::Both, Self::Nothing];

    /// The `TenantCtx.visible_direction_ids` value for this scope.
    #[must_use]
    pub fn visible_direction_ids(self, fixture: &VisibilityFixture) -> String {
        let (a, b) = (fixture.dir_a.as_str(), fixture.dir_b.as_str());
        match self {
            Self::All => "*".to_owned(),
            Self::A => a.to_owned(),
            Self::B => b.to_owned(),
            Self::Both => format!("{a},{b}"),
            Self::Nothing => String::new(),
        }
    }

    /// Expected debit total on cash (equal to the credit total on receivables), in minor units.
    ///
    /// Postings (cash debit / receivable credit): 100 without directions; 20 with the credit line
    /// in A; 30 with both lines in B; 40 with the debit line in A and the credit line in B.
    #[must_use]
    pub const fn expected_minor(self) -> i64 {
        match self {
            Self::All | Self::Both => 100 + 20 + 30 + 40,
            Self::A => 100 + 20,
            Self::B => 100 + 30,
            Self::Nothing => 100,
        }
    }
}

/// Seeded directions and the postings to dispatch as `ledger.post_manual_memo`.
pub struct VisibilityFixture {
    /// First direction.
    pub dir_a: PrefixedUlid,
    /// Second direction.
    pub dir_b: PrefixedUlid,
    /// Entry id and command payload for each posting.
    pub postings: Vec<(JournalEntryId, Value)>,
    org: String,
}

impl VisibilityFixture {
    /// Build the four postings for `org`, authored by `actor`.
    pub fn new(org: &str, actor: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir_a = PrefixedUlid::generate("dir")?;
        let dir_b = PrefixedUlid::generate("dir")?;
        let mut postings = Vec::new();
        // (amount, direction of the debit line, direction of the credit line)
        let plan = [
            (100, None, None),
            (20, None, Some(&dir_a)),
            (30, Some(&dir_b), Some(&dir_b)),
            (40, Some(&dir_a), Some(&dir_b)),
        ];
        for (amount, debit_dir, credit_dir) in plan {
            let id = JournalEntryId::generate();
            let mut f = JournalFixture::new(
                org,
                actor,
                id.as_str(),
                "2026-03-06",
                CASH_VERSION,
                RECEIVABLE_VERSION,
            );
            f.amount = amount;
            let mut posting = f.posting()?;
            let lines = &mut posting.entries[0].lines;
            lines[0].leg.hot_slots.direction_id = debit_dir.cloned();
            lines[1].leg.hot_slots.direction_id = credit_dir.cloned();
            postings.push((id, serde_json::to_value(posting)?));
        }
        Ok(Self {
            dir_a,
            dir_b,
            postings,
            org: org.to_owned(),
        })
    }

    /// Portable SQL (valid on PG and SQLite) that seeds the two directions and the two accounts.
    #[must_use]
    pub fn setup_sql(&self) -> String {
        let org = self.org.replace('\'', "''");
        let directions = [&self.dir_a, &self.dir_b]
            .iter()
            .enumerate()
            .map(|(n, d)| {
                format!(
                    "('{org}','{d}',1,'Direction {n}','direction {n}',TRUE,'/')",
                    d = d.as_str()
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{}\nINSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES {directions};",
            cash_and_receivable_accounts(&self.org, "RUB")
        )
    }
}

/// Assert the `fin.trial_balance` rows seen under `scope` equal the golden totals.
pub fn assert_trial_balance(scope: Scope, rows: &Value) -> Result<(), String> {
    let rows = rows
        .as_array()
        .ok_or_else(|| format!("{scope:?}: trial balance is not an array: {rows}"))?;
    let total = scope.expected_minor();
    let mut seen = Vec::new();
    for row in rows {
        let minor = |field: &str| {
            row[field]["minor"]
                .as_str()
                .and_then(|m| m.parse::<i64>().ok())
                .ok_or_else(|| format!("{scope:?}: bad {field} in {row}"))
        };
        let account = row["accountVersionId"]
            .as_str()
            .ok_or_else(|| format!("{scope:?}: no account in {row}"))?
            .to_owned();
        seen.push((account, minor("turnoverDr")?, minor("turnoverCr")?));
    }
    seen.sort();
    let mut want = vec![
        (CASH_VERSION.to_owned(), total, 0),
        (RECEIVABLE_VERSION.to_owned(), 0, total),
    ];
    want.sort();
    if seen == want {
        Ok(())
    } else {
        Err(format!("{scope:?}: expected {want:?}, got {seen:?}"))
    }
}
