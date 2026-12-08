//! PostgreSQL 19 [`VatSqlDriver`] backing [`aifina_pack_ru_connector::vat::sql_repo::SqlRuVatRepo`].

use std::collections::BTreeMap;

use aifina_core::{
    CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, ProblemDetails, TaxId, TenantCtx,
};
use aifina_ledger::application::posting_pipeline::PostingPipeline;
use aifina_pack_ru_connector::vat::codec::{map_db_error as db_err, resolve_vat_posting_group};
use aifina_pack_ru_connector::vat::dispatch_dto::VatGlPosting;
use aifina_pack_ru_connector::vat::row_codec::{SqlCell, SqlParam, SqlRow};
use aifina_pack_ru_connector::vat::sql_repo::VatSqlDriver;
use aifina_tax::adapters::records::TaxContext;
use sqlx::{Column, PgConnection, Postgres, Row, TypeInfo, ValueRef, postgres::PgArguments};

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

fn bind_all<'q>(
    mut q: sqlx::query::Query<'q, Postgres, PgArguments>,
    args: Vec<SqlParam>,
) -> sqlx::query::Query<'q, Postgres, PgArguments> {
    for p in args {
        q = match p {
            SqlParam::Text(s) => q.bind(s),
            SqlParam::OptText(s) => q.bind(s),
            SqlParam::Int(v) => q.bind(v),
            SqlParam::OptInt(v) => q.bind(v),
            SqlParam::Bool(v) => q.bind(v),
        };
    }
    q
}

impl VatSqlDriver for PgVatDriver<'_> {
    fn org_id(&self) -> &OrgId {
        &self.org
    }

    async fn exec(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<u64, ProblemDetails> {
        Ok(bind_all(sqlx::query(sql), args)
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?
            .rows_affected())
    }

    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let rows = bind_all(sqlx::query(sql), args)
            .fetch_all(&mut *self.conn)
            .await
            .map_err(db_err)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let mut map = BTreeMap::new();
            for (idx, col) in row.columns().iter().enumerate() {
                if row.try_get_raw(idx).map_err(db_err)?.is_null() {
                    continue;
                }
                let cell = match col.type_info().name() {
                    "BOOL" => SqlCell::Bool(row.try_get(idx).map_err(db_err)?),
                    "INT2" => SqlCell::Int(i64::from(row.try_get::<i16, _>(idx).map_err(db_err)?)),
                    "INT4" => SqlCell::Int(i64::from(row.try_get::<i32, _>(idx).map_err(db_err)?)),
                    "INT8" => SqlCell::Int(row.try_get(idx).map_err(db_err)?),
                    "BYTEA" => SqlCell::Blob(row.try_get(idx).map_err(db_err)?),
                    _ => SqlCell::Text(row.try_get(idx).map_err(db_err)?),
                };
                map.insert(col.name().to_owned(), cell);
            }
            out.push(SqlRow(map));
        }
        Ok(out)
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
        base_amounts: &[Money],
        now_ms: i64,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let ctx = self.ctx.ok_or_else(|| db_err("missing tenant ctx"))?;
        let mut coa = PgCoaRepository::new(self.conn);
        let (group, request_hash) =
            resolve_vat_posting_group(&mut coa, ctx, post, func_ccy, base_amounts, now_ms).await?;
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

    async fn quarter_vat_payable_balance(
        &mut self,
        m_start: &str,
        m_end: &str,
        account_code: &str,
    ) -> Result<i64, ProblemDetails> {
        sqlx::query_scalar(
            "SELECT COALESCE(SUM(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0)::bigint \
             FROM public.fin_journal_line l JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             JOIN public.fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
             WHERE l.org_id=$1 AND e.book_code='RSBU' AND e.posting_period>=$2 AND e.posting_period<=$3 AND av.code=$4",
        )
        .bind(self.org.as_str())
        .bind(m_start)
        .bind(m_end)
        .bind(account_code)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db_err)
    }
}
