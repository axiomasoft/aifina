//! SQLite 3.54+ STRICT [`VatSqlDriver`] backing [`crate::engines::vat::sql_repo::SqlRuVatRepo`].

use crate::engines::vat::codec::{map_db_error as db_err, resolve_vat_posting_group};
use crate::engines::vat::dispatch_dto::VatGlPosting;
use crate::engines::vat::row_codec::{SqlParam, SqlRow};
use crate::engines::vat::sql_repo::VatSqlDriver;
use crate::standalone_db_opener::dual_db_sql::{decode_sqlite_rows, prepare_sql_params};
use aifina_core::{
    CurrencyCode, DocumentId, JournalEntryId, OrgId, ProblemDetails, TaxId, TenantCtx,
};
use aifina_ledger::application::posting_pipeline::PostingPipeline;
use aifina_tax::adapters::records::TaxContext;
use aifina_tax::ports::TaxStorePort;
use rusqlite::Connection;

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
}

impl VatSqlDriver for SqliteVatDriver<'_> {
    fn org_id(&self) -> &OrgId {
        &self.org
    }

    async fn lock_tax_unit(&mut self, unit: &TaxId) -> Result<(), ProblemDetails> {
        SqliteTaxTx(self.conn)
            .lock(self.org.as_str(), unit.as_str())
            .await
    }

    async fn lock_settlement_contract(&mut self, _key: String) -> Result<(), ProblemDetails> {
        crate::adapters::settlement::locks::verify_writer_lock(self.conn)
    }

    async fn exec(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<u64, ProblemDetails> {
        let q = translate_sql(sql);
        let n = prepare_sql_params(self.conn, &q, &args)
            .and_then(|mut stmt| stmt.raw_execute())
            .map_err(db_err)?;
        u64::try_from(n).map_err(db_err)
    }

    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let q = translate_sql(sql);
        let mut stmt = prepare_sql_params(self.conn, &q, &args).map_err(db_err)?;
        decode_sqlite_rows(&mut stmt).map_err(db_err)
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
        now_ms: i64,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let ctx = self.ctx.ok_or_else(|| db_err("missing tenant ctx"))?;
        let mut coa = SqliteCoaRepository::new(self.conn);
        let (group, request_hash) =
            resolve_vat_posting_group(&mut coa, ctx, post, func_ccy, now_ms).await?;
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
}

#[tokio::test]
async fn vat_driver_binds_reordered_parameters_and_decodes_nullable_cells()
-> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    let mut driver = SqliteVatDriver::read_org(&conn, OrgId::generate().as_str())?;
    let rows = driver.fetch_all("SELECT $2::text AS label, $1::bigint AS amount, $2 AS repeated, NULL AS absent, '$1' AS literal FOR UPDATE",
        vec![42_i64.into(),"invoice".into()]).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].i("amount")?, 42);
    assert_eq!(rows[0].text("label")?, "invoice");
    assert_eq!(rows[0].text("repeated")?, "invoice");
    assert_eq!(rows[0].text("literal")?, "$1");
    assert_eq!(rows[0].os("absent")?, None);
    Ok(())
}
