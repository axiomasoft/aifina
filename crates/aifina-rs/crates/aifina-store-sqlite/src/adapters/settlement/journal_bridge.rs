//! Delegation of CoA, DimensionSet, and Journal traits on `SqliteSettlementRepository`.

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

use crate::adapters::coa::SqliteCoaRepository;

use super::db_err;
use super::repository::SqliteSettlementRepository;

impl TemporalRepository<AccountId, AccountVersion> for SqliteSettlementRepository<'_> {
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &AccountId,
        slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .as_of(ctx, key, slice)
            .await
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
        SqliteCoaRepository::new(self.conn)
            .append_version(ctx, key, id, previous, valid, now_ms, value)
            .await
    }
}

impl CoaRepository for SqliteSettlementRepository<'_> {
    async fn ensure_coa_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .ensure_coa_schema_ready()
            .await
    }

    async fn find_profile(
        &mut self,
        ctx: &TenantCtx,
        profile_id: &str,
    ) -> Result<Option<CoaProfileRecord>, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .find_profile(ctx, profile_id)
            .await
    }

    async fn upsert_profile(
        &mut self,
        ctx: &TenantCtx,
        record: &CoaProfileRecord,
    ) -> Result<(), ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .upsert_profile(ctx, record)
            .await
    }

    async fn find_or_create_account(
        &mut self,
        ctx: &TenantCtx,
        identity: &NewAccountIdentity,
    ) -> Result<(AccountId, bool), ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .find_or_create_account(ctx, identity)
            .await
    }

    async fn find_account_identity(
        &mut self,
        ctx: &TenantCtx,
        account_id: &AccountId,
    ) -> Result<Option<(BookScope, String)>, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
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
        SqliteCoaRepository::new(self.conn)
            .resolve_account_by_code(ctx, book_scope, code, slice)
            .await
    }

    async fn resolve_version_by_id(
        &mut self,
        ctx: &TenantCtx,
        version_id: &PrefixedUlid,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .resolve_version_by_id(ctx, version_id)
            .await
    }

    async fn list_active_versions(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        slice: TemporalSlice,
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .list_active_versions(ctx, book_scope, slice)
            .await
    }

    async fn verify_hot_slot_target_owned(
        &mut self,
        ctx: &TenantCtx,
        slot: HotSlotCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .verify_hot_slot_target_owned(ctx, slot, target)
            .await
    }
}

impl DimensionSetRepository for SqliteSettlementRepository<'_> {
    async fn ensure_dimensions_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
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
        SqliteCoaRepository::new(self.conn)
            .intern_canonical_set(ctx, canonical, candidate_id, now_ms)
            .await
    }

    async fn get_dimension_set(
        &mut self,
        ctx: &TenantCtx,
        dimension_set_id: &PrefixedUlid,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .get_dimension_set(ctx, dimension_set_id)
            .await
    }

    async fn find_sets_by_target(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target_ulid: &PrefixedUlid,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .find_sets_by_target(ctx, dim_type, target_ulid)
            .await
    }

    async fn verify_extra_dim_target_owned(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .verify_extra_dim_target_owned(ctx, dim_type, target)
            .await
    }
}

impl JournalRepository for SqliteSettlementRepository<'_> {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        SqliteCoaRepository::new(self.conn)
            .resolve_version_by_id(self.ctx, id)
            .await?
            .ok_or_else(|| db_err("unknown account version"))
    }

    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails> {
        let raw: String = self
            .conn
            .query_row(
                include_str!("../../../sql/universal_journal/queries/original_group.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    self.ctx.read_sensitive,
                    &self.ctx.visible_direction_ids
                ],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        serde_json::from_str(&raw).map_err(db_err)
    }

    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let id = group.id.as_str();
        let mut coa = SqliteCoaRepository::new(self.conn);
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
        let seq: i64 = self
            .conn
            .query_row(
                include_str!("../../../sql/universal_journal/queries/next_sequence.sql"),
                rusqlite::params![org],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let payload = canonicalize_jcs_string(group).map_err(db_err)?;
        let rows = self
            .conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/insert_group.sql"),
                rusqlite::params![
                    org,
                    &self.ctx.visible_direction_ids,
                    &payload,
                    self.now_ms,
                    seq,
                    self.ctx.read_sensitive
                ],
            )
            .map_err(db_err)?;
        if rows != 1 {
            return Err(db_err("posting group is outside actor scope"));
        }
        for (entry, ident) in group.posting.entries.iter().zip(&group.identities) {
            if let Some(ref run_id) = ident.close_run_id {
                let occurred = entry.occurred_on.unwrap_or(group.posting.occurred_on);
                let d = occurred.inner();
                let period = format!("{:04}-{:02}", d.year(), d.month());
                crate::adapters::periods::admission::admit_close_run_entry(
                    self.conn,
                    self.ctx,
                    run_id.as_str(),
                    entry.book_code.as_str(),
                    &period,
                    ident.id.as_str(),
                )?;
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

        self.conn
            .execute(
                include_str!("../../../sql/settlement/queries/insert_entries.sql"),
                rusqlite::params![
                    org,
                    id,
                    self.ctx.actor_id.as_str(),
                    &self.request_hash,
                    &sub_key,
                    group.reason.as_deref().unwrap_or(""),
                    &emissions
                ],
            )
            .map_err(db_err)?;

        self.conn
            .execute(
                include_str!("../../../sql/settlement/queries/insert_lines.sql"),
                rusqlite::params![org, id],
            )
            .map_err(db_err)?;

        self.conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/insert_pairs.sql"),
                rusqlite::params![org, id],
            )
            .map_err(db_err)?;

        self.conn
            .execute(
                include_str!("../../../sql/universal_journal/queries/seal_entries.sql"),
                rusqlite::params![org, id],
            )
            .map_err(db_err)?;
        Ok(())
    }
}
