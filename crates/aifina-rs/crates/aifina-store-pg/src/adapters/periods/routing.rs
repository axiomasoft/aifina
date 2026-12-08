//! PostgreSQL 19 implementation of `PinnedPolicyRepository`, `PeriodRoutingRepository` and `JournalRepository`.
use super::{amendments, db_err};
use crate::adapters::{coa::PgCoaRepository, journal::Repository as PgJournalRepo};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PrefixedUlid, ProblemDetails,
    RationalRate, RoundingMode, TenantCtx, canonicalize_jcs_string,
    domain::temporal::TemporalSlice, jcs_sha256_hex,
};
use aifina_ledger::{
    domain::{
        coa::{AccountVersion, BookScope},
        journal::sealed::SealedGroup,
        periods::{
            statutory_policy::{
                AmendedTaxDeltaRecord, FiscalYearTaxState, PinnedStatutoryPolicy, PinnedTaxRate,
                TaxPeriodLockSnapshot, require_sha256_hex,
            },
            vat_lineage_types::{
                BuyerConsentRecord, LotLineageGraph, LotLineageRecord, VatRegisterRecord,
            },
        },
        settlement::{PeriodLockState, TaxPeriodLockState},
    },
    ports::{
        coa::CoaRepository,
        journal::JournalRepository,
        periods::{PeriodRoutingRepository, PinnedPolicyRepository},
    },
};
use serde_json::json;

pub(crate) struct PgPeriodRoutingRepo<'a> {
    conn: &'a mut sqlx::PgConnection,
    ctx: &'a TenantCtx,
    now_ms: i64,
    request_hash: String,
    idempotency_key: &'a str,
}

impl<'a> PgPeriodRoutingRepo<'a> {
    pub(crate) fn new(
        conn: &'a mut sqlx::PgConnection,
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
        }
    }

    fn journal_repo(&mut self) -> PgJournalRepo<'_> {
        PgJournalRepo {
            conn: self.conn,
            ctx: self.ctx,
            now: self.now_ms,
            soft_override: false,
            request_hash: self.request_hash.clone(),
            key: self.idempotency_key,
        }
    }
}

fn parse_rounding(raw: &str) -> Result<RoundingMode, ProblemDetails> {
    match raw {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        other => Err(db_err(format!("unsupported rounding_mode `{other}`"))),
    }
}

impl JournalRepository for PgPeriodRoutingRepo<'_> {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        self.journal_repo().account_version(id).await
    }

    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails> {
        self.journal_repo().original_group(id).await
    }

    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        self.journal_repo().seal_group(group).await
    }
}

impl PinnedPolicyRepository for PgPeriodRoutingRepo<'_> {
    async fn load_statutory_policy(
        &mut self,
        _valid_on: BusinessDate,
    ) -> Result<PinnedStatutoryPolicy, ProblemDetails> {
        let raw: Option<String> =
            sqlx::query_scalar(include_str!("../../../sql/periods/queries/read_policy.sql"))
                .bind(self.ctx.org_id.as_str())
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(db_err)?;
        let raw = raw.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.ledger.missing_statutory_policy",
                "pinned statutory policy is required before late posting",
            )
            .with_status(422)
        })?;
        let policy: PinnedStatutoryPolicy = serde_json::from_str(&raw).map_err(db_err)?;
        policy.validate()?;
        Ok(policy)
    }

    async fn resolve_tax_rate(
        &mut self,
        tax_code: &str,
        tax_point_date: BusinessDate,
    ) -> Result<PinnedTaxRate, ProblemDetails> {
        let policy = self.load_statutory_policy(tax_point_date).await?;
        type Row = (
            String,
            i64,
            i64,
            String,
            String,
            String,
            String,
            Option<String>,
        );
        let row: Option<Row> = sqlx::query_as(include_str!(
            "../../../sql/periods/queries/resolve_tax_rate.sql"
        ))
        .bind(tax_code)
        .bind(tax_point_date.to_string())
        .bind(self.ctx.org_id.as_str())
        .bind(&policy.pack_sha256)
        .bind(self.now_ms)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let (id, num, den, rounding_raw, pack_sha256, rule_key, valid_from, valid_to) = row
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.missing_tax_rate",
                    format!("no pinned tax_rule for {tax_code} on {tax_point_date}"),
                )
                .with_status(422)
            })?;
        require_sha256_hex("packSha256", &pack_sha256)?;
        let rounding = parse_rounding(&rounding_raw)?;
        let rate = RationalRate::new(num, den).map_err(db_err)?;
        let rule_snapshot_hash = jcs_sha256_hex(&json!({
            "packSha256": pack_sha256,
            "rateDen": den.to_string(),
            "rateNum": num.to_string(),
            "roundingMode": rounding_raw,
            "ruleId": id,
            "ruleKey": rule_key,
            "taxCode": tax_code,
            "validFrom": valid_from,
            "validTo": valid_to,
        }))
        .map_err(db_err)?;
        Ok(PinnedTaxRate {
            rule_version_id: PrefixedUlid::parse(&id).map_err(db_err)?,
            rate,
            rounding,
            pack_sha256,
            rule_snapshot_hash,
        })
    }

    async fn load_fiscal_year_tax_state(
        &mut self,
        fiscal_year: i16,
        currency: CurrencyCode,
    ) -> Result<FiscalYearTaxState, ProblemDetails> {
        let base_row: Option<(Option<i64>, String, Option<String>)> = sqlx::query_as(include_str!(
            "../../../sql/periods/queries/read_fiscal_state.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind("PROFIT_TAX_BASE")
        .bind(i64::from(fiscal_year))
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let (base_minor, paid_on_raw, stored_currency) = base_row.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.ledger.missing_fiscal_tax_state",
                format!("no persisted profit tax base for fiscal year {fiscal_year}"),
            )
            .with_status(422)
        })?;
        let minor = base_minor.ok_or_else(|| db_err("missing profit tax base value"))?;
        if let Some(code) = stored_currency
            && code != currency.as_str()
        {
            return Err(db_err("fiscal tax state currency mismatch"));
        }
        Ok(FiscalYearTaxState {
            fiscal_year,
            profit_base: Money::new(minor, currency).map_err(db_err)?,
            paid_on: BusinessDate::parse(&paid_on_raw).map_err(db_err)?,
        })
    }

    async fn read_book_period_state(
        &mut self,
        book: BookScope,
        month: &str,
    ) -> Result<(PeriodLockState, i64), ProblemDetails> {
        let row: Option<(String, i64)> =
            sqlx::query_as(include_str!("../../../sql/periods/read_lock.sql"))
                .bind(self.ctx.org_id.as_str())
                .bind(book.as_str())
                .bind(month)
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(db_err)?;
        match row {
            Some((s, e)) => Ok((PeriodLockState::parse(&s)?, e)),
            None => Ok((PeriodLockState::Open, 1)),
        }
    }

    async fn read_tax_period_state(
        &mut self,
        tax_regime: &str,
        period: &str,
    ) -> Result<TaxPeriodLockSnapshot, ProblemDetails> {
        type Row = (String, i64, Option<String>, Option<String>, Option<String>);
        let row: Option<Row> = sqlx::query_as(include_str!(
            "../../../sql/periods/queries/read_tax_lock.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(tax_regime)
        .bind(period)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        match row {
            Some((status, lock_epoch, filing_unit, pack_sha256, rule_snapshot_hash)) => {
                Ok(TaxPeriodLockSnapshot {
                    state: TaxPeriodLockState::parse(&status)?,
                    lock_epoch,
                    filing_unit_id: filing_unit
                        .map(|s| PrefixedUlid::parse(&s))
                        .transpose()
                        .map_err(db_err)?,
                    pack_sha256,
                    rule_snapshot_hash,
                })
            }
            None => Ok(TaxPeriodLockSnapshot {
                state: TaxPeriodLockState::Open,
                lock_epoch: 1,
                filing_unit_id: None,
                pack_sha256: None,
                rule_snapshot_hash: None,
            }),
        }
    }

    async fn resolve_account_version(
        &mut self,
        book: BookScope,
        code: &str,
        valid_on: BusinessDate,
        known_at_ms: i64,
    ) -> Result<AccountVersion, ProblemDetails> {
        PgCoaRepository::new(self.conn)
            .resolve_account_by_code(
                self.ctx,
                book,
                code,
                TemporalSlice {
                    valid_on,
                    known_at_ms,
                },
            )
            .await?
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.ledger.missing_account_version",
                    format!("account {book:?}/{code} not active on {valid_on}"),
                )
                .with_status(422)
            })
    }
}

impl PeriodRoutingRepository for PgPeriodRoutingRepo<'_> {
    async fn save_statutory_policy(
        &mut self,
        policy: &PinnedStatutoryPolicy,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let id = PrefixedUlid::generate("cfg").map_err(db_err)?;
        let jcs = canonicalize_jcs_string(policy).map_err(db_err)?;
        sqlx::query(include_str!(
            "../../../sql/periods/queries/upsert_policy.sql"
        ))
        .bind(id.as_str())
        .bind(self.ctx.org_id.as_str())
        .bind(now_ms)
        .bind(jcs)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn save_fiscal_year_tax_state(
        &mut self,
        state: &FiscalYearTaxState,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let id = PrefixedUlid::generate("tax").map_err(db_err)?;
        sqlx::query(include_str!(
            "../../../sql/periods/queries/insert_fiscal_state.sql"
        ))
        .bind(id.as_str())
        .bind(self.ctx.org_id.as_str())
        .bind(now_ms)
        .bind("PROFIT_TAX_BASE")
        .bind(i64::from(state.fiscal_year))
        .bind(state.paid_on.to_string())
        .bind(state.profit_base.minor)
        .bind(state.profit_base.currency.as_str())
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn record_tax_amended_delta(
        &mut self,
        delta: &AmendedTaxDeltaRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_tax_amended_delta(self.conn, delta).await
    }

    async fn link_amended_delta_snapshot(
        &mut self,
        link_id: &PrefixedUlid,
        amended_delta_id: &PrefixedUlid,
        filing_unit_id: &PrefixedUlid,
        pack_sha256: &str,
        rule_snapshot_hash: &str,
        linked_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        amendments::link_amended_delta_snapshot(
            self.conn,
            link_id,
            amended_delta_id,
            filing_unit_id,
            pack_sha256,
            rule_snapshot_hash,
            linked_at_ms,
        )
        .await
    }

    async fn record_buyer_consent(
        &mut self,
        consent: &BuyerConsentRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_buyer_consent(self.conn, self.ctx, consent).await
    }

    async fn load_buyer_consent(
        &mut self,
        original_doc_id: &DocumentId,
        adjustment_doc_id: &DocumentId,
    ) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails> {
        amendments::load_buyer_consent(self.conn, self.ctx, original_doc_id, adjustment_doc_id)
            .await
    }

    async fn record_vat_registration(
        &mut self,
        record: &VatRegisterRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_vat_registration(self.conn, self.ctx, record).await
    }

    async fn record_lot_lineage_edge(
        &mut self,
        edge: &LotLineageRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_lot_lineage_edge(self.conn, self.ctx, edge).await
    }

    async fn read_lot_lineage(
        &mut self,
        lot_id: &PrefixedUlid,
    ) -> Result<LotLineageGraph, ProblemDetails> {
        amendments::read_lot_lineage(self.conn, self.ctx, lot_id).await
    }
}
