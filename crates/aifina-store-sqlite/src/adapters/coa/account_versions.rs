//! SQLite 3.54+ STRICT [`TemporalRepository<AccountId, AccountVersion>`] implementation.

use aifina_core::{
    AccountId, PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_ledger::domain::coa::AccountVersion;
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ports::ports::temporal::TemporalRepository;
use rusqlite::OptionalExtension;

use super::profiles::decode_account_version_row;
use super::{SqliteCoaRepository, db_err, invalid};

impl TemporalRepository<AccountId, AccountVersion> for SqliteCoaRepository<'_> {
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &AccountId,
        slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        let row = self
            .conn
            .query_row(
                include_str!("../../../sql/coa_dimensions/queries/version_as_of_by_account.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    key.as_str(),
                    slice.valid_on.to_string(),
                    slice.known_at_ms,
                ],
                decode_account_version_row,
            )
            .optional()
            .map_err(db_err)?;
        row.transpose()
    }

    async fn append_version(
        &mut self,
        ctx: &TenantCtx,
        key: &AccountId,
        id: &PrefixedUlid,
        previous: Option<&PrefixedUlid>,
        valid: ValidInterval,
        now_ms: i64,
        value: &AccountVersion,
    ) -> Result<(), ProblemDetails> {
        if !valid.is_valid() || previous == Some(id) {
            return Err(invalid("invalid account version interval or successor"));
        }
        let (actual_scope, actual_code) =
            self.find_account_identity(ctx, key).await?.ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.account_identity_mismatch",
                    format!("ERR_ACCOUNT_IDENTITY_MISMATCH: account `{key}` not found"),
                )
                .with_status(422)
            })?;
        if actual_scope != value.book_scope {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.book_scope_mismatch",
                format!(
                    "ERR_BOOK_SCOPE_MISMATCH: account `{key}` belongs to `{actual_scope}`, not `{}`",
                    value.book_scope
                ),
            )
            .with_status(422));
        }
        if actual_code != value.code {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.account_identity_mismatch",
                format!(
                    "ERR_ACCOUNT_IDENTITY_MISMATCH: account `{key}` has code `{actual_code}`, not `{}`",
                    value.code
                ),
            )
            .with_status(422));
        }
        if let Some(prev) = previous {
            let affected = self
                .conn
                .execute(
                    include_str!(
                        "../../../sql/coa_dimensions/queries/supersede_account_version.sql"
                    ),
                    rusqlite::params![
                        ctx.org_id.as_str(),
                        key.as_str(),
                        prev.as_str(),
                        now_ms,
                        id.as_str(),
                    ],
                )
                .map_err(db_err)?;
            if affected != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.version_conflict",
                    "Account version has already been superseded",
                )
                .with_status(409));
            }
        }

        let subkonto_jcs = value.subkonto_schema.to_jcs_string()?;
        self.conn
            .execute(
                include_str!("../../../sql/coa_dimensions/queries/insert_account_version.sql"),
                rusqlite::params![
                    id.as_str(),
                    ctx.org_id.as_str(),
                    now_ms,
                    key.as_str(),
                    &value.code,
                    value.account_class.as_str(),
                    value.account_kind.as_str(),
                    i64::from(value.is_postable),
                    &value.name_i18n_jcs,
                    &value.parent_path,
                    valid.valid_from.to_string(),
                    valid.valid_to.map(|d| d.to_string()),
                    now_ms,
                    i64::from(value.disallow_negative_balance),
                    i64::from(value.is_tax_tracked),
                    value.fx_reval_mode.as_str(),
                    &value.deferred_tax_category,
                    subkonto_jcs,
                    value.reporting_role.as_str(),
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }
}
