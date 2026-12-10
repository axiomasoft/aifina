//! SQLite 3.54+ STRICT implementation of `SettlementRepository`.

use std::collections::BTreeSet;

use crate::adapters::ru_vat::SqliteVatDriver;
use aifina_core::{
    BusinessDate, JournalEntryId, OrgId, PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    OpenItem, PeriodLockState, SettlementBatch, SettlementBatchWithLegs, SettlementLeg,
    TaxPeriodLockState, VatSheetKind,
};
use aifina_ledger::ports::settlement::{SettlementRepository, SettlementScopeFilter};
use aifina_pack_ru_connector::vat::sql_repo::SqlRuVatRepo;
use rusqlite::{Connection, OptionalExtension};

use super::codec::{batch_from_row, leg_from_row, open_item_from_row, rounding_mode_as_str};
use super::db_err;
use super::locks::verify_writer_lock;

pub(crate) struct SqliteSettlementRepository<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) ctx: &'a TenantCtx,
    pub(crate) now_ms: i64,
    pub(crate) request_hash: String,
    pub(crate) idempotency_key: &'a str,
    pub(crate) statutory_cash_override: Option<String>,
    pub(super) group_seq: u32,
    pub(crate) active_close_run_id: Option<PrefixedUlid>,
    pub(crate) license_admission_epoch: Option<i64>,
    pub(crate) pending_ru_vat_prop:
        Option<aifina_pack_ru_connector::vat::stage_6v_bridge::PendingSeparateProp>,
}

impl<'a> SqliteSettlementRepository<'a> {
    fn vat_repo(&mut self) -> SqlRuVatRepo<SqliteVatDriver<'_>> {
        SqlRuVatRepo(SqliteVatDriver::with_ctx(
            self.conn,
            self.ctx,
            self.idempotency_key,
        ))
    }

    pub(crate) fn new(
        conn: &'a Connection,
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
            statutory_cash_override: None,
            group_seq: 0,
            active_close_run_id: None,
            license_admission_epoch: None,
            pending_ru_vat_prop: None,
        }
    }

    pub(crate) fn with_license_admission_epoch(mut self, epoch: Option<i64>) -> Self {
        self.license_admission_epoch = epoch;
        self
    }

    fn load_legs_for_batch(&self, batch_id: &str) -> Result<Vec<SettlementLeg>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/settlement/queries/select_batch_legs.sql"
            ))
            .map_err(db_err)?;
        let rows = stmt
            .query_map(rusqlite::params![self.ctx.org_id.as_str(), batch_id], |r| {
                Ok(leg_from_row(r))
            })
            .map_err(db_err)?;
        rows.map(|r| r.map_err(db_err)?).collect()
    }
}

impl SettlementRepository for SqliteSettlementRepository<'_> {
    fn org_id(&self) -> OrgId {
        self.ctx.org_id.clone()
    }
    fn tenant_ctx(&self) -> &TenantCtx {
        self.ctx
    }

    async fn lock_contracts(&mut self, _ordered_keys: &[String]) -> Result<(), ProblemDetails> {
        verify_writer_lock(self.conn)
    }

    async fn load_scope_open_items(
        &mut self,
        filter: &SettlementScopeFilter,
    ) -> Result<Vec<OpenItem>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/settlement/queries/select_scope_open_items.sql"
            ))
            .map_err(db_err)?;
        let ccy = filter.currency.map(|c| c.as_str().to_owned());
        let rows = stmt
            .query_map(
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    filter.book_code.as_str(),
                    filter.party_id.as_str(),
                    filter.contract_id.as_str(),
                    ccy,
                    filter
                        .agency_principal_party_id
                        .as_ref()
                        .map(PartyId::as_str)
                ],
                |r| Ok(open_item_from_row(r)),
            )
            .map_err(db_err)?;
        rows.map(|r| r.map_err(db_err)?).collect()
    }

    async fn load_open_item(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<Option<OpenItem>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/settlement/queries/select_open_item_by_id.sql"
            ))
            .map_err(db_err)?;
        let row = stmt
            .query_row(
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
                |r| Ok(open_item_from_row(r)),
            )
            .optional()
            .map_err(db_err)?;
        row.transpose()
    }

    async fn load_active_batches_for_scope(
        &mut self,
        filter: &SettlementScopeFilter,
    ) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/settlement/queries/select_active_batches_for_scope.sql"
            ))
            .map_err(db_err)?;
        let ccy = filter.currency.map(|c| c.as_str().to_owned());
        let rows = stmt
            .query_map(
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    filter.book_code.as_str(),
                    filter.party_id.as_str(),
                    filter.contract_id.as_str(),
                    ccy,
                    filter
                        .agency_principal_party_id
                        .as_ref()
                        .map(PartyId::as_str)
                ],
                |r| Ok(batch_from_row(r)),
            )
            .map_err(db_err)?;
        let mut batches = Vec::new();
        for r in rows {
            batches.push(r.map_err(db_err)??);
        }
        let mut out = Vec::with_capacity(batches.len());
        for (batch, is_unallocated) in batches {
            let legs = self.load_legs_for_batch(batch.id.as_str())?;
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
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/settlement/queries/select_batch_by_id.sql"
            ))
            .map_err(db_err)?;
        let row = stmt
            .query_row(
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
                |r| Ok(batch_from_row(r)),
            )
            .optional()
            .map_err(db_err)?;
        let Some(parsed) = row else {
            return Ok(None);
        };
        let (batch, is_unallocated) = parsed?;
        let legs = self.load_legs_for_batch(batch.id.as_str())?;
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
        let raw: Option<String> = self
            .conn
            .query_row(
                include_str!("../../../sql/settlement/queries/select_period_lock.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), book.as_str(), period_id],
                |r| r.get(0),
            )
            .optional()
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
        let raw: Option<String> = self
            .conn
            .query_row(
                include_str!("../../../sql/settlement/queries/select_tax_period_lock.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), tax_regime, period_id],
                |r| r.get(0),
            )
            .optional()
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
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/settlement/queries/select_closed_periods.sql"
            ))
            .map_err(db_err)?;
        let rows = stmt
            .query_map(
                rusqlite::params![self.ctx.org_id.as_str(), book.as_str()],
                |r| r.get::<_, String>(0),
            )
            .map_err(db_err)?;
        let mut closed_set = BTreeSet::new();
        for r in rows {
            closed_set.insert(r.map_err(db_err)?);
        }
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
        self.conn
            .execute(
                include_str!("../../../sql/settlement/queries/insert_open_item.sql"),
                rusqlite::params![
                    item.id.as_str(),
                    item.org_id.as_str(),
                    item.book_code.as_str(),
                    item.item_kind.as_str(),
                    item.party_id.as_str(),
                    item.contract_id.as_str(),
                    item.agency_principal_party_id.as_ref().map(PartyId::as_str),
                    item.source_document_id.as_str(),
                    item.source_entry_id.as_str(),
                    item.vat_entry_id.as_ref().map(JournalEntryId::as_str),
                    item.economic_date.to_string(),
                    item.currency.as_str(),
                    item.fx_settlement_mode.as_str(),
                    item.orig_amount.minor,
                    item.open_amount.minor,
                    item.orig_bu_base.minor,
                    item.open_bu_base.minor,
                    item.orig_nu_base.minor,
                    item.open_nu_base.minor,
                    item.vat_rate_code.as_deref(),
                    item.vat_rate_num,
                    item.vat_rate_den,
                    item.vat_rounding_mode.map(rounding_mode_as_str),
                    item.vat_subaccount_code.as_deref(),
                    item.orig_vat.minor,
                    item.open_vat.minor,
                    item.advance_vat_invoice_id
                        .as_ref()
                        .map(PrefixedUlid::as_str),
                    item.status.as_str(),
                    item.created_at_ms,
                    item.updated_at_ms,
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn settlement_vat_reversal_sheet(
        &mut self,
        batch_id: &PrefixedUlid,
    ) -> Result<Option<(String, VatSheetKind)>, ProblemDetails> {
        self.vat_repo().advance_reversal_sheet(batch_id).await
    }

    async fn rebook_settlement_vat(
        &mut self,
        original: &PrefixedUlid,
        replacement: &PrefixedUlid,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        self.vat_repo()
            .rebook_advance_deduction(original, replacement, now_ms)
            .await
    }

    async fn insert_settlement_batch(
        &mut self,
        batch: &SettlementBatch,
        legs: &[SettlementLeg],
    ) -> Result<(), ProblemDetails> {
        super::repo_helpers::insert_settlement_batch(self.conn, batch, legs)?;
        self.vat_repo().project_settlement_vat(batch).await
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
    }

    async fn group_id_for_entry(
        &mut self,
        entry_id: &JournalEntryId,
    ) -> Result<JournalEntryId, ProblemDetails> {
        super::repo_helpers::group_id_for_entry(self.conn, self.ctx.org_id.as_str(), entry_id)
    }

    async fn load_settlement_account_map(
        &mut self,
    ) -> Result<Option<aifina_ledger::domain::settlement::SettlementAccountMap>, ProblemDetails>
    {
        let mut accounts =
            super::repo_helpers::load_settlement_account_map(self.conn, self.ctx.org_id.as_str())?;
        if let (Some(accounts), Some(code)) = (&mut accounts, &self.statutory_cash_override) {
            accounts.statutory_cash_code.clone_from(code);
        }
        Ok(accounts)
    }

    async fn save_settlement_account_map(
        &mut self,
        accounts: &aifina_ledger::domain::settlement::SettlementAccountMap,
        updated_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        super::repo_helpers::save_settlement_account_map(
            self.conn,
            self.ctx.org_id.as_str(),
            accounts,
            updated_at_ms,
        )
    }

    async fn load_reclass_restorations(
        &mut self,
        open_item_id: &PrefixedUlid,
    ) -> Result<Vec<(JournalEntryId, Option<JournalEntryId>)>, ProblemDetails> {
        super::repo_helpers::load_reclass_restorations(
            self.conn,
            self.ctx.org_id.as_str(),
            open_item_id,
        )
    }

    async fn load_line_storno_used(
        &mut self,
        line_id: &PrefixedUlid,
    ) -> Result<(i64, i64), ProblemDetails> {
        super::repo_helpers::load_line_storno_used(self.conn, self.ctx.org_id.as_str(), line_id)
    }
}
