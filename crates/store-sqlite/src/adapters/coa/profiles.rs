//! SQLite 3.54+ STRICT [`CoaRepository`] implementation.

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
use rusqlite::{OptionalExtension, Row};

use super::{SqliteCoaRepository, db_err, invalid};

pub(super) fn decode_account_version_row(
    row: &Row<'_>,
) -> rusqlite::Result<Result<AccountVersion, ProblemDetails>> {
    let id_s: String = row.get(0)?;
    let acc_id_s: String = row.get(1)?;
    let book_s: String = row.get(2)?;
    let code: String = row.get(3)?;
    let name_i18n_jcs: String = row.get(4)?;
    let parent_path: String = row.get(5)?;
    let class_s: String = row.get(6)?;
    let kind_s: String = row.get(7)?;
    let is_postable: i64 = row.get(8)?;
    let disallow_negative_balance: i64 = row.get(9)?;
    let is_tax_tracked: i64 = row.get(10)?;
    let fx_s: String = row.get(11)?;
    let deferred_tax_category: String = row.get(12)?;
    let subkonto_raw: String = row.get(13)?;
    let role_s: String = row.get(14)?;
    let valid_from_s: String = row.get(15)?;
    let valid_to_s: Option<String> = row.get(16)?;
    let recorded_at_ms: i64 = row.get(17)?;
    let superseded_at_ms: Option<i64> = row.get(18)?;
    let superseded_by_s: Option<String> = row.get(19)?;

    let parsed = (|| -> Result<AccountVersion, ProblemDetails> {
        Ok(AccountVersion {
            id: PrefixedUlid::parse(&id_s).map_err(invalid)?,
            account_id: AccountId::parse(&acc_id_s).map_err(invalid)?,
            book_scope: BookScope::parse(&book_s)?,
            code,
            name_i18n_jcs,
            parent_path,
            account_class: AccountClass::parse(&class_s)?,
            account_kind: AccountKind::parse(&kind_s)?,
            is_postable: is_postable != 0,
            disallow_negative_balance: disallow_negative_balance != 0,
            is_tax_tracked: is_tax_tracked != 0,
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
    })();
    Ok(parsed)
}

impl CoaRepository for SqliteCoaRepository<'_> {
    async fn ensure_coa_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        let ready: i64 = self
            .conn
            .query_row(
                include_str!("../../../sql/coa_dimensions/queries/schema_ready.sql"),
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if ready == 0 {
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
        let row = self
            .conn
            .query_row(
                include_str!("../../../sql/coa_dimensions/queries/find_profile.sql"),
                rusqlite::params![ctx.org_id.as_str(), profile_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some((pid, book_s, ver, sha, inst, upd)) = row else {
            return Ok(None);
        };
        Ok(Some(CoaProfileRecord {
            profile_id: pid,
            book_scope: BookScope::parse(&book_s)?,
            profile_version: ver,
            profile_sha256: sha,
            installed_at_ms: inst,
            updated_at_ms: upd,
        }))
    }

    async fn upsert_profile(
        &mut self,
        ctx: &TenantCtx,
        record: &CoaProfileRecord,
    ) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/coa_dimensions/queries/upsert_profile.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    &record.profile_id,
                    record.book_scope.as_str(),
                    record.profile_version,
                    &record.profile_sha256,
                    record.installed_at_ms,
                    record.updated_at_ms,
                ],
            )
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
        self.conn
            .execute(
                "INSERT INTO org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
                 VALUES (?1,?2,?3,?4,?5,'json',1,?3) \
                 ON CONFLICT (org_id,key) DO UPDATE SET value=excluded.value,declaration_version=org_setting.declaration_version+1,updated_at=excluded.updated_at",
                rusqlite::params![id.as_str(), ctx.org_id.as_str(), now_ms, key, roles_jcs],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn find_or_create_account(
        &mut self,
        ctx: &TenantCtx,
        identity: &NewAccountIdentity,
    ) -> Result<(AccountId, bool), ProblemDetails> {
        let candidate = AccountId::generate();
        let inserted = self
            .conn
            .execute(
                include_str!("../../../sql/coa_dimensions/queries/insert_account_ignore.sql"),
                rusqlite::params![
                    candidate.as_str(),
                    ctx.org_id.as_str(),
                    identity.created_at_ms,
                    &identity.code,
                    identity.book_scope.as_str(),
                    identity.kind.as_str(),
                    identity.currency.as_str(),
                    identity.opened_on.to_string(),
                ],
            )
            .map_err(db_err)?;
        if inserted == 1 {
            return Ok((candidate, true));
        }
        let existing_id: String = self
            .conn
            .query_row(
                include_str!("../../../sql/coa_dimensions/queries/find_account_id.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    identity.book_scope.as_str(),
                    &identity.code,
                ],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        Ok((AccountId::parse(&existing_id).map_err(invalid)?, false))
    }

    async fn find_account_identity(
        &mut self,
        ctx: &TenantCtx,
        account_id: &AccountId,
    ) -> Result<Option<(BookScope, String)>, ProblemDetails> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                include_str!("../../../sql/coa_dimensions/queries/find_account_identity.sql"),
                rusqlite::params![ctx.org_id.as_str(), account_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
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
        let row = self
            .conn
            .query_row(
                include_str!("../../../sql/coa_dimensions/queries/version_as_of_by_code.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    book_scope.as_str(),
                    code,
                    slice.valid_on.to_string(),
                    slice.known_at_ms,
                ],
                decode_account_version_row,
            )
            .optional()
            .map_err(db_err)?;
        row.transpose()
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
        let mut stmt = self
            .conn
            .prepare(include_str!(
                "../../../sql/coa_dimensions/queries/list_active_versions.sql"
            ))
            .map_err(db_err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![
                    ctx.org_id.as_str(),
                    book_scope.as_str(),
                    slice.valid_on.to_string(),
                    slice.known_at_ms,
                ],
                decode_account_version_row,
            )
            .map_err(db_err)?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(db_err)??);
        }
        Ok(out)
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
        let exists: i64 = self
            .conn
            .query_row(
                sql,
                rusqlite::params![ctx.org_id.as_str(), target.as_str()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        Ok(exists != 0)
    }
}

impl SqliteCoaRepository<'_> {
    async fn fetch_versions(
        &mut self,
        ctx: &TenantCtx,
        ids: &[&str],
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        const SQL: &str = include_str!("../../../sql/coa_dimensions/queries/version_by_id.sql");
        let encoded = aifina_core::canonicalize_jcs_string(&ids).map_err(invalid)?;
        self.conn
            .prepare_cached(SQL)
            .map_err(db_err)?
            .query_map(
                rusqlite::params![ctx.org_id.as_str(), encoded],
                decode_account_version_row,
            )
            .map_err(db_err)?
            .map(|row| row.map_err(db_err)?)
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
