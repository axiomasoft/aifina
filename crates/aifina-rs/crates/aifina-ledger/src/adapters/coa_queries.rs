//! Typed semantic query selectors & parser for Chart of Accounts and `BLAKE3` dimension sets.

use aifina_core::{
    PrefixedUlid, ProblemDetails, domain::temporal::TemporalSlice, scan_json_strict,
};
use serde::Deserialize;

use crate::domain::coa::BookScope;
use crate::domain::dimensions::ExtraDimTypeCode;

/// Typed semantic query selectors for Chart of Accounts and dimension sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoaQuery {
    /// Resolve active `AccountVersion` by `(book_scope, code)` at `TemporalSlice`.
    AccountAsOf {
        /// Book scope.
        book_scope: BookScope,
        /// Account code.
        code: String,
        /// Bitemporal slice coordinates.
        slice: TemporalSlice,
    },
    /// Active trial-balance visible accounts for `book_scope` at `slice` (excludes `000.OB`).
    TrialBalanceAccounts {
        /// Book scope.
        book_scope: BookScope,
        /// Bitemporal slice coordinates.
        slice: TemporalSlice,
    },
    /// Fetch a persisted `fin_dimension_set` by ID.
    DimensionSetById(PrefixedUlid),
    /// Reverse lookup of `fin_dimension_set` IDs referencing `(dim_type_code, target_ulid)`.
    DimensionSetsByTarget {
        /// Extra dimension type code.
        dim_type: ExtraDimTypeCode,
        /// Target ULID.
        target_ulid: PrefixedUlid,
    },
    /// Fetch installed CoA profile header by `profile_id`.
    ProfileCurrent(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountAsOfFilters {
    book_scope: BookScope,
    code: String,
    slice: TemporalSlice,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrialBalanceFilters {
    book_scope: BookScope,
    slice: TemporalSlice,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DimensionSetIdFilters {
    dimension_set_id: PrefixedUlid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DimensionSetTargetFilters {
    dim_type_code: ExtraDimTypeCode,
    target_ulid: PrefixedUlid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProfileCurrentFilters {
    profile_id: String,
}

/// Resolves a CoA / dimensions semantic query view key to its authorization capability.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    match key {
        "coa.account.as_of"
        | "coa.trial_balance.accounts"
        | "coa.dimension_set.get"
        | "coa.dimension_set.by_target"
        | "coa.profile.current" => Some("ledger.coa.read"),
        _ => None,
    }
}

/// Decodes a CoA / dimensions semantic query view selector from strict JSON filters.
pub fn parse_query(key: &str, filters_json: &str) -> Result<Option<CoaQuery>, ProblemDetails> {
    fn decode<T: for<'de> Deserialize<'de>>(raw: &str, key: &str) -> Result<T, ProblemDetails> {
        scan_json_strict(raw.as_bytes()).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", format!("{key}: {e}"))
                .with_status(400)
        })?;
        serde_json::from_str(raw).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", format!("{key}: {e}"))
                .with_status(400)
        })
    }

    Ok(Some(match key {
        "coa.account.as_of" => {
            let f: AccountAsOfFilters = decode(filters_json, key)?;
            CoaQuery::AccountAsOf {
                book_scope: f.book_scope,
                code: f.code,
                slice: f.slice,
            }
        }
        "coa.trial_balance.accounts" => {
            let f: TrialBalanceFilters = decode(filters_json, key)?;
            CoaQuery::TrialBalanceAccounts {
                book_scope: f.book_scope,
                slice: f.slice,
            }
        }
        "coa.dimension_set.get" => {
            let f: DimensionSetIdFilters = decode(filters_json, key)?;
            CoaQuery::DimensionSetById(f.dimension_set_id)
        }
        "coa.dimension_set.by_target" => {
            let f: DimensionSetTargetFilters = decode(filters_json, key)?;
            CoaQuery::DimensionSetsByTarget {
                dim_type: f.dim_type_code,
                target_ulid: f.target_ulid,
            }
        }
        "coa.profile.current" => {
            let f: ProfileCurrentFilters = decode(filters_json, key)?;
            CoaQuery::ProfileCurrent(f.profile_id)
        }
        _ => return Ok(None),
    }))
}
