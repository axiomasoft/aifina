//! Declarative Chart of Accounts profile parsing, JCS verification, parent checks & cycle detection.
//!
//! 100% jurisdiction-agnostic: profiles are passed in as canonical RFC 8785 JCS data.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    BusinessDate, CurrencyCode, ProblemDetails, canonicalize_jcs_bytes, canonicalize_jcs_string,
    jcs_sha256_hex, scan_json_strict,
};
use serde::{Deserialize, Serialize};

use super::off_balance_bridge::OffBalanceBridge;
use super::types::{AccountClass, AccountKind, BookScope, FxRevalMode, ReportingRole};
use crate::domain::dimensions::SubkontoSchema;

/// Universal canonical RFC 8785 JCS management accounting baseline profile (`MGMT`, zero country tokens).
pub const MGMT_BASELINE_PROFILE_JCS: &str =
    include_str!("../../../assets/coa/mgmt_baseline.jcs.json");

/// One declarative account entry inside a CoA data profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoaProfileAccount {
    /// Account code (unique per `(org_id, book_scope)`).
    pub code: String,
    /// Book scope (`RSBU`, `MGMT`, `MGMT_ELIM`, `SHARED`).
    pub book_scope: BookScope,
    /// Optional parent account code within the profile.
    pub parent_code: Option<String>,
    /// Localized display names (`lang -> label`).
    pub name_i18n: BTreeMap<String, String>,
    /// Balance vs off-balance class.
    pub account_class: AccountClass,
    /// Normal side / bridge role.
    pub account_kind: AccountKind,
    /// Whether journal entries may post directly to this account.
    pub is_postable: bool,
    /// Rejects negative normal-side balances per settlement contract.
    #[serde(default)]
    pub disallow_negative_balance: bool,
    /// Whether tracked in tax accounting.
    #[serde(default)]
    pub is_tax_tracked: bool,
    /// FX revaluation policy.
    #[serde(default = "default_fx_reval_mode")]
    pub fx_reval_mode: FxRevalMode,
    /// Deferred-tax classification tag.
    #[serde(default = "default_deferred_tax_category")]
    pub deferred_tax_category: String,
    /// Analytical dimension requirements.
    #[serde(default)]
    pub subkonto_schema: SubkontoSchema,
    /// Expanded settlement statement presentation role.
    #[serde(default)]
    pub reporting_role: ReportingRole,
}

const fn default_fx_reval_mode() -> FxRevalMode {
    FxRevalMode::None
}

fn default_deferred_tax_category() -> String {
    String::from("excluded")
}

/// Declarative CoA data profile document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoaProfile {
    /// Stable profile identifier (e.g. `"mgmt_baseline"`).
    pub profile_id: String,
    /// Monotonic profile version (`>= 1`).
    pub profile_version: i64,
    /// Default book scope of this profile.
    pub default_book_scope: BookScope,
    /// Declarative account definitions.
    pub accounts: Vec<CoaProfileAccount>,
    /// Optional canonical month-close role-to-account bindings embedded in the profile.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub close_roles: BTreeMap<String, String>,
}

/// Validated profile ready for transactional installation in topological parent-first order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedCoaProfile {
    /// Parsed profile header and raw account list.
    pub profile: CoaProfile,
    /// SHA-256 hex digest of the canonical RFC 8785 JCS bytes.
    pub profile_sha256: String,
    /// Accounts ordered parent-before-child with computed `parent_path` and `name_i18n_jcs`.
    pub ordered_accounts: Vec<PreparedCoaAccount>,
}

/// One validated account with materialized `parent_path` and canonical JCS metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCoaAccount {
    /// Declarative account definition.
    pub account: CoaProfileAccount,
    /// Materialized hierarchy path (`"/"`, `"/60/"`, ...).
    pub parent_path: String,
    /// Canonical JCS localized name JSON string.
    pub name_i18n_jcs: String,
    /// Canonical JCS `subkonto_schema` JSON string.
    pub subkonto_schema_jcs: String,
}

/// Persisted CoA profile installation record (`fin_coa_profile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoaProfileRecord {
    /// Stable profile identifier.
    pub profile_id: String,
    /// Installed book scope.
    pub book_scope: BookScope,
    /// Installed profile version.
    pub profile_version: i64,
    /// Canonical JCS SHA-256 digest of the installed profile.
    pub profile_sha256: String,
    /// First installation Unix epoch ms.
    pub installed_at_ms: i64,
    /// Latest update Unix epoch ms.
    pub updated_at_ms: i64,
}

/// Parameters required to find or create a `fin_account` identity row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAccountIdentity {
    /// Account code.
    pub code: String,
    /// Account book scope.
    pub book_scope: BookScope,
    /// Account kind string.
    pub kind: AccountKind,
    /// Functional currency code for the account identity.
    pub currency: CurrencyCode,
    /// Opening business date.
    pub opened_on: BusinessDate,
    /// Creation timestamp (Unix epoch ms).
    pub created_at_ms: i64,
}

impl CoaProfile {
    /// Parses a strictly canonical RFC 8785 JCS CoA profile and validates:
    /// - strict JSON lexical hygiene (`scan_json_strict`)
    /// - exact canonical RFC 8785 JCS bytes
    /// - no duplicate `(book_scope, code)` entries or duplicate bridge roles
    /// - parent existence and strict hierarchy acyclicity
    /// - per-account class/kind/bridge invariants
    pub fn parse_strict_jcs(raw_jcs: &str) -> Result<ValidatedCoaProfile, ProblemDetails> {
        scan_json_strict(raw_jcs.as_bytes()).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                format!("strict JSON check failed: {e}"),
            )
            .with_status(422)
        })?;
        let raw_val: serde_json::Value = serde_json::from_str(raw_jcs).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                format!("malformed CoA profile JSON: {e}"),
            )
            .with_status(422)
        })?;
        let canonical_raw = canonicalize_jcs_bytes(&raw_val).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                format!("failed to canonicalize CoA profile: {e}"),
            )
            .with_status(422)
        })?;
        if canonical_raw.as_slice() != raw_jcs.as_bytes() {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.non_canonical_coa_profile",
                "CoA profile bytes are not canonical RFC 8785 JCS",
            )
            .with_status(422));
        }

        let profile: Self = serde_json::from_str(raw_jcs).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                format!("CoA profile schema error: {e}"),
            )
            .with_status(422)
        })?;
        let digest = jcs_sha256_hex(&profile).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                format!("failed to hash CoA profile: {e}"),
            )
            .with_status(500)
        })?;
        profile.validate_with_digest(digest)
    }

    fn validate_with_digest(
        self,
        profile_sha256: String,
    ) -> Result<ValidatedCoaProfile, ProblemDetails> {
        if self.profile_id.trim().is_empty() || self.profile_version < 1 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                "profile_id must be non-empty and profile_version >= 1",
            )
            .with_status(422));
        }
        if self.accounts.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                "CoA profile must contain at least one account",
            )
            .with_status(422));
        }

        let mut by_key: BTreeMap<(BookScope, String), usize> = BTreeMap::new();
        let mut bridge_books: BTreeSet<BookScope> = BTreeSet::new();
        for (idx, acc) in self.accounts.iter().enumerate() {
            if acc.code.trim().is_empty() || acc.name_i18n.is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.invalid_coa_profile",
                    format!("account at index {idx} has empty code or name_i18n"),
                )
                .with_status(422));
            }
            OffBalanceBridge::validate_account_classification(
                &acc.code,
                acc.account_class,
                acc.account_kind,
                acc.is_postable,
            )?;
            if acc.account_kind == AccountKind::OffBalanceBridge
                && !bridge_books.insert(acc.book_scope)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.duplicate_bridge_account",
                    format!(
                        "duplicate off-balance bridge role in book `{}`",
                        acc.book_scope.as_str()
                    ),
                )
                .with_status(422));
            }
            if by_key
                .insert((acc.book_scope, acc.code.clone()), idx)
                .is_some()
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.duplicate_account_code",
                    format!(
                        "duplicate account code `{}` in book `{}`",
                        acc.code,
                        acc.book_scope.as_str()
                    ),
                )
                .with_status(422));
            }
        }

        for (role, code) in &self.close_roles {
            if role.trim().is_empty() || code.trim().is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.invalid_coa_profile",
                    "closeRoles keys and account codes must be non-empty",
                )
                .with_status(422));
            }
            let found = by_key
                .get(&(self.default_book_scope, code.clone()))
                .or_else(|| by_key.get(&(BookScope::Shared, code.clone())))
                .copied();
            let Some(aidx) = found else {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.missing_close_role",
                    format!("closeRole `{role}` references missing account `{code}`"),
                )
                .with_status(422));
            };
            if !self.accounts[aidx].is_postable {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.missing_close_role",
                    format!("closeRole `{role}` references non-postable account `{code}`"),
                )
                .with_status(422));
            }
        }

        let mut parent_indices: Vec<Option<usize>> = Vec::with_capacity(self.accounts.len());
        for (idx, acc) in self.accounts.iter().enumerate() {
            if let Some(pcode) = &acc.parent_code {
                let found = by_key
                    .get(&(acc.book_scope, pcode.clone()))
                    .or_else(|| by_key.get(&(BookScope::Shared, pcode.clone())))
                    .copied();
                let Some(pidx) = found else {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.missing_parent_account",
                        format!("account `{}` references missing parent `{pcode}`", acc.code),
                    )
                    .with_status(422));
                };
                if pidx == idx {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.account_hierarchy_cycle",
                        format!("account `{}` cannot be its own parent", acc.code),
                    )
                    .with_status(422));
                }
                parent_indices.push(Some(pidx));
            } else {
                parent_indices.push(None);
            }
        }

        // 3-color DFS for cycle detection & parent-first topological ordering.
        // 0 = unvisited, 1 = visiting, 2 = visited
        let mut color = vec![0u8; self.accounts.len()];
        let mut order: Vec<usize> = Vec::with_capacity(self.accounts.len());
        let mut paths: Vec<String> = vec![String::new(); self.accounts.len()];

        fn visit(
            u: usize,
            accounts: &[CoaProfileAccount],
            parent_indices: &[Option<usize>],
            color: &mut [u8],
            order: &mut Vec<usize>,
            paths: &mut [String],
        ) -> Result<(), ProblemDetails> {
            match color[u] {
                2 => return Ok(()),
                1 => {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.account_hierarchy_cycle",
                        format!("cycle detected at account `{}`", accounts[u].code),
                    )
                    .with_status(422));
                }
                _ => {}
            }
            color[u] = 1;
            let path = if let Some(p) = parent_indices[u] {
                visit(p, accounts, parent_indices, color, order, paths)?;
                format!("{}{}/", paths[p], accounts[p].code)
            } else {
                String::from("/")
            };
            paths[u] = path;
            color[u] = 2;
            order.push(u);
            Ok(())
        }

        for i in 0..self.accounts.len() {
            visit(
                i,
                &self.accounts,
                &parent_indices,
                &mut color,
                &mut order,
                &mut paths,
            )?;
        }

        let mut ordered_accounts = Vec::with_capacity(order.len());
        for idx in order {
            let acc = self.accounts[idx].clone();
            let name_i18n_jcs = canonicalize_jcs_string(&acc.name_i18n).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.ledger.invalid_coa_profile",
                    format!("failed to canonicalize name_i18n for `{}`: {e}", acc.code),
                )
                .with_status(500)
            })?;
            let subkonto_schema_jcs = acc.subkonto_schema.to_jcs_string()?;
            ordered_accounts.push(PreparedCoaAccount {
                account: acc,
                parent_path: paths[idx].clone(),
                name_i18n_jcs,
                subkonto_schema_jcs,
            });
        }

        Ok(ValidatedCoaProfile {
            profile: self,
            profile_sha256,
            ordered_accounts,
        })
    }

    /// Builds a verified `account_code -> BookScope` transfer map from canonical CoA profiles.
    ///
    /// Excludes the shared technical bridge (`000.OB`) so cross-book migrations do not reassign
    /// ambiguous bridge codes unless explicitly provided; aborts if two profiles conflict on any
    /// non-bridge account code.
    pub fn verified_book_scope_map(
        profiles_jcs: &[&str],
    ) -> Result<BTreeMap<String, BookScope>, ProblemDetails> {
        let mut map: BTreeMap<String, BookScope> = BTreeMap::new();
        for raw in profiles_jcs {
            let validated = Self::parse_strict_jcs(raw)?;
            for prep in validated.ordered_accounts {
                let acc = prep.account;
                if acc.account_kind == AccountKind::OffBalanceBridge {
                    continue;
                }
                if let Some(&prev) = map.get(&acc.code)
                    && prev != acc.book_scope
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.coa_migration_conflict",
                        format!(
                            "ERR_COA_MIGRATION_CONFLICT: conflicting book_scope for `{}` (`{prev}` vs `{}`)",
                            acc.code, acc.book_scope
                        ),
                    )
                    .with_status(422));
                }
                map.insert(acc.code, acc.book_scope);
            }
        }
        Ok(map)
    }
}
