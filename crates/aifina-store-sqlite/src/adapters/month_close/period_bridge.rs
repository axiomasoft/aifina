//! Delegates `PinnedPolicyRepository` and `PeriodRoutingRepository` on [`SqliteSettlementRepository`]
//! to [`SqlitePeriodRoutingRepo`].

use aifina_core::{BusinessDate, CurrencyCode, DocumentId, PrefixedUlid, ProblemDetails};
use aifina_ledger::domain::coa::{AccountVersion, BookScope};
use aifina_ledger::domain::periods::statutory_policy::{
    AmendedTaxDeltaRecord, FiscalYearTaxState, PinnedStatutoryPolicy, PinnedTaxRate,
    TaxPeriodLockSnapshot,
};
use aifina_ledger::domain::periods::vat_lineage_types::{
    BuyerConsentRecord, LotLineageGraph, LotLineageRecord, VatRegisterRecord,
};
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_ledger::ports::periods::{PeriodRoutingRepository, PinnedPolicyRepository};

use crate::adapters::periods::routing::SqlitePeriodRoutingRepo;
use crate::adapters::settlement::SqliteSettlementRepository;

impl SqliteSettlementRepository<'_> {
    fn period_repo(&self) -> SqlitePeriodRoutingRepo<'_> {
        SqlitePeriodRoutingRepo::new(
            self.conn,
            self.ctx,
            self.now_ms,
            self.request_hash.clone(),
            self.idempotency_key,
        )
    }
}

impl PinnedPolicyRepository for SqliteSettlementRepository<'_> {
    async fn load_statutory_policy(
        &mut self,
        valid_on: BusinessDate,
    ) -> Result<PinnedStatutoryPolicy, ProblemDetails> {
        self.period_repo().load_statutory_policy(valid_on).await
    }

    async fn resolve_tax_rate(
        &mut self,
        code: &str,
        d: BusinessDate,
    ) -> Result<PinnedTaxRate, ProblemDetails> {
        self.period_repo().resolve_tax_rate(code, d).await
    }

    async fn load_fiscal_year_tax_state(
        &mut self,
        fy: i16,
        c: CurrencyCode,
    ) -> Result<FiscalYearTaxState, ProblemDetails> {
        self.period_repo().load_fiscal_year_tax_state(fy, c).await
    }

    async fn read_book_period_state(
        &mut self,
        b: BookScope,
        m: &str,
    ) -> Result<(PeriodLockState, i64), ProblemDetails> {
        self.period_repo().read_book_period_state(b, m).await
    }

    async fn read_tax_period_state(
        &mut self,
        r: &str,
        p: &str,
    ) -> Result<TaxPeriodLockSnapshot, ProblemDetails> {
        self.period_repo().read_tax_period_state(r, p).await
    }

    async fn resolve_account_version(
        &mut self,
        b: BookScope,
        code: &str,
        d: BusinessDate,
        k: i64,
    ) -> Result<AccountVersion, ProblemDetails> {
        self.period_repo()
            .resolve_account_version(b, code, d, k)
            .await
    }
}

impl PeriodRoutingRepository for SqliteSettlementRepository<'_> {
    async fn save_statutory_policy(
        &mut self,
        p: &PinnedStatutoryPolicy,
        valid_from: BusinessDate,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        self.period_repo()
            .save_statutory_policy(p, valid_from, now)
            .await
    }

    async fn save_fiscal_year_tax_state(
        &mut self,
        s: &FiscalYearTaxState,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        self.period_repo().save_fiscal_year_tax_state(s, now).await
    }

    async fn record_tax_amended_delta(
        &mut self,
        d: &AmendedTaxDeltaRecord,
    ) -> Result<(), ProblemDetails> {
        self.period_repo().record_tax_amended_delta(d).await
    }

    async fn link_amended_delta_snapshot(
        &mut self,
        l: &PrefixedUlid,
        d: &PrefixedUlid,
        f: &PrefixedUlid,
        p: &str,
        r: &str,
        t: i64,
    ) -> Result<(), ProblemDetails> {
        self.period_repo()
            .link_amended_delta_snapshot(l, d, f, p, r, t)
            .await
    }

    async fn record_buyer_consent(&mut self, c: &BuyerConsentRecord) -> Result<(), ProblemDetails> {
        self.period_repo().record_buyer_consent(c).await
    }

    async fn load_buyer_consent(
        &mut self,
        o: &DocumentId,
        a: &DocumentId,
    ) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails> {
        self.period_repo().load_buyer_consent(o, a).await
    }

    async fn record_vat_registration(
        &mut self,
        r: &VatRegisterRecord,
    ) -> Result<(), ProblemDetails> {
        self.period_repo().record_vat_registration(r).await
    }

    async fn record_lot_lineage_edge(
        &mut self,
        e: &LotLineageRecord,
    ) -> Result<(), ProblemDetails> {
        self.period_repo().record_lot_lineage_edge(e).await
    }

    async fn read_lot_lineage(
        &mut self,
        l: &PrefixedUlid,
    ) -> Result<LotLineageGraph, ProblemDetails> {
        self.period_repo().read_lot_lineage(l).await
    }
}
