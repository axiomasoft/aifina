//! SQLite 3.54+ STRICT `FxValuationRepository` implementation and FX audit semantic query.

use aifina_core::{
    BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_ledger::adapters::settlement_queries::FxRevaluationQueryFilter;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::fx::{
    ContractFxRule, ContractUeCalculator, ExchangeQuote, date_to_epoch_ms, epoch_ms_to_date,
    fx_error, gen_fx_id,
};
use aifina_ledger::domain::settlement::OpenItem;
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::fx::{
    FxOpenItemBasis, FxRevaluationRecord, FxValuationRepository, KudirSpreadEvent, PinnedFxConfig,
    SpotAccountBalance,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::{codec::open_item_from_row, db_err, repository::SqliteSettlementRepository};
use crate::adapters::coa::SqliteCoaRepository;

const FX_POLICY_KEY: &str = "ledger.fx_policy";

impl FxValuationRepository for SqliteSettlementRepository<'_> {
    async fn load_fx_config(&mut self) -> Result<Option<PinnedFxConfig>, ProblemDetails> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM org_setting WHERE org_id=?1 AND key=?2",
                params![self.ctx.org_id.as_str(), FX_POLICY_KEY],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        raw.map(|s| serde_json::from_str(&s).map_err(db_err))
            .transpose()
    }

    async fn save_fx_config(
        &mut self,
        config: &PinnedFxConfig,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let (jcs, id) = (
            canonicalize_jcs_string(config).map_err(db_err)?,
            gen_fx_id("set")?,
        );
        self.conn
            .execute(
                "INSERT INTO org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
                 VALUES (?1,?2,?3,?4,?5,'json',1,?3) \
                 ON CONFLICT (org_id,key) DO UPDATE SET value=excluded.value,declaration_version=org_setting.declaration_version+1,updated_at=excluded.updated_at",
                params![id.as_str(), self.ctx.org_id.as_str(), now_ms, FX_POLICY_KEY, jcs],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn load_currency_exponent(&mut self, ccy: CurrencyCode) -> Result<u8, ProblemDetails> {
        let exp: i64 = self
            .conn
            .query_row(
                "SELECT minor_exponent FROM ref_currency WHERE code=?1",
                params![ccy.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| {
                fx_error(
                    "aifina.ledger.missing_currency",
                    format!("missing `{ccy}`"),
                    422,
                )
            })?;
        u8::try_from(exp).map_err(db_err)
    }

    async fn load_exchange_quote(
        &mut self,
        from: CurrencyCode,
        to: CurrencyCode,
        on_or_before: BusinessDate,
    ) -> Result<ExchangeQuote, ProblemDetails> {
        let (e_fx, e_func) = (
            self.load_currency_exponent(from).await?,
            self.load_currency_exponent(to).await?,
        );
        if from == to {
            return Ok(ExchangeQuote {
                rate_ref: format!("par:{from}"),
                currency_from: from,
                currency_to: to,
                rate_date: on_or_before,
                rate_nano: 1_000_000_000,
                unit_scale: 1,
                e_fx,
                e_func,
                source: "PARITY".into(),
            });
        }
        let row = self
            .conn
            .query_row(
                "SELECT id,rate_date,source,rate_nano,unit_scale FROM ref_exchange_rate \
                 WHERE currency_from=?1 AND currency_to=?2 AND rate_date<=?3 ORDER BY rate_date DESC,created_at DESC LIMIT 1",
                params![from.as_str(), to.as_str(), date_to_epoch_ms(on_or_before)?],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| fx_error("aifina.ledger.missing_exchange_rate", format!("missing {from}->{to} <= {on_or_before}"), 422))?;
        Ok(ExchangeQuote {
            rate_ref: row.0,
            currency_from: from,
            currency_to: to,
            rate_date: epoch_ms_to_date(row.1)?,
            source: row.2,
            rate_nano: row.3,
            unit_scale: row.4,
            e_fx,
            e_func,
        })
    }

    async fn load_contract_fx_rule(
        &mut self,
        contract_id: &PrefixedUlid,
        as_of: BusinessDate,
        _now_ms: i64,
    ) -> Result<(CurrencyCode, ContractFxRule), ProblemDetails> {
        let (ccy_s, rule_json): (String, String) = self
            .conn
            .query_row(
                "SELECT c.currency, COALESCE((\
                   SELECT json_object('id',r.id,'contractId',r.contract_id,'clauseMode',r.fx_clause_mode,\
                     'rateDateShiftDays',r.rate_date_shift_days,'spreadBps',r.spread_bps,\
                     'corridorMinNano',r.corridor_min_nano,'corridorMaxNano',r.corridor_max_nano,\
                     'fixedRateNano',r.fixed_rate_nano,'validFrom',r.valid_from,'validTo',r.valid_to) \
                   FROM fin_contract_fx_rule r \
                   WHERE r.org_id=c.org_id AND r.contract_id=c.id AND r.superseded_by_id IS NULL \
                     AND r.valid_from<=?3 AND (r.valid_to IS NULL OR r.valid_to>?3) \
                   ORDER BY r.valid_from DESC,r.recorded_at DESC LIMIT 1\
                 ), json_object('contractId',c.id,'clauseMode',COALESCE(c.fx_clause_mode,'NONE'),\
                   'spreadBps',COALESCE(c.fx_spread_bps,0),'corridorMinNano',c.fx_corridor_min_nano,\
                   'corridorMaxNano',c.fx_corridor_max_nano,'fixedRateNano',c.fx_fixed_rate_nano,'validFrom',?3)) \
                 FROM cat_contract c WHERE c.org_id=?1 AND c.id=?2",
                params![self.ctx.org_id.as_str(), contract_id.as_str(), as_of.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| fx_error("aifina.ledger.foreign_scope_ref", "contract not found", 422))?;
        let rule: ContractFxRule = serde_json::from_str(&rule_json).map_err(db_err)?;
        Ok((CurrencyCode::parse(&ccy_s).map_err(db_err)?, rule))
    }

    async fn save_contract_fx_rule(
        &mut self,
        rule: &ContractFxRule,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        let (org, new_id) = (
            self.ctx.org_id.as_str(),
            rule.id.clone().unwrap_or(gen_fx_id("fxr")?),
        );
        let raw_active: Vec<(String, i64)> = {
            let mut st = self.conn.prepare(
                "SELECT json_object('id',id,'contractId',contract_id,'clauseMode',fx_clause_mode,\
                   'rateDateShiftDays',rate_date_shift_days,'spreadBps',spread_bps,\
                   'corridorMinNano',corridor_min_nano,'corridorMaxNano',corridor_max_nano,\
                   'fixedRateNano',fixed_rate_nano,'validFrom',valid_from,'validTo',valid_to), recorded_at \
                 FROM fin_contract_fx_rule WHERE org_id=?1 AND contract_id=?2 AND superseded_by_id IS NULL",
            ).map_err(db_err)?;
            st.query_map(params![org, rule.contract_id.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?
        };
        let active: Vec<(ContractFxRule, i64)> = raw_active
            .into_iter()
            .map(|(j, rec)| Ok((serde_json::from_str(&j).map_err(db_err)?, rec)))
            .collect::<Result<_, ProblemDetails>>()?;
        let existing: Vec<ContractFxRule> = active.iter().map(|(r, _)| r.clone()).collect();
        let (superseded_ids, split_slices) =
            ContractUeCalculator::split_overlapping_rules(&existing, rule);
        let eff_now_ms = active
            .iter()
            .filter(|(r, _)| r.id.as_ref().is_some_and(|id| superseded_ids.contains(id)))
            .map(|(_, rec)| rec.saturating_add(1))
            .fold(now_ms, i64::max);
        for pid in &superseded_ids {
            self.conn.execute("UPDATE fin_contract_fx_rule SET superseded_by_id=?3,superseded_at=?4 WHERE org_id=?1 AND id=?2", params![org, pid.as_str(), new_id.as_str(), eff_now_ms]).map_err(db_err)?;
        }
        insert_sqlite_contract_rule(self.conn, org, &new_id, rule, eff_now_ms)?;
        for slice in &split_slices {
            let sid = gen_fx_id("fxr")?;
            insert_sqlite_contract_rule(self.conn, org, &sid, slice, eff_now_ms)?;
        }
        Ok(new_id)
    }

    async fn load_open_items_for_reval(
        &mut self,
        book: BookScope,
        eval_date: BusinessDate,
    ) -> Result<Vec<FxOpenItemBasis>, ProblemDetails> {
        load_basis(self.conn, self.ctx, book, eval_date, None).await
    }

    async fn load_open_item_basis(
        &mut self,
        item: &OpenItem,
    ) -> Result<FxOpenItemBasis, ProblemDetails> {
        let far = BusinessDate::parse("9999-12-31").map_err(db_err)?;
        load_basis(self.conn, self.ctx, item.book_code, far, Some(&item.id))
            .await?
            .pop()
            .ok_or_else(|| fx_error("aifina.ledger.open_item_not_found", "basis missing", 404))
    }

    async fn lock_spot_account(
        &mut self,
        _book: BookScope,
        _code: &str,
        _ccy: CurrencyCode,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn load_spot_account_balance(
        &mut self,
        book: BookScope,
        code: &str,
        ccy: CurrencyCode,
        eval_date: BusinessDate,
    ) -> Result<SpotAccountBalance, ProblemDetails> {
        let (f_m, bu_m, nu_m, fc_opt, distinct_fc): (i64, i64, i64, Option<String>, i64) = self
            .conn
            .query_row(
                include_str!("../../../sql/fx_revaluation/spot_balance.sql"),
                params![
                    self.ctx.org_id.as_str(),
                    book.as_str(),
                    code,
                    ccy.as_str(),
                    eval_date.to_string()
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(db_err)?;
        Ok(SpotAccountBalance {
            foreign_minor: f_m,
            bu_base_minor: bu_m,
            nu_base_minor: nu_m,
            functional_currency: fc_opt
                .as_deref()
                .map(CurrencyCode::parse)
                .transpose()
                .map_err(db_err)?,
            distinct_func_currencies: distinct_fc,
        })
    }

    async fn load_active_stage2_revaluations(
        &mut self,
        book: BookScope,
        eval_date: BusinessDate,
        run: Option<&PrefixedUlid>,
    ) -> Result<Vec<FxRevaluationRecord>, ProblemDetails> {
        read_json_records(
            self.conn,
            include_str!("../../../sql/fx_revaluation/read_active.sql"),
            params![
                self.ctx.org_id.as_str(),
                Some(book.as_str()),
                Some(eval_date.to_string()),
                Some("MONTH_END_STAGE2"),
                run.map(PrefixedUlid::as_str),
                Option::<&str>::None
            ],
        )
    }

    async fn load_active_revaluations_by_source(
        &mut self,
        source_id: &str,
    ) -> Result<Vec<FxRevaluationRecord>, ProblemDetails> {
        read_json_records(
            self.conn,
            include_str!("../../../sql/fx_revaluation/read_active.sql"),
            params![
                self.ctx.org_id.as_str(),
                Option::<&str>::None,
                Option::<&str>::None,
                Option::<&str>::None,
                Option::<&str>::None,
                Some(source_id)
            ],
        )
    }

    async fn insert_fx_revaluation(
        &mut self,
        r: &FxRevaluationRecord,
    ) -> Result<(), ProblemDetails> {
        let jcs = canonicalize_jcs_string(r).map_err(db_err)?;
        self.conn
            .execute(
                include_str!("../../../sql/fx_revaluation/insert_fact.sql"),
                params![&jcs],
            )
            .map_err(db_err)?;
        crate::adapters::finbridge::advance_fx_version(
            &mut crate::adapters::tax::transaction::Transaction(self.conn),
            self.ctx,
            r.id.as_str(),
        )
        .await?;
        Ok(())
    }

    async fn record_kudir_spread_event(
        &mut self,
        event: &KudirSpreadEvent,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let (id, payload) = (
            gen_fx_id("out")?,
            canonicalize_jcs_string(event).map_err(db_err)?,
        );
        self.conn
            .execute(
                "INSERT INTO sync_outbox (id,org_id,created_at,idempotency_key,item_type,aggregate_id,logical_version,payload,policy,status,attempt_count) \
                 VALUES (?1,?2,?3,?4,'tax.kudir.fx_spread',?5,1,?6,'LOCAL_PROJECTION','PENDING',0)",
                params![id.as_str(), self.ctx.org_id.as_str(), now_ms, format!("kudir:fx_spread:{}", event.source_id), &event.source_id, &payload],
            )
            .map_err(db_err)?;
        Ok(())
    }
}

fn insert_sqlite_contract_rule(
    conn: &Connection,
    org: &str,
    id: &PrefixedUlid,
    rule: &ContractFxRule,
    recorded_at: i64,
) -> Result<(), ProblemDetails> {
    let jcs = canonicalize_jcs_string(rule).map_err(db_err)?;
    conn.execute(
        "INSERT INTO fin_contract_fx_rule (id,org_id,contract_id,fx_clause_mode,rate_date_shift_days,spread_bps,corridor_min_nano,corridor_max_nano,fixed_rate_nano,valid_from,valid_to,recorded_at,created_at_ms) \
         SELECT ?1,?2,?3->>'contractId',?3->>'clauseMode',CAST(?3->>'rateDateShiftDays' AS INTEGER),CAST(?3->>'spreadBps' AS INTEGER),\
           CAST(?3->>'corridorMinNano' AS INTEGER),CAST(?3->>'corridorMaxNano' AS INTEGER),CAST(?3->>'fixedRateNano' AS INTEGER),\
           ?3->>'validFrom',?3->>'validTo',?4,?4",
        params![id.as_str(), org, &jcs, recorded_at],
    ).map_err(db_err)?;
    Ok(())
}

fn read_json_records(
    conn: &Connection,
    sql: &str,
    p: impl rusqlite::Params,
) -> Result<Vec<FxRevaluationRecord>, ProblemDetails> {
    let mut st = conn.prepare(sql).map_err(db_err)?;
    let rows = st.query_map(p, |r| r.get::<_, String>(0)).map_err(db_err)?;
    rows.map(|r| serde_json::from_str(&r.map_err(db_err)?).map_err(db_err))
        .collect()
}

async fn load_basis(
    conn: &Connection,
    ctx: &TenantCtx,
    book: BookScope,
    eval_date: BusinessDate,
    item_id: Option<&PrefixedUlid>,
) -> Result<Vec<FxOpenItemBasis>, ProblemDetails> {
    let mut st = conn
        .prepare_cached(include_str!("../../../sql/fx_revaluation/load_basis.sql"))
        .map_err(db_err)?;
    let raw: Vec<_> = st
        .query_map(
            params![
                ctx.org_id.as_str(),
                book.as_str(),
                eval_date.to_string(),
                item_id.map(PrefixedUlid::as_str)
            ],
            |r| {
                Ok((
                    open_item_from_row(r),
                    r.get::<_, String>(31)?,
                    r.get::<_, String>(32)?,
                    r.get::<_, String>(33)?,
                ))
            },
        )
        .map_err(db_err)?
        .map(|res| {
            let (it, av, d, a) = res.map_err(db_err)?;
            Ok((it?, av, d, a))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    let mut out = Vec::with_capacity(raw.len());
    for (item, av_s, d_s, a_s) in raw {
        let av = SqliteCoaRepository::new(conn)
            .resolve_version_by_id(ctx, &PrefixedUlid::parse(&av_s).map_err(db_err)?)
            .await?
            .ok_or_else(|| db_err("account_version missing"))?;
        out.push(FxOpenItemBasis {
            item,
            account_version: av,
            direction_id: PrefixedUlid::parse(&d_s).map_err(db_err)?,
            article_id: PrefixedUlid::parse(&a_s).map_err(db_err)?,
        });
    }
    Ok(out)
}

pub(super) fn query_fx_revaluations(
    conn: &Connection,
    ctx: &TenantCtx,
    f: FxRevaluationQueryFilter,
) -> Result<Value, ProblemDetails> {
    let (ccy, ed) = (
        f.currency.map(|c| c.as_str().to_owned()),
        f.eval_date.map(|d| d.to_string()),
    );
    let list = read_json_records(
        conn,
        include_str!("../../../sql/fx_revaluation/read_audit.sql"),
        params![
            ctx.org_id.as_str(),
            f.book_code.map(BookScope::as_str),
            f.open_item_id.as_ref().map(PrefixedUlid::as_str),
            f.close_run_id.as_ref().map(PrefixedUlid::as_str),
            ccy,
            ed
        ],
    )?;
    serde_json::to_value(&list).map_err(db_err)
}
