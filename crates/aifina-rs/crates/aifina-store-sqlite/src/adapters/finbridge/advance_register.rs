//! Bridge the VAT writer to the cash assessment already committed in this same transaction.
use super::{Result, invalid};
use aifina_core::{CurrencyCode, DocumentId, JournalEntryId, OrgId, TaxId, TenantCtx};
use aifina_pack_ru_connector::vat::{
    dispatch,
    dispatch_dto::VatGlPosting,
    rounded_advance::{RegisteredAdvance, RoundedAdvanceCapture},
    row_codec::{SqlParam, SqlRow},
    sql_repo::{SqlRuVatRepo, VatSqlDriver},
};

/// Registration inputs derived from the admitted fact and sealed posting.
pub struct AdvanceRegister<'a> {
    pub(super) capture: RoundedAdvanceCapture<'a>,
    pub(super) positive_request: Option<String>,
    pub(super) document: &'a DocumentId,
    pub(super) cash_event: Option<TaxId>,
}

impl AdvanceRegister<'_> {
    /// Original journal idempotency key.
    pub fn reference(&self) -> &str {
        &self.capture.fact.details().source_fact_ref
    }

    /// Run the installed RU register writer on its engine-local driver.
    pub async fn write(
        &self,
        driver: impl VatSqlDriver,
        ctx: &TenantCtx,
        now: i64,
        standalone: bool,
    ) -> Result<RegisteredAdvance> {
        let mut repo = SqlRuVatRepo(CaptureDriver {
            inner: driver,
            register: self,
            now,
        });
        if let Some(body) = &self.positive_request {
            let key = "ru.vat.advance.open";
            aifina_tax::adapters::dispatch::authorize(
                ctx,
                dispatch::command_ability(key),
                standalone,
            )?;
            let raw = dispatch::dispatch(&mut repo, &ctx.org_id, key, body, self.reference(), now)
                .await?
                .ok_or_else(|| invalid("missing VAT registration"))?;
            serde_json::from_str(&raw).map_err(invalid)
        } else {
            repo.register_rounded_advance(ctx, &self.capture, now, standalone)
                .await
        }
    }
}

struct CaptureDriver<'a, D> {
    inner: D,
    register: &'a AdvanceRegister<'a>,
    now: i64,
}

impl<D: VatSqlDriver> VatSqlDriver for CaptureDriver<'_, D> {
    fn org_id(&self) -> &OrgId {
        self.inner.org_id()
    }
    async fn lock_tax_unit(&mut self, unit: &TaxId) -> Result<()> {
        self.inner.lock_tax_unit(unit).await
    }
    async fn lock_settlement_contract(&mut self, key: String) -> Result<()> {
        self.inner.lock_settlement_contract(key).await
    }
    async fn exec(&mut self, sql: &'static str, args: Vec<SqlParam>) -> Result<u64> {
        self.inner.exec(sql, args).await
    }
    async fn fetch_all(&mut self, sql: &'static str, args: Vec<SqlParam>) -> Result<Vec<SqlRow>> {
        self.inner.fetch_all(sql, args).await
    }
    async fn commit_tax_event_id(
        &mut self,
        unit: &TaxId,
        doc: &DocumentId,
        period: Option<&str>,
        key: &str,
        now: i64,
    ) -> Result<TaxId> {
        if let Some(event) = &self.register.cash_event {
            if unit != self.register.capture.unit
                || doc != self.register.document
                || period.is_some()
                || key != format!("{}:tax", self.register.reference())
                || self.now != now
            {
                return Err(invalid("cash and VAT event scopes differ"));
            }
            return Ok(event.clone());
        }
        self.inner
            .commit_tax_event_id(unit, doc, period, key, now)
            .await
    }
    async fn seal_vat_gl(
        &mut self,
        _: &VatGlPosting,
        _: CurrencyCode,
        _: i64,
    ) -> Result<JournalEntryId> {
        Err(invalid(
            "capture requires the VAT position from its sealed journal",
        ))
    }
}
