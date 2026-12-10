//! Bridge between the borrowed data-plane transaction and its real journal writer.
use super::super::{coa::SqliteCoaRepository, tax::transaction::Transaction};
use super::*;
use aifina_bridges::finbridge::{Movement, PostingDimensions};
use aifina_core::{BusinessDate, Money, QtyMicro, domain::temporal::TemporalSlice};
use aifina_ledger::{
    domain::{
        coa::{BookScope, LegInput, LegSide},
        dimensions::HotDimensionSlots,
        journal::{
            JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
            sealed::SealedGroup,
        },
    },
    ports::coa::CoaRepository,
};
use aifina_pack_ru_connector::vat::rounded_advance::RegisteredAdvance;
use futures_util::FutureExt;

/// Engine-local operations on the connection already held by the command bus.
pub trait JournalTx: TaxStorePort {
    /// Row lock retained until the receipt transaction commits.
    const SHARE_ROW_LOCK: &'static str;
    /// Acquire transaction resources in the same namespace as settlement.
    fn serialize(&mut self, keys: &[String]) -> impl Future<Output = Result<()>> + Send;
    /// Deployment mode for register authorization.
    const STANDALONE: bool;
    /// Register the actual advance on the underlying VAT driver.
    fn register_advance(
        &mut self,
        ctx: &TenantCtx,
        register: &AdvanceRegister<'_>,
        now: i64,
    ) -> impl Future<Output = Result<RegisteredAdvance>> + Send;
    /// Apply statutory registers using the same scoped transaction.
    fn vat(
        &mut self,
        ctx: &TenantCtx,
        op: &str,
        body: &serde_json::Value,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<Option<String>>> + Send;
    /// Resolve actual account versions and emit the journal on the caller's connection.
    fn post(
        &mut self,
        ctx: &TenantCtx,
        event: &JournalEvent<'_>,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<SealedGroup>> + Send;
}

/// Resolved dimensions and postings emitted by a single economic event.
pub struct JournalEvent<'a> {
    /// Book date.
    pub date: BusinessDate,
    /// Original economic date.
    pub economic: BusinessDate,
    /// Validated local party, contract and document.
    pub dims: &'a PostingDimensions,
    /// Independent movement pairs.
    pub movements: &'a [Movement],
    /// Verified organization functional currency.
    pub currency: aifina_core::CurrencyCode,
}

impl JournalEvent<'_> {
    /// Construct both emissions from the temporal CoA on this transaction.
    pub async fn group(
        &self,
        repo: &mut impl CoaRepository,
        ctx: &TenantCtx,
        now: i64,
    ) -> Result<PostingGroup> {
        let slice = TemporalSlice {
            valid_on: self.date,
            known_at_ms: now,
        };
        let mut entries = Vec::new();
        for book in [BookScope::Rsbu, BookScope::Mgmt] {
            let mut lines = Vec::new();
            let mut pairs = Vec::new();
            for pair in self.movements {
                if pair.amount.currency != self.currency {
                    return Err(invalid("missing functional currency conversion"));
                }
                let nu = Money::zero(self.currency);
                let debit = u16::try_from(lines.len() + 1).map_err(invalid)?;
                for (side, code) in [(LegSide::Debit, pair.debit), (LegSide::Credit, pair.credit)] {
                    let scoped = repo.resolve_account_by_code(ctx, book, code, slice).await?;
                    let av = match scoped {
                        Some(version) => Some(version),
                        None => {
                            repo.resolve_account_by_code(ctx, BookScope::Shared, code, slice)
                                .await?
                        }
                    }
                    .ok_or_else(|| {
                        invalid(format!("missing {book} account {code} on {}", self.date))
                    })?;
                    let hot = HotDimensionSlots {
                        party_id: Some(self.dims.buyer.clone()),
                        contract_id: self.dims.contract.clone(),
                        ..Default::default()
                    };
                    lines.push(JournalLine {
                        leg: LegInput {
                            account_version_id: av.id,
                            side,
                            amount: pair.amount,
                            base_amount: pair.amount,
                            hot_slots: hot,
                            extra_dims: Default::default(),
                        },
                        nu_amount: nu,
                        qty_micro: QtyMicro(0),
                        dimension_set_id: None,
                        pbu18_origin: None,
                        tax_diff_code: None,
                        tax_calculation_id: None,
                    });
                }
                pairs.push(JournalPair {
                    debit_line_no: debit,
                    credit_line_no: debit + 1,
                    base_amount: pair.amount,
                    nu_amount: nu,
                });
            }
            entries.push(JournalEntry {
                book_code: book,
                occurred_on: None,
                lines,
                pairs,
            });
        }
        Ok(PostingGroup {
            document_id: self.dims.legal_document.clone(),
            economic_date: self.economic,
            doc_signed_on: self.economic,
            occurred_on: self.date,
            edo_received_on: None,
            tax_period_nu: None,
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: self.currency,
            recon_bridge_code: ReconBridgeCode::Identical,
            entries,
        })
    }
}
impl JournalTx for Transaction<'_> {
    const SHARE_ROW_LOCK: &'static str = ""; // BEGIN IMMEDIATE already reserves the writer.
    fn serialize(&mut self, _: &[String]) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(super::super::settlement::locks::verify_writer_lock(self.0))
    }
    const STANDALONE: bool = true;
    fn register_advance(
        &mut self,
        ctx: &TenantCtx,
        register: &AdvanceRegister<'_>,
        now: i64,
    ) -> impl Future<Output = Result<RegisteredAdvance>> + Send {
        let driver =
            super::super::ru_vat::SqliteVatDriver::with_ctx(self.0, ctx, register.reference());
        std::future::ready(
            register
                .write(driver, ctx, now, Self::STANDALONE)
                .now_or_never()
                .ok_or_else(|| invalid("SQLite VAT registration yielded"))
                .and_then(|r| r),
        )
    }
    fn vat(
        &mut self,
        ctx: &TenantCtx,
        op: &str,
        body: &serde_json::Value,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<Option<String>>> + Send {
        std::future::ready(super::super::ru_vat::command(
            self.0, ctx, op, body, key, now,
        ))
    }
    fn post(
        &mut self,
        ctx: &TenantCtx,
        event: &JournalEvent<'_>,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<SealedGroup>> + Send {
        std::future::ready(
            async {
                let group = event
                    .group(&mut SqliteCoaRepository::new(self.0), ctx, now)
                    .await?;
                super::super::journal::commit_document(self.0, ctx, group, key, now).await
            }
            .now_or_never()
            .ok_or_else(|| invalid("SQLite journal yielded"))
            .and_then(|r| r),
        )
    }
}
