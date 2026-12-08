//! SQLite 3.54+ STRICT [`VatSqlDriver`] backing [`aifina_pack_ru_connector::vat::sql_repo::SqlRuVatRepo`].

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
use rusqlite::{Connection, params_from_iter, types::Value as SqliteValue, types::ValueRef};

use crate::adapters::coa::SqliteCoaRepository;
use crate::adapters::journal::Repository as SqliteJournalRepo;
use crate::adapters::tax::transaction::Transaction as SqliteTaxTx;

pub(crate) struct SqliteVatDriver<'a> {
    pub(super) conn: &'a Connection,
    pub(super) org: OrgId,
    pub(super) ctx: Option<&'a TenantCtx>,
    pub(super) idempotency: &'a str,
}

impl<'a> SqliteVatDriver<'a> {
    pub(crate) fn with_ctx(conn: &'a Connection, ctx: &'a TenantCtx, idempotency: &'a str) -> Self {
        Self {
            conn,
            org: ctx.org_id.clone(),
            ctx: Some(ctx),
            idempotency,
        }
    }
    pub(super) fn read_org(conn: &'a Connection, org: &str) -> Result<Self, ProblemDetails> {
        Ok(Self {
            conn,
            org: OrgId::parse(org).map_err(db_err)?,
            ctx: None,
            idempotency: "",
        })
    }
}

fn translate_sql(sql: &str) -> String {
    sql.replace("::text", "")
        .replace("::bigint", "")
        .replace(" FOR UPDATE", "")
        .replace('$', "?")
}

fn to_val(p: SqlParam) -> SqliteValue {
    match p {
        SqlParam::Text(s) => SqliteValue::Text(s),
        SqlParam::OptText(Some(s)) => SqliteValue::Text(s),
        SqlParam::OptText(None) => SqliteValue::Null,
        SqlParam::Int(v) => SqliteValue::Integer(v),
        SqlParam::OptInt(Some(v)) => SqliteValue::Integer(v),
        SqlParam::OptInt(None) => SqliteValue::Null,
        SqlParam::Bool(v) => SqliteValue::Integer(i64::from(v)),
    }
}

impl VatSqlDriver for SqliteVatDriver<'_> {
    fn org_id(&self) -> &OrgId {
        &self.org
    }

    async fn exec(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<u64, ProblemDetails> {
        let q = translate_sql(sql);
        let n = self
            .conn
            .execute(&q, params_from_iter(args.into_iter().map(to_val)))
            .map_err(db_err)?;
        u64::try_from(n).map_err(db_err)
    }

    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let q = translate_sql(sql);
        let mut stmt = self.conn.prepare(&q).map_err(db_err)?;
        let cols: Vec<String> = stmt.column_names().map(str::to_owned).collect();
        let mut rows = stmt
            .query(params_from_iter(args.into_iter().map(to_val)))
            .map_err(db_err)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            let mut map = BTreeMap::new();
            for (idx, name) in cols.iter().enumerate() {
                match row.get_ref(idx).map_err(db_err)? {
                    ValueRef::Null => {}
                    ValueRef::Integer(v) => {
                        map.insert(name.clone(), SqlCell::Int(v));
                    }
                    ValueRef::Text(b) => {
                        map.insert(
                            name.clone(),
                            SqlCell::Text(std::str::from_utf8(b).map_err(db_err)?.to_owned()),
                        );
                    }
                    ValueRef::Blob(b) => {
                        map.insert(name.clone(), SqlCell::Blob(b.to_vec()));
                    }
                    other => {
                        return Err(db_err(format!(
                            "unexpected sqlite cell `{name}`: {other:?}"
                        )));
                    }
                }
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
        let mut tax_tx = SqliteTaxTx(self.conn);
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
        let mut coa = SqliteCoaRepository::new(self.conn);
        let (group, request_hash) =
            resolve_vat_posting_group(&mut coa, ctx, post, func_ccy, base_amounts, now_ms).await?;
        let gl_key = format!("{}:gl", self.idempotency);
        let mut jrepo = SqliteJournalRepo {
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
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0) \
                 FROM fin_journal_line l JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
                 JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
                 WHERE l.org_id=?1 AND e.book_code='RSBU' AND e.posting_period>=?2 AND e.posting_period<=?3 AND av.code=?4",
                rusqlite::params![self.org.as_str(), m_start, m_end, account_code],
                |r| r.get(0),
            )
            .map_err(db_err)
    }
}
