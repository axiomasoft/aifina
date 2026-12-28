//! PostgreSQL 19 [`CoaRepository`] implementation (profile headers, account identities, lookups).

use aifina_core::{
    AccountId, BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_ledger::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, CoaProfileRecord, FxRevalMode,
    NewAccountIdentity, ReportingRole,
};
use aifina_ledger::domain::dimensions::{HotSlotCode, SubkontoSchema};
use aifina_ledger::ports::coa::CoaRepository;
use sqlx::Row;

use super::{PgCoaRepository, db_err, invalid};

pub(super) fn decode_account_version_row(
    row: &sqlx::postgres::PgRow,
) -> Result<AccountVersion, ProblemDetails> {
    let id_s: String = row.try_get(0).map_err(db_err)?;
    let acc_id_s: String = row.try_get(1).map_err(db_err)?;
    let book_s: String = row.try_get(2).map_err(db_err)?;
    let code: String = row.try_get(3).map_err(db_err)?;
    let name_i18n_jcs: String = row.try_get(4).map_err(db_err)?;
    let parent_path: String = row.try_get(5).map_err(db_err)?;
    let class_s: String = row.try_get(6).map_err(db_err)?;
    let kind_s: String = row.try_get(7).map_err(db_err)?;
    let is_postable: bool = row.try_get(8).map_err(db_err)?;
    let disallow_negative_balance: bool = row.try_get(9).map_err(db_err)?;
    let is_tax_tracked: bool = row.try_get(10).map_err(db_err)?;
    let fx_s: String = row.try_get(11).map_err(db_err)?;
    let deferred_tax_category: String = row.try_get(12).map_err(db_err)?;
    let subkonto_raw: String = row.try_get(13).map_err(db_err)?;
    let role_s: String = row.try_get(14).map_err(db_err)?;
    let valid_from_s: String = row.try_get(15).map_err(db_err)?;
    let valid_to_s: Option<String> = row.try_get(16).map_err(db_err)?;
    let recorded_at_ms: i64 = row.try_get(17).map_err(db_err)?;
    let superseded_at_ms: Option<i64> = row.try_get(18).map_err(db_err)?;
    let superseded_by_s: Option<String> = row.try_get(19).map_err(db_err)?;

    Ok(AccountVersion {
        id: PrefixedUlid::parse(&id_s).map_err(invalid)?,
        account_id: AccountId::parse(&acc_id_s).map_err(invalid)?,
        book_scope: BookScope::parse(&book_s)?,
        code,
        name_i18n_jcs,
        parent_path,
        account_class: AccountClass::parse(&class_s)?,
        account_kind: AccountKind::parse(&kind_s)?,
        is_postable,
        disallow_negative_balance,
        is_tax_tracked,
        fx_reval_mode: FxRevalMode::parse(&fx_s)?,
        deferred_tax_category,
        subkonto_schema: SubkontoSchema::parse_json(&subkonto_raw)?,
        reporting_role: ReportingRole::parse(&role_s)?,
        valid: ValidInterval {
            valid_from: BusinessDate::parse(&valid_from_s).map_err(invalid)?,
            valid_to: valid_to_s
                .as_deref()
                .map(BusinessDate::parse)
                .transpose()
                .map_err(invalid)?,
        },
        recorded_at_ms,
        superseded_at_ms,
        superseded_by_id: superseded_by_s
            .as_deref()
            .map(PrefixedUlid::parse)
            .transpose()
            .map_err(invalid)?,
    })
}

impl CoaRepository for PgCoaRepository<'_> {
    async fn ensure_coa_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        let ready: bool = sqlx::query_scalar(include_str!(
            "../../../sql/coa_dimensions/queries/schema_ready.sql"
        ))
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db_err)?;
        if !ready {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.coa_schema_not_migrated",
                "CoA & dimensions Data Plane migration has not been applied",
            )
            .with_status(503));
        }
        Ok(())
    }

    async fn find_profile(
        &mut self,
        ctx: &TenantCtx,
        profile_id: &str,
    ) -> Result<Option<CoaProfileRecord>, ProblemDetails> {
        let row = sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/find_profile.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(profile_id)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;

        let Some(r) = row else {
            return Ok(None);
        };
        let book_s: String = r.try_get(1).map_err(db_err)?;
        Ok(Some(CoaProfileRecord {
            profile_id: r.try_get(0).map_err(db_err)?,
            book_scope: BookScope::parse(&book_s)?,
            profile_version: r.try_get(2).map_err(db_err)?,
            profile_sha256: r.try_get(3).map_err(db_err)?,
            installed_at_ms: r.try_get(4).map_err(db_err)?,
            updated_at_ms: r.try_get(5).map_err(db_err)?,
        }))
    }

    async fn upsert_profile(
        &mut self,
        ctx: &TenantCtx,
        record: &CoaProfileRecord,
    ) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/upsert_profile.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(&record.profile_id)
        .bind(record.book_scope.as_str())
        .bind(record.profile_version)
        .bind(&record.profile_sha256)
        .bind(record.installed_at_ms)
        .bind(record.updated_at_ms)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn save_profile_close_roles(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        roles_jcs: &str,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let id = PrefixedUlid::generate("set").map_err(invalid)?;
        let key = format!("coa.profile.close_roles.{}", book_scope.as_str());
        sqlx::query(
            "INSERT INTO public.org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
             VALUES ($1,$2,$3,$4,$5,'json',1,$3) \
             ON CONFLICT (org_id,key) DO UPDATE SET value=EXCLUDED.value,declaration_version=public.org_setting.declaration_version+1,updated_at=EXCLUDED.updated_at",
        )
        .bind(id.as_str())
        .bind(ctx.org_id.as_str())
        .bind(now_ms)
        .bind(&key)
        .bind(roles_jcs)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn find_or_create_account(
        &mut self,
        ctx: &TenantCtx,
        identity: &NewAccountIdentity,
    ) -> Result<(AccountId, bool), ProblemDetails> {
        let candidate = AccountId::generate();
        let inserted = sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/insert_account_ignore.sql"
        ))
        .bind(candidate.as_str())
        .bind(ctx.org_id.as_str())
        .bind(identity.created_at_ms)
        .bind(&identity.code)
        .bind(identity.book_scope.as_str())
        .bind(identity.kind.as_str())
        .bind(identity.currency.as_str())
        .bind(identity.opened_on.to_string())
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?
        .rows_affected();

        if inserted == 1 {
            return Ok((candidate, true));
        }
        let existing_id: String = sqlx::query_scalar(include_str!(
            "../../../sql/coa_dimensions/queries/find_account_id.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(identity.book_scope.as_str())
        .bind(&identity.code)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok((AccountId::parse(&existing_id).map_err(invalid)?, false))
    }

    async fn find_account_identity(
        &mut self,
        ctx: &TenantCtx,
        account_id: &AccountId,
    ) -> Result<Option<(BookScope, String)>, ProblemDetails> {
        let row: Option<(String, String)> = sqlx::query_as(include_str!(
            "../../../sql/coa_dimensions/queries/find_account_identity.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(account_id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        match row {
            Some((book_s, code)) => Ok(Some((BookScope::parse(&book_s)?, code))),
            None => Ok(None),
        }
    }

    async fn resolve_account_by_code(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        code: &str,
        slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        let row = sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/version_as_of_by_code.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(book_scope.as_str())
        .bind(code)
        .bind(slice.valid_on.to_string())
        .bind(slice.known_at_ms)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        row.as_ref().map(decode_account_version_row).transpose()
    }

    async fn resolve_version_by_id(
        &mut self,
        ctx: &TenantCtx,
        version_id: &PrefixedUlid,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        Ok(self
            .fetch_versions(ctx, &[version_id.as_str()])
            .await?
            .pop())
    }

    async fn list_active_versions(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        slice: TemporalSlice,
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        let rows = sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/list_active_versions.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(book_scope.as_str())
        .bind(slice.valid_on.to_string())
        .bind(slice.known_at_ms)
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        rows.iter().map(decode_account_version_row).collect()
    }

    async fn verify_hot_slot_target_owned(
        &mut self,
        ctx: &TenantCtx,
        slot: HotSlotCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        let sql = match slot {
            HotSlotCode::Party => {
                include_str!("../../../sql/coa_dimensions/queries/check_party_owned.sql")
            }
            HotSlotCode::Contract => {
                include_str!("../../../sql/coa_dimensions/queries/check_contract_owned.sql")
            }
            HotSlotCode::Direction => {
                include_str!("../../../sql/coa_dimensions/queries/check_direction_owned.sql")
            }
            HotSlotCode::Article => {
                include_str!("../../../sql/coa_dimensions/queries/check_article_owned.sql")
            }
        };
        sqlx::query_scalar::<_, bool>(sql)
            .bind(ctx.org_id.as_str())
            .bind(target.as_str())
            .fetch_one(&mut *self.conn)
            .await
            .map_err(db_err)
    }
}

impl PgCoaRepository<'_> {
    async fn fetch_versions(
        &mut self,
        ctx: &TenantCtx,
        ids: &[&str],
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        const SQL: &str = include_str!("../../../sql/coa_dimensions/queries/version_by_id.sql");
        sqlx::query(SQL)
            .bind(ctx.org_id.as_str())
            .bind(ids)
            .fetch_all(&mut *self.conn)
            .await
            .map_err(db_err)?
            .iter()
            .map(decode_account_version_row)
            .collect()
    }

    pub(crate) async fn posting_versions(
        &mut self,
        ctx: &TenantCtx,
        ids: &std::collections::BTreeSet<PrefixedUlid>,
        missing: impl FnOnce(&'static str) -> ProblemDetails,
    ) -> Result<aifina_ledger::ports::journal::AccountVersions, ProblemDetails> {
        let keys = ids.iter().map(PrefixedUlid::as_str).collect::<Vec<_>>();
        let rows = self.fetch_versions(ctx, &keys).await?;
        if rows.len() != keys.len() {
            return Err(missing("unknown account version"));
        }
        Ok(rows
            .into_iter()
            .map(|version| (version.id.clone(), version))
            .collect())
    }
}
