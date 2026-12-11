//! Typed CQRS command & query adapters for Chart of Accounts and `BLAKE3` dimension sets.
//!
//! Shared by HTTP (`aifina-api`), direct `PgCommandBus`/`PgSemanticQuery`, and native SQLite
//! (`aifina-client-bridge`). Zero `serde_json::Value` in public signatures (`L10`), zero country tokens (`L03`).

use std::collections::BTreeMap;

use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string, domain::temporal::ValidInterval, scan_json_strict,
};
use serde::{Deserialize, Serialize};

pub use super::coa_queries::{CoaQuery, parse_query, query_ability};
use crate::application::coa_profile_loader::{CoaLoaderConfig, CoaProfileLoader};
use crate::application::intern_dimension_set::{Blake3DimensionSetService, DimensionSetConfig};
use crate::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, CorrespondencePair, FxRevalMode,
    LegInput, OffBalanceBridge, ReportingRole,
};
use crate::domain::dimensions::{InternedDimensionSet, SubkontoSchema};
use crate::ports::coa::CoaRepository;
use crate::ports::dimensions::DimensionSetRepository;

/// Default operational upper bound on accounts per CoA profile import.
pub const DEFAULT_MAX_PROFILE_ACCOUNTS: usize = 2048;

/// Command payload for `"coa.profile.bootstrap"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapCoaProfileCommand {
    /// Require the exact installed stock v2 predecessor for a guarded extension.
    #[serde(default)]
    pub require_stock_v2: bool,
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

/// Resolves a CoA / dimensions command key to its authorization capability.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        "coa.profile.bootstrap" | "coa.account.version.supersede" => Some("ledger.coa.manage"),
        "coa.dimension_set.intern" | "coa.entry.validate" => Some("ledger.entry.post"),
        _ => None,
    }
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
                .require_stock_v2(cmd.require_stock_v2)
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
            let (actual_scope, actual_code) = repo
                .find_account_identity(ctx, &cmd.account_id)
                .await?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.ledger.account_identity_mismatch",
                        format!(
                            "ERR_ACCOUNT_IDENTITY_MISMATCH: account `{}` not found",
                            cmd.account_id
                        ),
                    )
                    .with_status(422)
                })?;
            if actual_scope != cmd.book_scope {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.book_scope_mismatch",
                    format!(
                        "ERR_BOOK_SCOPE_MISMATCH: account `{}` belongs to `{actual_scope}`, not `{}`",
                        cmd.account_id, cmd.book_scope
                    ),
                )
                .with_status(422));
            }
            if actual_code != cmd.code {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.account_identity_mismatch",
                    format!(
                        "ERR_ACCOUNT_IDENTITY_MISMATCH: account `{}` has code `{actual_code}`, not `{}`",
                        cmd.account_id, cmd.code
                    ),
                )
                .with_status(422));
            }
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
            let version = AccountVersion {
                id: new_id.clone(),
                account_id: cmd.account_id.clone(),
                book_scope: actual_scope,
                code: actual_code,
                name_i18n_jcs: encode(&cmd.name_i18n)?,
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
