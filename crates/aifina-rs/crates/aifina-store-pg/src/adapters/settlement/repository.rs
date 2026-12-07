//! PostgreSQL 19 implementation of `SettlementRepository`.

use std::collections::BTreeSet;

use aifina_core::{
    BusinessDate, JournalEntryId, OrgId, PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    OpenItem, PeriodLockState, SettlementBatch, SettlementBatchWithLegs, SettlementLeg,
    TaxPeriodLockState,
};
use aifina_ledger::ports::settlement::{SettlementRepository, SettlementScopeFilter};
use sqlx::PgConnection;

use super::codec::{batch_from_row, leg_from_row, open_item_from_row, rounding_mode_as_str};
use super::db_err;
use super::locks::acquire_contract_advisory_locks;

pub(super) struct PgSettlementRepository<'a> {
    pub(super) conn: &'a mut PgConnection,
    pub(super) ctx: &'a TenantCtx,
    pub(super) now_ms: i64,
    pub(super) request_hash: String,
    pub(super) idempotency_key: &'a str,
    pub(super) group_seq: u32,
}

impl<'a> PgSettlementRepository<'a> {
    pub(super) fn new(
        conn: &'a mut PgConnection,
        ctx: &'a TenantCtx,
        now_ms: i64,
        request_hash: String,
        idempotency_key: &'a str,
    ) -> Self {
        Self {
            conn,
            ctx,
            now_ms,
            request_hash,
            idempotency_key,
            group_seq: 0,
        }
    }
}

impl SettlementRepository for PgSettlementRepository<'_> {
    fn org_id(&self) -> OrgId {
        self.ctx.org_id.clone()
    }

    fn tenant_ctx(&self) -> &TenantCtx {
        self.ctx
    }

    async fn lock_contracts(&mut self, ordered_keys: &[String]) -> Result<(), ProblemDetails> {
        acquire_contract_advisory_locks(self.conn, ordered_keys).await
    }

    async fn load_scope_open_items(
        &mut self,
        filter: &SettlementScopeFilter,
    ) -> Result<Vec<OpenItem>, ProblemDetails> {
        let rows = sqlx::query(include_str!(
            "../../../sql/settlement/queries/select_scope_open_items.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(filter.book_code.as_str())
        .bind(filter.party_id.as_str())
        .bind(filter.contract_id.as_str())
        .bind(filter.currency.map(|c| c.as_str().to_owned()))
        .bind(
            filter
                .agency_principal_party_id
                .as_ref()
                .map(PartyId::as_str),
        )
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        rows.iter().map(open_item_from_row).collect()
    }

    async fn load_open_item(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<Option<OpenItem>, ProblemDetails> {
        let row = sqlx::query(include_str!(
            "../../../sql/settlement/queries/select_open_item_by_id.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        row.as_ref().map(open_item_from_row).transpose()
    }

    async fn load_active_batches_for_scope(
        &mut self,
        filter: &SettlementScopeFilter,
    ) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails> {
        let rows = sqlx::query(include_str!(
            "../../../sql/settlement/queries/select_active_batches_for_scope.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(filter.book_code.as_str())
        .bind(filter.party_id.as_str())
        .bind(filter.contract_id.as_str())
        .bind(filter.currency.map(|c| c.as_str().to_owned()))
        .bind(
            filter
                .agency_principal_party_id
                .as_ref()
                .map(PartyId::as_str),
        )
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let (batch, is_unallocated) = batch_from_row(row)?;
            let leg_rows = sqlx::query(include_str!(
                "../../../sql/settlement/queries/select_batch_legs.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(batch.id.as_str())
            .fetch_all(&mut *self.conn)
            .await
            .map_err(db_err)?;
            let legs = leg_rows
                .iter()
                .map(leg_from_row)
                .collect::<Result<Vec<_>, _>>()?;
            out.push(SettlementBatchWithLegs {
                batch,
                legs,
                is_unallocated,
            });
        }
        Ok(out)
    }

    async fn load_batch(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<Option<SettlementBatchWithLegs>, ProblemDetails> {
        let row = sqlx::query(include_str!(
            "../../../sql/settlement/queries/select_batch_by_id.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let (batch, is_unallocated) = batch_from_row(&row)?;
        let leg_rows = sqlx::query(include_str!(
            "../../../sql/settlement/queries/select_batch_legs.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(batch.id.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let legs = leg_rows
            .iter()
            .map(leg_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(SettlementBatchWithLegs {
            batch,
            legs,
            is_unallocated,
        }))
    }

    async fn load_period_lock(
        &mut self,
        book: BookScope,
        period_id: &str,
    ) -> Result<PeriodLockState, ProblemDetails> {
        let raw: Option<String> = sqlx::query_scalar(include_str!(
            "../../../sql/settlement/queries/select_period_lock.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(book.as_str())
        .bind(period_id)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        match raw {
            Some(s) => PeriodLockState::parse(&s),
            None => Ok(PeriodLockState::Open),
        }
    }

    async fn load_tax_period_lock(
        &mut self,
        tax_regime: &str,
        period_id: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails> {
        let raw: Option<String> = sqlx::query_scalar(include_str!(
            "../../../sql/settlement/queries/select_tax_period_lock.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(tax_regime)
        .bind(period_id)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        match raw {
            Some(s) => TaxPeriodLockState::parse(&s),
            None => Ok(TaxPeriodLockState::Open),
        }
    }

    async fn find_first_open_date(
        &mut self,
        book: BookScope,
        on_or_after: BusinessDate,
    ) -> Result<BusinessDate, ProblemDetails> {
        let closed: Vec<String> = sqlx::query_scalar(include_str!(
            "../../../sql/settlement/queries/select_closed_periods.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(book.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let closed_set: BTreeSet<String> = closed.into_iter().collect();
        let d = on_or_after.inner();
        let mut year = i32::from(d.year());
        let mut month = i32::from(d.month());
        let start_period = format!("{year:04}-{month:02}");
        if !closed_set.contains(&start_period) {
            return Ok(on_or_after);
        }
        for _ in 0..240 {
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
            let p = format!("{year:04}-{month:02}");
            if !closed_set.contains(&p) {
                return BusinessDate::parse(&format!("{p}-01")).map_err(db_err);
            }
        }
        Err(db_err("no open financial period found within 20 years"))
    }

    async fn insert_open_item(&mut self, item: &OpenItem) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/settlement/queries/insert_open_item.sql"
        ))
        .bind(item.id.as_str())
        .bind(item.org_id.as_str())
        .bind(item.book_code.as_str())
        .bind(item.item_kind.as_str())
        .bind(item.party_id.as_str())
        .bind(item.contract_id.as_str())
        .bind(item.agency_principal_party_id.as_ref().map(PartyId::as_str))
        .bind(item.source_document_id.as_str())
        .bind(item.source_entry_id.as_str())
        .bind(item.vat_entry_id.as_ref().map(JournalEntryId::as_str))
        .bind(item.economic_date.to_string())
        .bind(item.currency.as_str())
        .bind(item.fx_settlement_mode.as_str())
        .bind(item.orig_amount.minor)
        .bind(item.open_amount.minor)
        .bind(item.orig_bu_base.minor)
        .bind(item.open_bu_base.minor)
        .bind(item.orig_nu_base.minor)
        .bind(item.open_nu_base.minor)
        .bind(item.vat_rate_code.as_deref())
        .bind(item.vat_rate_num)
        .bind(item.vat_rate_den)
        .bind(item.vat_rounding_mode.map(rounding_mode_as_str))
        .bind(item.vat_subaccount_code.as_deref())
        .bind(item.orig_vat.minor)
        .bind(item.open_vat.minor)
        .bind(
            item.advance_vat_invoice_id
                .as_ref()
                .map(PrefixedUlid::as_str),
        )
        .bind(item.status.as_str())
        .bind(item.created_at_ms)
        .bind(item.updated_at_ms)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn insert_settlement_batch(
        &mut self,
        batch: &SettlementBatch,
        legs: &[SettlementLeg],
    ) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/settlement/queries/insert_batch.sql"
        ))
        .bind(batch.id.as_str())
        .bind(batch.org_id.as_str())
        .bind(batch.book_code.as_str())
        .bind(batch.batch_kind.as_str())
        .bind(batch.allocation_mode.as_str())
        .bind(i64::from(batch.expected_legs))
        .bind(
            batch
                .reversal_of_batch_id
                .as_ref()
                .map(PrefixedUlid::as_str),
        )
        .bind(batch.clearing_entry_id.as_str())
        .bind(
            batch
                .vat_deduction_entry_id
                .as_ref()
                .map(JournalEntryId::as_str),
        )
        .bind(
            batch
                .fx_realized_entry_id
                .as_ref()
                .map(JournalEntryId::as_str),
        )
        .bind(batch.write_off_reason.as_deref())
        .bind(batch.created_at_ms)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;

        for leg in legs {
            sqlx::query(include_str!(
                "../../../sql/settlement/queries/insert_leg.sql"
            ))
            .bind(leg.id.as_str())
            .bind(leg.org_id.as_str())
            .bind(leg.batch_id.as_str())
            .bind(i64::from(leg.leg_no))
            .bind(leg.open_item_id.as_str())
            .bind(leg.leg_role.as_str())
            .bind(leg.delta_amount.minor)
            .bind(leg.delta_bu_base.minor)
            .bind(leg.delta_nu_base.minor)
            .bind(leg.delta_vat.minor)
            .bind(leg.created_at_ms)
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?;
        }

        sqlx::raw_sql("SET CONSTRAINTS fk_batch_requires_last_leg, trg_fin_settlement_batch_conservation IMMEDIATE; SET CONSTRAINTS fk_batch_requires_last_leg, trg_fin_settlement_batch_conservation DEFERRED")
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn verify_scope_ownership(
        &mut self,
        party_id: &PartyId,
        contract_id: &PrefixedUlid,
        agency_principal_party_id: Option<&PartyId>,
    ) -> Result<(), ProblemDetails> {
        super::repo_helpers::verify_scope_ownership(
            self.conn,
            self.ctx.org_id.as_str(),
            party_id,
            contract_id,
            agency_principal_party_id,
        )
        .await
    }

    async fn group_id_for_entry(
        &mut self,
        entry_id: &JournalEntryId,
    ) -> Result<JournalEntryId, ProblemDetails> {
        super::repo_helpers::group_id_for_entry(self.conn, self.ctx.org_id.as_str(), entry_id).await
    }
}
