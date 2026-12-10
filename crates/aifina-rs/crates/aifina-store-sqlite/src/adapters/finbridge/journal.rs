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
pub trait JournalTx: aifina_pack_ru_connector::usn::UsnStore {
    /// Dialect expression from the statement reconciler for the bank account’s dedicated GL account.
    const BANK_LEDGER_ACCOUNT: &'static str;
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
    /// Correct the originating sales-book row for a sealed advance reclassification.
    fn reclassify_vat(
        &mut self,
        ctx: &TenantCtx,
        batch: &aifina_ledger::domain::settlement::SettlementBatch,
        key: &str,
    ) -> impl Future<Output = Result<()>> + Send;
    /// Apply statutory registers using the same scoped transaction.
    fn vat(
        &mut self,
        ctx: &TenantCtx,
        op: &str,
        body: &serde_json::Value,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<Option<String>>> + Send;
    /// Persist the statutory effects against the journals sealed by this fact.
    fn settlement_books(
        &mut self,
        ctx: &TenantCtx,
        register: &SettlementRegister<'_>,
        now: i64,
    ) -> impl Future<Output = Result<()>> + Send;
    /// Reverse a verified original group with its real line identities.
    fn reverse(
        &mut self,
        ctx: &TenantCtx,
        cmd: aifina_ledger::application::red_storno_service::ReverseCommand,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<SealedGroup>> + Send;
    /// Resolve actual account versions and emit the journal on the caller's connection.
    fn post(
        &mut self,
        ctx: &TenantCtx,
        event: &JournalEvent<'_>,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<SealedGroup>> + Send;
}

#[derive(Clone, Copy)]
pub(super) enum RevenueValuation {
    None,
    Recognition,
    CreditExpense(Money),
}

/// Resolved dimensions and postings emitted by a single economic event.
pub struct JournalEvent<'a> {
    /// Book date.
    pub date: BusinessDate,
    /// Original economic date.
    pub economic: BusinessDate,
    /// Validated local party, contract and document.
    pub dims: &'a PostingDimensions,
    /// Management counterparts configured through the settlement account-role command.
    pub management_accounts: &'a BTreeMap<String, String>,
    /// Source document accounting dimensions.
    pub direction: Option<PrefixedUlid>,
    /// Article attributed by the registered local document.
    pub article: Option<PrefixedUlid>,
    pub(super) valuation: RevenueValuation,
    /// Independent movement pairs.
    pub movements: &'a [Movement],
    /// Verified organization functional currency.
    pub currency: aifina_core::CurrencyCode,
}

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn journal_dimensions(
        &mut self,
        dims: &PostingDimensions,
    ) -> Result<(
        BTreeMap<String, String>,
        Option<PrefixedUlid>,
        Option<PrefixedUlid>,
    )> {
        let management_accounts = self
            .rows(
                include_str!("../../../sql/finbridge/management_accounts.sql"),
                [],
            )
            .await?
            .into_iter()
            .map(|r| (r["statutory"].clone(), r["management"].clone()))
            .collect();
        let mut direction = None;
        let mut article = None;
        if let Some(doc) = &dims.legal_document {
            let r=settlement::unique(self.rows("SELECT h.direction_id,CAST(h.ext AS TEXT) AS ext FROM doc_header h JOIN core_organization o ON o.id=h.org_id WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5))) AND h.org_id=$2 AND h.id=$3",[doc.as_str().into()]).await?,"journal source document")?;
            direction = r
                .get("direction_id")
                .map(|v| PrefixedUlid::parse_with_prefix("dir", v))
                .transpose()
                .map_err(invalid)?;
            let ext: serde_json::Value = serde_json::from_str(&r["ext"]).map_err(invalid)?;
            article = ext["articleId"]
                .as_str()
                .map(|v| PrefixedUlid::parse_with_prefix("art", v))
                .transpose()
                .map_err(invalid)?;
        }
        Ok((management_accounts, direction, article))
    }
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
                let zero = Money::zero(self.currency);
                let (nu_debit, nu_credit) = match (book, self.valuation) {
                    (BookScope::Rsbu, RevenueValuation::Recognition) => (pair.amount, pair.amount),
                    (BookScope::Rsbu, RevenueValuation::CreditExpense(net))
                        if pair.debit == "91.02" =>
                    {
                        (net, zero)
                    }
                    _ => (zero, zero),
                };
                let debit = u16::try_from(lines.len() + 1).map_err(invalid)?;
                for (side, code) in [(LegSide::Debit, pair.debit), (LegSide::Credit, pair.credit)] {
                    let code = if book == BookScope::Mgmt {
                        self.management_accounts
                            .get(code)
                            .map_or(code, String::as_str)
                    } else {
                        code
                    };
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
                        direction_id: self.direction.clone(),
                        article_id: self.article.clone(),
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
                        nu_amount: if side == LegSide::Debit {
                            nu_debit
                        } else {
                            nu_credit
                        },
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
                    nu_amount: nu_debit,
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
            tax_period_nu: (!matches!(self.valuation, RevenueValuation::None))
                .then(|| self.date.to_string()[..7].into()),
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: self.currency,
            recon_bridge_code: ReconBridgeCode::Identical,
            entries,
        })
    }
}
impl JournalTx for Transaction<'_> {
    const BANK_LEDGER_ACCOUNT: &'static str =
        <Self as aifina_pack_ru_bank::statement::StatementStore>::BANK_LEDGER_ACCOUNT;
    const SHARE_ROW_LOCK: &'static str = ""; // BEGIN IMMEDIATE already reserves the writer.
    fn serialize(&mut self, _: &[String]) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(super::super::settlement::locks::verify_writer_lock(self.0))
    }
    fn reclassify_vat(
        &mut self,
        ctx: &TenantCtx,
        batch: &aifina_ledger::domain::settlement::SettlementBatch,
        key: &str,
    ) -> impl Future<Output = Result<()>> + Send {
        let driver = crate::adapters::ru_vat::SqliteVatDriver::with_ctx(self.0, ctx, key);
        std::future::ready(
            aifina_pack_ru_connector::vat::sql_repo::SqlRuVatRepo(driver)
                .project_settlement_vat(batch)
                .now_or_never()
                .ok_or_else(|| invalid("SQLite advance reclassification yielded"))
                .and_then(|r| r),
        )
    }
    fn settlement_books(
        &mut self,
        ctx: &TenantCtx,
        register: &SettlementRegister<'_>,
        now: i64,
    ) -> impl Future<Output = Result<()>> + Send {
        std::future::ready((|| {
            let driver = crate::adapters::ru_vat::SqliteVatDriver::with_ctx(
                self.0,
                ctx,
                register.reference(),
            );
            register
                .write(driver, ctx, now)
                .now_or_never()
                .ok_or_else(|| invalid("SQLite settlement books yielded"))?
        })())
    }
    fn reverse(
        &mut self,
        ctx: &TenantCtx,
        cmd: aifina_ledger::application::red_storno_service::ReverseCommand,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<SealedGroup>> + Send {
        std::future::ready((|| {
            let mut repo = crate::adapters::journal::Repository {
                conn: self.0,
                ctx,
                now,
                soft_override: false,
                request_hash: aifina_core::jcs_sha256_hex(&cmd).map_err(|e| {
                    aifina_core::ProblemDetails::from_code(
                        "aifina.finbridge.storage",
                        e.to_string(),
                    )
                })?,
                key,
            };
            aifina_ledger::application::red_storno_service::RedStornoService::reverse(
                &mut repo, cmd, now,
            )
            .now_or_never()
            .ok_or_else(|| invalid("SQLite reversal yielded"))?
        })())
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
