//! Typed CQRS command & query adapters for Chart of Accounts and `BLAKE3` dimension sets.
//!
//! Shared by HTTP (`aifina-api`), direct `PgCommandBus`/`PgSemanticQuery`, and native SQLite
//! (`aifina-client-bridge`). Zero `serde_json::Value` in public signatures (`L10`), zero country tokens (`L03`).

use std::collections::BTreeMap;

use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string,
    domain::temporal::{TemporalSlice, ValidInterval},
    scan_json_strict,
};
use serde::{Deserialize, Serialize};

use crate::application::coa_profile_loader::{CoaLoaderConfig, CoaProfileLoader};
use crate::application::intern_dimension_set::{Blake3DimensionSetService, DimensionSetConfig};
use crate::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, CorrespondencePair, FxRevalMode,
    LegInput, OffBalanceBridge, ReportingRole,
};
use crate::domain::dimensions::{ExtraDimTypeCode, InternedDimensionSet, SubkontoSchema};
use crate::ports::coa::CoaRepository;
use crate::ports::dimensions::DimensionSetRepository;

/// Default operational upper bound on accounts per CoA profile import.
pub const DEFAULT_MAX_PROFILE_ACCOUNTS: usize = 2048;

/// Command payload for `"coa.profile.bootstrap"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapCoaProfileCommand {
    /// Canonical RFC 8785 JCS JSON string of the declarative CoA profile.
    pub profile_jcs: String,
    /// Functional currency assigned to newly created `fin_account` identities.
    pub currency: CurrencyCode,
    /// Effective business date for new account version slices.
    pub effective_on: BusinessDate,
}

/// Command payload for `"coa.account.version.supersede"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SupersedeAccountVersionCommand {
    /// Target account identity (`acc_01J...`).
    pub account_id: AccountId,
    /// Explicit new version ID (`acv_01J...`) or generated when omitted.
    pub new_version_id: Option<PrefixedUlid>,
    /// Expected predecessor version ID to supersede (or `None` for initial slice).
    pub previous_version_id: Option<PrefixedUlid>,
    /// Account code (must match owning `fin_account.code`).
    pub code: String,
    /// Owning book scope.
    pub book_scope: BookScope,
    /// Localized account names map.
    pub name_i18n: BTreeMap<String, String>,
    /// Materialized hierarchy path.
    pub parent_path: String,
    /// Balance vs off-balance class.
    pub account_class: AccountClass,
    /// Account kind.
    pub account_kind: AccountKind,
    /// Postable flag.
    pub is_postable: bool,
    /// Negative balance ban flag.
    #[serde(default)]
    pub disallow_negative_balance: bool,
    /// Tax ledger tracking flag.
    #[serde(default)]
    pub is_tax_tracked: bool,
    /// FX revaluation policy.
    pub fx_reval_mode: FxRevalMode,
    /// Deferred tax classification tag.
    pub deferred_tax_category: String,
    /// Analytical dimension requirements.
    #[serde(default)]
    pub subkonto_schema: SubkontoSchema,
    /// Expanded statement presentation role.
    #[serde(default)]
    pub reporting_role: ReportingRole,
    /// Valid-time interval `[valid_from, valid_to)`.
    pub valid: ValidInterval,
}

/// Command payload for `"coa.dimension_set.intern"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InternDimensionSetCommand {
    /// Ordered or unordered list of `(dim_type_code, target_ulid)` pairs (`0..=16`).
    pub dimensions: Vec<RawDimensionPair>,
}

/// One raw `(dim_type_code, target_ulid)` entry in [`InternDimensionSetCommand`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RawDimensionPair {
    /// Registered extra dimension type code (`ITEM`, `WAREHOUSE`, ...).
    pub dim_type_code: String,
    /// Target prefixed ULID.
    pub target_ulid: String,
}

/// Response payload for `"coa.dimension_set.intern"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InternDimensionSetResult {
    /// Interned dimension set, or `None` when input was empty (`dimension_set_id = NULL`).
    pub dimension_set: Option<InternedDimensionSet>,
}

/// Command payload for `"coa.entry.validate"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValidateCoaEntryCommand {
    /// Book of the entry (`RSBU`, `MGMT`, `MGMT_ELIM`).
    pub book_code: BookScope,
    /// Effective posting date for account version lookup.
    pub occurred_on: BusinessDate,
    /// Candidate legs.
    pub legs: Vec<LegInput>,
    /// Optional explicit debit <-> credit correspondence pairs.
    #[serde(default)]
    pub corr_pairs: Vec<CorrespondencePair>,
}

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

/// Resolves a CoA / dimensions command key to its authorization capability.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        "coa.profile.bootstrap" | "coa.account.version.supersede" => Some("ledger.coa.manage"),
        "coa.dimension_set.intern" | "coa.entry.validate" => Some("ledger.entry.post"),
        _ => None,
    }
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

/// Dispatches a CoA / dimensions command inside the caller's transaction, returning
/// `Ok(Some(canonical_result_jcs))` if handled or `Ok(None)` if unknown to this module.
pub async fn dispatch<R: CoaRepository + DimensionSetRepository>(
    repo: &mut R,
    ctx: &TenantCtx,
    key: &str,
    payload_json: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    fn decode<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T, ProblemDetails> {
        scan_json_strict(raw.as_bytes()).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(400)
        })?;
        serde_json::from_str(raw).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(400)
        })
    }
    fn encode<T: Serialize>(value: &T) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(value).map_err(|e| {
            ProblemDetails::from_code("aifina.ledger.jcs_encode_error", e.to_string())
                .with_status(500)
        })
    }

    match key {
        "coa.profile.bootstrap" => {
            let cmd: BootstrapCoaProfileCommand = decode(payload_json)?;
            let config = CoaLoaderConfig::new(DEFAULT_MAX_PROFILE_ACCOUNTS)?;
            let res = CoaProfileLoader::new(repo, &config)
                .bootstrap_organization_coa(
                    ctx,
                    &cmd.profile_jcs,
                    cmd.currency,
                    cmd.effective_on,
                    now_ms,
                )
                .await?;
            Ok(Some(encode(&res)?))
        }
        "coa.account.version.supersede" => {
            let cmd: SupersedeAccountVersionCommand = decode(payload_json)?;
            repo.ensure_coa_schema_ready().await?;
            OffBalanceBridge::validate_account_classification(
                &cmd.code,
                cmd.account_class,
                cmd.account_kind,
                cmd.is_postable,
            )?;
            let new_id = match cmd.new_version_id {
                Some(id) => id,
                None => PrefixedUlid::generate("acv").map_err(|e| {
                    ProblemDetails::from_code("aifina.ledger.id_generation_failed", e.to_string())
                        .with_status(500)
                })?,
            };
            let name_i18n_jcs = encode(&cmd.name_i18n)?;
            let version = AccountVersion {
                id: new_id.clone(),
                account_id: cmd.account_id.clone(),
                book_scope: cmd.book_scope,
                code: cmd.code,
                name_i18n_jcs,
                parent_path: cmd.parent_path,
                account_class: cmd.account_class,
                account_kind: cmd.account_kind,
                is_postable: cmd.is_postable,
                disallow_negative_balance: cmd.disallow_negative_balance,
                is_tax_tracked: cmd.is_tax_tracked,
                fx_reval_mode: cmd.fx_reval_mode,
                deferred_tax_category: cmd.deferred_tax_category,
                subkonto_schema: cmd.subkonto_schema,
                reporting_role: cmd.reporting_role,
                valid: cmd.valid,
                recorded_at_ms: now_ms,
                superseded_at_ms: None,
                superseded_by_id: None,
            };
            repo.append_version(
                ctx,
                &cmd.account_id,
                &new_id,
                cmd.previous_version_id.as_ref(),
                cmd.valid,
                now_ms,
                &version,
            )
            .await?;
            Ok(Some(encode(&version)?))
        }
        "coa.dimension_set.intern" => {
            let cmd: InternDimensionSetCommand = decode(payload_json)?;
            let config = DimensionSetConfig::new(crate::domain::dimensions::MAX_EXTRA_DIMENSIONS)?;
            let raw_pairs: Vec<(String, String)> = cmd
                .dimensions
                .into_iter()
                .map(|p| (p.dim_type_code, p.target_ulid))
                .collect();
            let interned = Blake3DimensionSetService::new(repo, config)
                .intern_raw_pairs(ctx, &raw_pairs, now_ms)
                .await?;
            Ok(Some(encode(&InternDimensionSetResult {
                dimension_set: interned,
            })?))
        }
        "coa.entry.validate" => {
            let cmd: ValidateCoaEntryCommand = decode(payload_json)?;
            let config = CoaLoaderConfig::new(DEFAULT_MAX_PROFILE_ACCOUNTS)?;
            let summary = CoaProfileLoader::new(repo, &config)
                .validate_entry_against_coa(
                    ctx,
                    cmd.book_code,
                    cmd.occurred_on,
                    now_ms,
                    &cmd.legs,
                    &cmd.corr_pairs,
                )
                .await?;
            Ok(Some(encode(&summary)?))
        }
        _ => Ok(None),
    }
}
