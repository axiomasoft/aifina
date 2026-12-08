//! SQLite 3.54+ STRICT implementation of `PinnedPolicyRepository`, `PeriodRoutingRepository` and `JournalRepository`.
use super::{amendments, db_err};
use crate::adapters::{coa::SqliteCoaRepository, journal::Repository as SqliteJournalRepo};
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
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

pub(crate) struct SqlitePeriodRoutingRepo<'a> {
    conn: &'a Connection,
    ctx: &'a TenantCtx,
    now_ms: i64,
    request_hash: String,
    idempotency_key: &'a str,
}

impl<'a> SqlitePeriodRoutingRepo<'a> {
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
        }
    }

    fn journal_repo(&self) -> SqliteJournalRepo<'_> {
        SqliteJournalRepo {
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

impl JournalRepository for SqlitePeriodRoutingRepo<'_> {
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

impl PinnedPolicyRepository for SqlitePeriodRoutingRepo<'_> {
    async fn load_statutory_policy(
        &mut self,
        _valid_on: BusinessDate,
    ) -> Result<PinnedStatutoryPolicy, ProblemDetails> {
        let raw: Option<String> = self
            .conn
            .query_row(
                include_str!("../../../sql/periods/queries/read_policy.sql"),
                params![self.ctx.org_id.as_str()],
                |r| r.get(0),
            )
            .optional()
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
        let row = self
            .conn
            .query_row(
                include_str!("../../../sql/periods/queries/resolve_tax_rate.sql"),
                params![
                    tax_code,
                    tax_point_date.to_string(),
                    self.ctx.org_id.as_str(),
                    policy.pack_sha256,
                    self.now_ms
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                    ))
                },
            )
            .optional()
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
        let base_row = self
            .conn
            .query_row(
                include_str!("../../../sql/periods/queries/read_fiscal_state.sql"),
                params![
                    self.ctx.org_id.as_str(),
                    "PROFIT_TAX_BASE",
                    i64::from(fiscal_year)
                ],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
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
        let row: Option<(String, i64)> = self
            .conn
            .query_row(
                include_str!("../../../sql/periods/read_lock.sql"),
                params![self.ctx.org_id.as_str(), book.as_str(), month],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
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
        let row = self
            .conn
            .query_row(
                include_str!("../../../sql/periods/queries/read_tax_lock.sql"),
                params![self.ctx.org_id.as_str(), tax_regime, period],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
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
        SqliteCoaRepository::new(self.conn)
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

impl PeriodRoutingRepository for SqlitePeriodRoutingRepo<'_> {
    async fn save_statutory_policy(
        &mut self,
        policy: &PinnedStatutoryPolicy,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let id = PrefixedUlid::generate("cfg").map_err(db_err)?;
        let jcs = canonicalize_jcs_string(policy).map_err(db_err)?;
        self.conn
            .execute(
                include_str!("../../../sql/periods/queries/upsert_policy.sql"),
                params![id.as_str(), self.ctx.org_id.as_str(), now_ms, jcs],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn save_fiscal_year_tax_state(
        &mut self,
        state: &FiscalYearTaxState,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let id = PrefixedUlid::generate("tax").map_err(db_err)?;
        self.conn
            .execute(
                include_str!("../../../sql/periods/queries/insert_fiscal_state.sql"),
                params![
                    id.as_str(),
                    self.ctx.org_id.as_str(),
                    now_ms,
                    "PROFIT_TAX_BASE",
                    i64::from(state.fiscal_year),
                    state.paid_on.to_string(),
                    state.profit_base.minor,
                    state.profit_base.currency.as_str()
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn record_tax_amended_delta(
        &mut self,
        delta: &AmendedTaxDeltaRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_tax_amended_delta(self.conn, self.ctx, delta)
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
            self.ctx,
            amendments::SnapshotLinkInput {
                link_id,
                amended_delta_id,
                filing_unit_id,
                pack_sha256,
                rule_snapshot_hash,
                linked_at_ms,
            },
        )
    }

    async fn record_buyer_consent(
        &mut self,
        consent: &BuyerConsentRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_buyer_consent(self.conn, self.ctx, consent)
    }

    async fn load_buyer_consent(
        &mut self,
        original_doc_id: &DocumentId,
        adjustment_doc_id: &DocumentId,
    ) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails> {
        amendments::load_buyer_consent(self.conn, self.ctx, original_doc_id, adjustment_doc_id)
    }

    async fn record_vat_registration(
        &mut self,
        record: &VatRegisterRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_vat_registration(self.conn, self.ctx, record)
    }

    async fn record_lot_lineage_edge(
        &mut self,
        edge: &LotLineageRecord,
    ) -> Result<(), ProblemDetails> {
        amendments::record_lot_lineage_edge(self.conn, self.ctx, edge)
    }

    async fn read_lot_lineage(
        &mut self,
        lot_id: &PrefixedUlid,
    ) -> Result<LotLineageGraph, ProblemDetails> {
        amendments::read_lot_lineage(self.conn, self.ctx, lot_id)
    }
}
