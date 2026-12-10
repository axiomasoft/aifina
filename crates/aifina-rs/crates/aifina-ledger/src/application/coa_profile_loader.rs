//! Universal idempotent Chart of Accounts profile loader & account version workflows.
//!
//! 100% jurisdiction-agnostic: loads any canonical RFC 8785 JCS profile through [`CoaRepository`]
//! inside the caller's transaction (`0` country branches in Rust).

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use serde::{Deserialize, Serialize};

use crate::domain::coa::{
    AccountPolicyValidator, AccountVersion, BookScope, CoaProfile, CoaProfileRecord,
    CorrespondencePair, LegInput, NewAccountIdentity, ValidatedEntrySummary,
};
use crate::ports::coa::CoaRepository;
use crate::ports::dimensions::DimensionSetRepository;

/// Validated operational configuration for [`CoaProfileLoader`].
#[derive(Debug, Clone)]
pub struct CoaLoaderConfig {
    /// Upper bound on accounts in a single profile import.
    max_accounts_per_profile: NonZeroUsize,
}

impl CoaLoaderConfig {
    /// Constructs a validated loader configuration.
    pub fn new(max_accounts_per_profile: usize) -> Result<Self, ProblemDetails> {
        let max_accounts_per_profile =
            NonZeroUsize::new(max_accounts_per_profile).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.invalid_config",
                    "max_accounts_per_profile must be > 0",
                )
                .with_status(400)
            })?;
        Ok(Self {
            max_accounts_per_profile,
        })
    }

    /// Maximum allowed accounts per profile.
    #[must_use]
    pub const fn max_accounts_per_profile(&self) -> usize {
        self.max_accounts_per_profile.get()
    }
}

/// Deterministic summary returned by [`CoaProfileLoader::bootstrap_organization_coa`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoaBootstrapResult {
    /// Installed profile identifier.
    pub profile_id: String,
    /// Installed profile version.
    pub profile_version: i64,
    /// Canonical JCS SHA-256 digest of the profile.
    pub profile_sha256: String,
    /// Book scope of the installed profile.
    pub book_scope: BookScope,
    /// Number of newly created `fin_account` identities.
    pub accounts_created: usize,
    /// Number of preserved existing `fin_account` identities.
    pub accounts_preserved: usize,
    /// Number of new `fin_account_version` slices appended.
    pub versions_appended: usize,
    /// Map of account code -> stable `AccountId` for caller inspection.
    pub account_ids: BTreeMap<String, AccountId>,
}

/// Application service orchestrating declarative CoA profile bootstrap and version management.
pub struct CoaProfileLoader<'a, R> {
    repo: &'a mut R,
    config: &'a CoaLoaderConfig,
    extend_stock_v2: bool,
}

impl<'a, R: CoaRepository> CoaProfileLoader<'a, R> {
    /// Binds a transaction-scoped [`CoaRepository`] and operational [`CoaLoaderConfig`].
    pub fn new(repo: &'a mut R, config: &'a CoaLoaderConfig) -> Self {
        Self {
            repo,
            config,
            extend_stock_v2: false,
        }
    }

    /// Require the installed stock v2 header and all of its dated definitions.
    pub fn require_stock_v2(mut self, required: bool) -> Self {
        self.extend_stock_v2 = required;
        self
    }

    /// Universally and idempotently installs any canonical RFC 8785 JCS CoA profile inside the
    /// caller's transaction.
    ///
    /// - Re-importing the same profile preserves all existing `AccountId` and version IDs.
    /// - Importing a newer profile version supersedes only modified accounts for new slices,
    ///   preserving historical version slices for past dates / red storno.
    pub async fn bootstrap_organization_coa(
        &mut self,
        ctx: &TenantCtx,
        profile_jcs: &str,
        currency: CurrencyCode,
        effective_on: BusinessDate,
        now_ms: i64,
    ) -> Result<CoaBootstrapResult, ProblemDetails> {
        self.repo.ensure_coa_schema_ready().await?;
        let validated = CoaProfile::parse_strict_jcs(profile_jcs)?;
        if validated.ordered_accounts.len() > self.config.max_accounts_per_profile() {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.coa_profile_too_large",
                format!(
                    "profile contains {} accounts, limit is {}",
                    validated.ordered_accounts.len(),
                    self.config.max_accounts_per_profile()
                ),
            )
            .with_status(422));
        }

        let mismatch = || {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_coa_profile",
                "Stock management chart differs at the requested posting date",
            )
            .with_status(409)
        };
        if self.extend_stock_v2 {
            if profile_jcs != crate::domain::coa::MGMT_BASELINE_PROFILE_JCS {
                return Err(mismatch());
            }
            let mut prior = validated.profile.clone();
            prior.profile_version = 2;
            prior
                .accounts
                .retain(|a| !matches!(a.code.as_str(), "M.CASH_IN_TRANSIT" | "M.DEFERRED_REV"));
            let digest = aifina_core::jcs_sha256_hex(&prior).map_err(|_| mismatch())?;
            if !self
                .repo
                .find_profile(ctx, &prior.profile_id)
                .await?
                .is_some_and(|p| {
                    p.profile_version == 2
                        && p.profile_sha256 == digest
                        && p.book_scope == prior.default_book_scope
                })
            {
                return Err(mismatch());
            }
        }
        let slice = TemporalSlice {
            valid_on: effective_on,
            known_at_ms: now_ms,
        };
        let mut accounts_created = 0usize;
        let mut accounts_preserved = 0usize;
        let mut versions_appended = 0usize;
        let mut account_ids = BTreeMap::new();

        for prep in &validated.ordered_accounts {
            let acc = &prep.account;
            let identity = NewAccountIdentity {
                code: acc.code.clone(),
                book_scope: acc.book_scope,
                kind: acc.account_kind,
                currency,
                opened_on: effective_on,
                created_at_ms: now_ms,
            };
            let (account_id, created) = self.repo.find_or_create_account(ctx, &identity).await?;
            if created {
                accounts_created += 1;
            } else {
                accounts_preserved += 1;
            }
            account_ids.insert(acc.code.clone(), account_id.clone());

            let existing = self.repo.as_of(ctx, &account_id, slice).await?;
            let unchanged = existing.as_ref().is_some_and(|cur| {
                cur.code == acc.code
                    && cur.name_i18n_jcs == prep.name_i18n_jcs
                    && cur.parent_path == prep.parent_path
                    && cur.account_class == acc.account_class
                    && cur.account_kind == acc.account_kind
                    && cur.is_postable == acc.is_postable
                    && cur.disallow_negative_balance == acc.disallow_negative_balance
                    && cur.is_tax_tracked == acc.is_tax_tracked
                    && cur.fx_reval_mode == acc.fx_reval_mode
                    && cur.deferred_tax_category == acc.deferred_tax_category
                    && cur.subkonto_schema == acc.subkonto_schema
                    && cur.reporting_role == acc.reporting_role
            });
            if self.extend_stock_v2 {
                let added = matches!(acc.code.as_str(), "M.CASH_IN_TRANSIT" | "M.DEFERRED_REV");
                if (added && !created) || (!added && !unchanged) {
                    return Err(mismatch());
                }
            }
            if unchanged {
                continue;
            }

            let new_version_id = PrefixedUlid::generate("acv").map_err(|e| {
                ProblemDetails::from_code("aifina.ledger.id_generation_failed", e.to_string())
                    .with_status(500)
            })?;
            let inherited_valid_to = existing.as_ref().and_then(|cur| cur.valid.valid_to);
            let valid = ValidInterval {
                valid_from: effective_on,
                valid_to: inherited_valid_to,
            };
            let version = AccountVersion {
                id: new_version_id.clone(),
                account_id: account_id.clone(),
                book_scope: acc.book_scope,
                code: acc.code.clone(),
                name_i18n_jcs: prep.name_i18n_jcs.clone(),
                parent_path: prep.parent_path.clone(),
                account_class: acc.account_class,
                account_kind: acc.account_kind,
                is_postable: acc.is_postable,
                disallow_negative_balance: acc.disallow_negative_balance,
                is_tax_tracked: acc.is_tax_tracked,
                fx_reval_mode: acc.fx_reval_mode,
                deferred_tax_category: acc.deferred_tax_category.clone(),
                subkonto_schema: acc.subkonto_schema.clone(),
                reporting_role: acc.reporting_role,
                valid,
                recorded_at_ms: now_ms,
                superseded_at_ms: None,
                superseded_by_id: None,
            };
            let prev_id = existing.as_ref().map(|v| &v.id);
            self.repo
                .append_version(
                    ctx,
                    &account_id,
                    &new_version_id,
                    prev_id,
                    valid,
                    now_ms,
                    &version,
                )
                .await?;
            versions_appended += 1;

            // Preserve the historical prefix `[cur.valid_from, effective_on)` as an active
            // non-overlapping slice so prior-period postings validated after the import still
            // resolve the policy that was effective before `effective_on`.
            if let Some(cur) = existing
                && cur.valid.valid_from < effective_on
            {
                let hist_id = PrefixedUlid::generate("acv").map_err(|e| {
                    ProblemDetails::from_code("aifina.ledger.id_generation_failed", e.to_string())
                        .with_status(500)
                })?;
                let hist_valid = ValidInterval {
                    valid_from: cur.valid.valid_from,
                    valid_to: Some(effective_on),
                };
                let hist_version = AccountVersion {
                    id: hist_id.clone(),
                    valid: hist_valid,
                    recorded_at_ms: now_ms,
                    superseded_at_ms: None,
                    superseded_by_id: None,
                    ..cur
                };
                self.repo
                    .append_version(
                        ctx,
                        &account_id,
                        &hist_id,
                        None,
                        hist_valid,
                        now_ms,
                        &hist_version,
                    )
                    .await?;
                versions_appended += 1;
            }
        }

        let existing_profile = self
            .repo
            .find_profile(ctx, &validated.profile.profile_id)
            .await?;
        let installed_at_ms = existing_profile.map_or(now_ms, |p| p.installed_at_ms);
        let record = CoaProfileRecord {
            profile_id: validated.profile.profile_id.clone(),
            book_scope: validated.profile.default_book_scope,
            profile_version: validated.profile.profile_version,
            profile_sha256: validated.profile_sha256.clone(),
            installed_at_ms,
            updated_at_ms: now_ms,
        };
        self.repo.upsert_profile(ctx, &record).await?;
        if !validated.profile.close_roles.is_empty() {
            let roles_jcs = aifina_core::canonicalize_jcs_string(&validated.profile.close_roles)
                .map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.ledger.invalid_coa_profile",
                        format!("failed to canonicalize closeRoles: {e}"),
                    )
                    .with_status(500)
                })?;
            self.repo
                .save_profile_close_roles(ctx, record.book_scope, &roles_jcs, now_ms)
                .await?;
        }

        Ok(CoaBootstrapResult {
            profile_id: record.profile_id,
            profile_version: record.profile_version,
            profile_sha256: record.profile_sha256,
            book_scope: record.book_scope,
            accounts_created,
            accounts_preserved,
            versions_appended,
            account_ids,
        })
    }
}

impl<'a, R: CoaRepository + DimensionSetRepository> CoaProfileLoader<'a, R> {
    /// Validates a candidate entry against live persisted account versions on `occurred_on`
    /// and verifies tenant ownership of all referenced hot-slot and extra-dimension targets.
    pub async fn validate_entry_against_coa(
        &mut self,
        ctx: &TenantCtx,
        entry_book: BookScope,
        occurred_on: BusinessDate,
        known_at_ms: i64,
        legs: &[LegInput],
        corr_pairs: &[CorrespondencePair],
    ) -> Result<ValidatedEntrySummary, ProblemDetails> {
        self.repo.ensure_coa_schema_ready().await?;
        let slice = TemporalSlice {
            valid_on: occurred_on,
            known_at_ms,
        };
        let mut versions = BTreeMap::new();
        for leg in legs {
            let av = self
                .repo
                .resolve_version_by_id(ctx, &leg.account_version_id)
                .await?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.ledger.account_version_missing",
                        format!(
                            "ERR_ACCOUNT_VERSION_MISSING: account version `{}` not found",
                            leg.account_version_id
                        ),
                    )
                    .with_status(422)
                })?;
            if !av
                .valid
                .visible(slice, av.recorded_at_ms, av.superseded_at_ms)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.account_version_not_effective",
                    format!(
                        "ERR_ACCOUNT_VERSION_NOT_EFFECTIVE: version `{}` of `{}` is not active on {}",
                        av.id, av.code, occurred_on
                    ),
                )
                .with_status(422));
            }
            for (slot, target) in leg.hot_slots.populated_targets() {
                if !self
                    .repo
                    .verify_hot_slot_target_owned(ctx, slot, &target)
                    .await?
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.foreign_dimension_target",
                        format!(
                            "ERR_FOREIGN_DIMENSION_TARGET: {} target `{}` does not belong to current org",
                            slot.as_str(),
                            target
                        ),
                    )
                    .with_status(422));
                }
            }
            for (&dim_type, target) in &leg.extra_dims {
                if !self
                    .repo
                    .verify_extra_dim_target_owned(ctx, dim_type, target)
                    .await?
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.foreign_dimension_target",
                        format!(
                            "ERR_FOREIGN_DIMENSION_TARGET: {} target `{}` does not belong to current org",
                            dim_type.as_str(),
                            target
                        ),
                    )
                    .with_status(422));
                }
            }
            versions.insert(av.id.clone(), av);
        }
        AccountPolicyValidator::validate_entry_legs(entry_book, legs, &versions, corr_pairs)
    }
}
