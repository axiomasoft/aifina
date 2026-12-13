//! PostgreSQL 19 [`VatSqlDriver`] backing [`aifina_store_sqlite::engines::vat::sql_repo::SqlRuVatRepo`].

use crate::tenant_tx::dual_db_sql::{bind_sql_params, decode_pg_rows};
use aifina_core::{
    CurrencyCode, DocumentId, JournalEntryId, OrgId, ProblemDetails, TaxId, TenantCtx,
};
use aifina_ledger::application::posting_pipeline::PostingPipeline;
use aifina_store_sqlite::engines::vat::codec::{map_db_error as db_err, resolve_vat_posting_group};
use aifina_store_sqlite::engines::vat::dispatch_dto::VatGlPosting;
use aifina_store_sqlite::engines::vat::row_codec::{SqlParam, SqlRow};
use aifina_store_sqlite::engines::vat::sql_repo::VatSqlDriver;
use aifina_tax::adapters::records::TaxContext;
use aifina_tax::ports::TaxStorePort;
use sqlx::PgConnection;

use crate::adapters::coa::PgCoaRepository;
use crate::adapters::journal::Repository as PgJournalRepo;
use crate::adapters::tax::transaction::Transaction as PgTaxTx;

pub(crate) struct PgVatDriver<'a> {
    pub(super) conn: &'a mut PgConnection,
    pub(super) org: OrgId,
    pub(super) ctx: Option<&'a TenantCtx>,
    pub(super) idempotency: &'a str,
}

impl<'a> PgVatDriver<'a> {
    pub(crate) fn with_ctx(
        conn: &'a mut PgConnection,
        ctx: &'a TenantCtx,
        idempotency: &'a str,
    ) -> Self {
        Self {
            conn,
            org: ctx.org_id.clone(),
            ctx: Some(ctx),
            idempotency,
        }
    }
    pub(super) fn read_org(conn: &'a mut PgConnection, org: &str) -> Result<Self, ProblemDetails> {
        Ok(Self {
            conn,
            org: OrgId::parse(org).map_err(db_err)?,
            ctx: None,
            idempotency: "",
        })
    }
}

impl VatSqlDriver for PgVatDriver<'_> {
    fn org_id(&self) -> &OrgId {
        &self.org
    }

    async fn lock_tax_unit(&mut self, unit: &TaxId) -> Result<(), ProblemDetails> {
        PgTaxTx(self.conn)
            .lock(self.org.as_str(), unit.as_str())
            .await
    }

    async fn lock_settlement_contract(&mut self, key: String) -> Result<(), ProblemDetails> {
        crate::adapters::settlement::locks::acquire_contract_advisory_locks(self.conn, &[key]).await
    }

    async fn exec(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<u64, ProblemDetails> {
        Ok(
            sqlx::query_with(sql, bind_sql_params(args).map_err(db_err)?)
                .execute(&mut *self.conn)
                .await
                .map_err(db_err)?
                .rows_affected(),
        )
    }

    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let rows = sqlx::query_with(sql, bind_sql_params(args).map_err(db_err)?)
            .fetch_all(&mut *self.conn)
            .await
            .map_err(db_err)?;
        decode_pg_rows(rows).map_err(db_err)
    }

    async fn commit_tax_event_id(
        &mut self,
        fu: &TaxId,
        doc: &DocumentId,
        period: Option<&str>,
        idem: &str,
        now_ms: i64,
    ) -> Result<TaxId, ProblemDetails> {
        let ctx = self.ctx.ok_or_else(|| db_err("missing tenant ctx"))?;
        let mut tax_tx = PgTaxTx(self.conn);
        let ctx_in = TaxContext {
            filing_unit_id: fu.clone(),
            source_doc_id: doc.clone(),
        };
        Ok(
            aifina_tax::adapters::events::commit(&mut tax_tx, ctx, &ctx_in, idem, period, now_ms)
                .await?
                .aggregate_id,
        )
    }

    async fn seal_vat_gl(
        &mut self,
        post: &VatGlPosting,
        func_ccy: CurrencyCode,
        now_ms: i64,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let ctx = self.ctx.ok_or_else(|| db_err("missing tenant ctx"))?;
        let mut coa = PgCoaRepository::new(self.conn);
        let (group, request_hash) =
            resolve_vat_posting_group(&mut coa, ctx, post, func_ccy, now_ms).await?;
        let gl_key = format!("{}:gl", self.idempotency);
        let mut jrepo = PgJournalRepo {
            conn: self.conn,
            ctx,
            now: now_ms,
            soft_override: false,
            request_hash,
            key: &gl_key,
        };
        Ok(
            PostingPipeline::commit_posting_group(&mut jrepo, group, now_ms)
                .await?
                .identities[0]
                .id
                .clone(),
        )
    }
}
