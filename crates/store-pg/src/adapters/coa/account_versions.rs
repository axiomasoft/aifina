//! PostgreSQL 19 [`TemporalRepository<AccountId, AccountVersion>`] implementation (reusing P3.1 port).

use aifina_core::{
    AccountId, PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_ledger::domain::coa::AccountVersion;
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ports::ports::temporal::TemporalRepository;

use super::profiles::decode_account_version_row;
use super::{PgCoaRepository, db_err, invalid};

impl TemporalRepository<AccountId, AccountVersion> for PgCoaRepository<'_> {
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &AccountId,
        slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        let row = sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/version_as_of_by_account.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(key.as_str())
        .bind(slice.valid_on.to_string())
        .bind(slice.known_at_ms)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        row.as_ref().map(decode_account_version_row).transpose()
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
            let affected = sqlx::query(include_str!(
                "../../../sql/coa_dimensions/queries/supersede_account_version.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(key.as_str())
            .bind(prev.as_str())
            .bind(now_ms)
            .bind(id.as_str())
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?
            .rows_affected();
            if affected != 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.version_conflict",
                    "Account version has already been superseded",
                )
                .with_status(409));
            }
        }

        let subkonto_jcs = value.subkonto_schema.to_jcs_string()?;
        sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/insert_account_version.sql"
        ))
        .bind(id.as_str())
        .bind(ctx.org_id.as_str())
        .bind(now_ms)
        .bind(key.as_str())
        .bind(&value.code)
        .bind(value.account_class.as_str())
        .bind(value.account_kind.as_str())
        .bind(value.is_postable)
        .bind(&value.name_i18n_jcs)
        .bind(&value.parent_path)
        .bind(valid.valid_from.to_string())
        .bind(valid.valid_to.map(|d| d.to_string()))
        .bind(now_ms)
        .bind(value.disallow_negative_balance)
        .bind(value.is_tax_tracked)
        .bind(value.fx_reval_mode.as_str())
        .bind(&value.deferred_tax_category)
        .bind(subkonto_jcs)
        .bind(value.reporting_role.as_str())
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}
