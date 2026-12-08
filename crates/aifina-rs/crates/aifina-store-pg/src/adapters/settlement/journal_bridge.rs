//! Delegation of CoA, DimensionSet, and Journal traits on `PgSettlementRepository`.

use aifina_core::{
    AccountId, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_ledger::domain::coa::{AccountVersion, BookScope, CoaProfileRecord, NewAccountIdentity};
use aifina_ledger::domain::dimensions::{
    CanonicalDimensionSet, ExtraDimTypeCode, HotSlotCode, InternedDimensionSet,
};
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use aifina_ledger::ports::journal::JournalRepository;
use aifina_ports::ports::temporal::TemporalRepository;

use crate::adapters::coa::PgCoaRepository;

use super::db_err;
use super::repository::PgSettlementRepository;

impl TemporalRepository<AccountId, AccountVersion> for PgSettlementRepository<'_> {
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &AccountId,
        slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        PgCoaRepository::new(self.conn).as_of(ctx, key, slice).await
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
        PgCoaRepository::new(self.conn)
            .append_version(ctx, key, id, previous, valid, now_ms, value)
            .await
    }
}

impl CoaRepository for PgSettlementRepository<'_> {
    async fn ensure_coa_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .ensure_coa_schema_ready()
            .await
    }

    async fn find_profile(
        &mut self,
        ctx: &TenantCtx,
        profile_id: &str,
    ) -> Result<Option<CoaProfileRecord>, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .find_profile(ctx, profile_id)
            .await
    }

    async fn upsert_profile(
        &mut self,
        ctx: &TenantCtx,
        record: &CoaProfileRecord,
    ) -> Result<(), ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .upsert_profile(ctx, record)
            .await
    }

    async fn find_or_create_account(
        &mut self,
        ctx: &TenantCtx,
        identity: &NewAccountIdentity,
    ) -> Result<(AccountId, bool), ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .find_or_create_account(ctx, identity)
            .await
    }

    async fn find_account_identity(
        &mut self,
        ctx: &TenantCtx,
        account_id: &AccountId,
    ) -> Result<Option<(BookScope, String)>, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .find_account_identity(ctx, account_id)
            .await
    }

    async fn resolve_account_by_code(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        code: &str,
        slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .resolve_account_by_code(ctx, book_scope, code, slice)
            .await
    }

    async fn resolve_version_by_id(
        &mut self,
        ctx: &TenantCtx,
        version_id: &PrefixedUlid,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .resolve_version_by_id(ctx, version_id)
            .await
    }

    async fn list_active_versions(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        slice: TemporalSlice,
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .list_active_versions(ctx, book_scope, slice)
            .await
    }

    async fn verify_hot_slot_target_owned(
        &mut self,
        ctx: &TenantCtx,
        slot: HotSlotCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .verify_hot_slot_target_owned(ctx, slot, target)
            .await
    }
}

impl DimensionSetRepository for PgSettlementRepository<'_> {
    async fn ensure_dimensions_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .ensure_dimensions_schema_ready()
            .await
    }

    async fn intern_canonical_set(
        &mut self,
        ctx: &TenantCtx,
        canonical: &CanonicalDimensionSet,
        candidate_id: &PrefixedUlid,
        now_ms: i64,
    ) -> Result<InternedDimensionSet, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .intern_canonical_set(ctx, canonical, candidate_id, now_ms)
            .await
    }

    async fn get_dimension_set(
        &mut self,
        ctx: &TenantCtx,
        dimension_set_id: &PrefixedUlid,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .get_dimension_set(ctx, dimension_set_id)
            .await
    }

    async fn find_sets_by_target(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target_ulid: &PrefixedUlid,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .find_sets_by_target(ctx, dim_type, target_ulid)
            .await
    }

    async fn verify_extra_dim_target_owned(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .verify_extra_dim_target_owned(ctx, dim_type, target)
            .await
    }
}

impl JournalRepository for PgSettlementRepository<'_> {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .resolve_version_by_id(self.ctx, id)
            .await?
            .ok_or_else(|| db_err("unknown account version"))
    }

    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails> {
        let raw: String = sqlx::query_scalar(include_str!(
            "../../../sql/universal_journal/queries/original_group.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .bind(self.ctx.read_sensitive)
        .bind(&self.ctx.visible_direction_ids)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db_err)?;
        serde_json::from_str(&raw).map_err(db_err)
    }

    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let id = group.id.as_str();
        let mut coa = PgCoaRepository::new(&mut *self.conn);
        for entry in &group.posting.entries {
            for line in &entry.lines {
                if let Some(set_id) = &line.dimension_set_id {
                    if !coa
                        .get_dimension_set(self.ctx, set_id)
                        .await?
                        .is_some_and(|s| s.entries == line.leg.extra_dims)
                    {
                        return Err(db_err("dimension set does not match line"));
                    }
                } else if !line.leg.extra_dims.is_empty() {
                    return Err(db_err("missing dimension set"));
                }
            }
        }
        let seq: i64 = sqlx::query_scalar(include_str!(
            "../../../sql/universal_journal/queries/next_sequence.sql"
        ))
        .bind(org)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let payload = canonicalize_jcs_string(group).map_err(db_err)?;
        let rows = sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/insert_group.sql"
        ))
        .bind(org)
        .bind(&self.ctx.visible_direction_ids)
        .bind(&payload)
        .bind(self.now_ms)
        .bind(seq)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?
        .rows_affected();
        if rows != 1 {
            return Err(db_err("posting group is outside actor scope"));
        }
        for (entry, ident) in group.posting.entries.iter().zip(&group.identities) {
            if let Some(ref run_id) = ident.close_run_id {
                let occurred = entry.occurred_on.unwrap_or(group.posting.occurred_on);
                let d = occurred.inner();
                let period = format!("{:04}-{:02}", d.year(), d.month());
                sqlx::query("SELECT axioma.admit_close_run_entry($1, $2, $3, $4)")
                    .bind(run_id.as_str())
                    .bind(entry.book_code.as_str())
                    .bind(&period)
                    .bind(ident.id.as_str())
                    .execute(&mut *self.conn)
                    .await
                    .map_err(db_err)?;
            }
        }
        let emitted_books: Vec<&str> = group
            .posting
            .entries
            .iter()
            .map(|e| e.book_code.as_str())
            .collect();
        let emissions = canonicalize_jcs_string(&emitted_books).map_err(db_err)?;
        let sub_key = format!("{}:g{}", self.idempotency_key, self.group_seq);
        self.group_seq += 1;

        sqlx::query(include_str!(
            "../../../sql/settlement/queries/insert_entries.sql"
        ))
        .bind(org)
        .bind(id)
        .bind(self.ctx.actor_id.as_str())
        .bind(&self.request_hash)
        .bind(&sub_key)
        .bind(group.reason.as_deref().unwrap_or(""))
        .bind(&emissions)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;

        sqlx::query(include_str!(
            "../../../sql/settlement/queries/insert_lines.sql"
        ))
        .bind(org)
        .bind(id)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;

        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/insert_pairs.sql"
        ))
        .bind(org)
        .bind(id)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;

        sqlx::query(include_str!(
            "../../../sql/universal_journal/queries/seal_entries.sql"
        ))
        .bind(org)
        .bind(id)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;

        sqlx::raw_sql(
            "SET CONSTRAINTS journal_seal_group IMMEDIATE; SET CONSTRAINTS journal_seal_group DEFERRED",
        )
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}
