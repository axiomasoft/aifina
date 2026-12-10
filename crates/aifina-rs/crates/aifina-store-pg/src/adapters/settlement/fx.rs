//! PostgreSQL 19 `FxValuationRepository` implementation and FX audit semantic query.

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
use serde_json::Value;
use sqlx::{PgConnection, Row};

use super::{
    codec::open_item_from_row, db_err, locks::acquire_contract_advisory_locks, pg_err,
    repository::PgSettlementRepository,
};
use crate::adapters::coa::PgCoaRepository;

const FX_POLICY_KEY: &str = "ledger.fx_policy";

impl FxValuationRepository for PgSettlementRepository<'_> {
    async fn load_fx_config(&mut self) -> Result<Option<PinnedFxConfig>, ProblemDetails> {
        let raw: Option<String> =
            sqlx::query_scalar("SELECT value FROM public.org_setting WHERE org_id=$1 AND key=$2")
                .bind(self.ctx.org_id.as_str())
                .bind(FX_POLICY_KEY)
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(pg_err)?;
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
        sqlx::query(
            "INSERT INTO public.org_setting (id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
             VALUES ($1,$2,$3,$4,$5,'json',1,$3) \
             ON CONFLICT (org_id,key) DO UPDATE SET value=EXCLUDED.value,declaration_version=public.org_setting.declaration_version+1,updated_at=EXCLUDED.updated_at",
        )
        .bind(id.as_str()).bind(self.ctx.org_id.as_str()).bind(now_ms).bind(FX_POLICY_KEY).bind(jcs)
        .execute(&mut *self.conn).await.map_err(pg_err)?;
        Ok(())
    }

    async fn load_currency_exponent(&mut self, ccy: CurrencyCode) -> Result<u8, ProblemDetails> {
        let exp: i64 =
            sqlx::query_scalar("SELECT minor_exponent FROM public.ref_currency WHERE code=$1")
                .bind(ccy.as_str())
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(pg_err)?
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
        let r = sqlx::query(
            "SELECT id,rate_date,source,rate_nano,unit_scale FROM public.ref_exchange_rate \
             WHERE currency_from=$1 AND currency_to=$2 AND rate_date<=$3 ORDER BY rate_date DESC,created_at DESC LIMIT 1",
        )
        .bind(from.as_str()).bind(to.as_str()).bind(date_to_epoch_ms(on_or_before)?)
        .fetch_optional(&mut *self.conn).await.map_err(pg_err)?
        .ok_or_else(|| fx_error("aifina.ledger.missing_exchange_rate", format!("missing {from}->{to} <= {on_or_before}"), 422))?;
        Ok(ExchangeQuote {
            rate_ref: r.try_get("id").map_err(db_err)?,
            currency_from: from,
            currency_to: to,
            rate_date: epoch_ms_to_date(r.try_get("rate_date").map_err(db_err)?)?,
            rate_nano: r.try_get("rate_nano").map_err(db_err)?,
            unit_scale: r.try_get("unit_scale").map_err(db_err)?,
            e_fx,
            e_func,
            source: r.try_get("source").map_err(db_err)?,
        })
    }

    async fn load_contract_fx_rule(
        &mut self,
        contract_id: &PrefixedUlid,
        as_of: BusinessDate,
        _now_ms: i64,
    ) -> Result<(CurrencyCode, ContractFxRule), ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let (ccy_s, rule_json): (String, String) = sqlx::query_as(
            "SELECT c.currency, COALESCE((\
               SELECT jsonb_build_object('id',r.id,'contractId',r.contract_id,'clauseMode',r.fx_clause_mode,\
                 'rateDateShiftDays',r.rate_date_shift_days,'spreadBps',r.spread_bps,\
                 'corridorMinNano',r.corridor_min_nano,'corridorMaxNano',r.corridor_max_nano,\
                 'fixedRateNano',r.fixed_rate_nano,'validFrom',r.valid_from,'validTo',r.valid_to)::text \
               FROM public.fin_contract_fx_rule r \
               WHERE r.org_id=c.org_id AND r.contract_id=c.id AND r.superseded_by_id IS NULL \
                 AND r.valid_from<=$3 AND (r.valid_to IS NULL OR r.valid_to>$3) \
               ORDER BY r.valid_from DESC,r.recorded_at DESC LIMIT 1\
             ), jsonb_build_object('contractId',c.id,'clauseMode',COALESCE(c.fx_clause_mode,'NONE'),\
               'spreadBps',COALESCE(c.fx_spread_bps,0),'corridorMinNano',c.fx_corridor_min_nano,\
               'corridorMaxNano',c.fx_corridor_max_nano,'fixedRateNano',c.fx_fixed_rate_nano,'validFrom',$3)::text) \
             FROM public.cat_contract c WHERE c.org_id=$1 AND c.id=$2",
        )
        .bind(org).bind(contract_id.as_str()).bind(as_of.to_string())
        .fetch_optional(&mut *self.conn).await.map_err(pg_err)?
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
        // Serialize read-modify-write of one contract's active rule set: without it two saves
        // both read the same active rows, and the loser dies on the exclusion constraint
        // instead of superseding the winner's rule.
        acquire_contract_advisory_locks(self.conn, &[format!("fxrule:{org}:{}", rule.contract_id)])
            .await?;
        let raw_active: Vec<(String, i64)> = sqlx::query_as(
            "SELECT jsonb_build_object('id',id,'contractId',contract_id,'clauseMode',fx_clause_mode,\
               'rateDateShiftDays',rate_date_shift_days,'spreadBps',spread_bps,\
               'corridorMinNano',corridor_min_nano,'corridorMaxNano',corridor_max_nano,\
               'fixedRateNano',fixed_rate_nano,'validFrom',valid_from,'validTo',valid_to)::text, recorded_at \
             FROM public.fin_contract_fx_rule WHERE org_id=$1 AND contract_id=$2 AND superseded_by_id IS NULL",
        )
        .bind(org).bind(rule.contract_id.as_str()).fetch_all(&mut *self.conn).await.map_err(pg_err)?;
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
            sqlx::query("UPDATE public.fin_contract_fx_rule SET superseded_by_id=$3,superseded_at=$4 WHERE org_id=$1 AND id=$2")
                .bind(org).bind(pid.as_str()).bind(new_id.as_str()).bind(eff_now_ms)
                .execute(&mut *self.conn).await.map_err(pg_err)?;
        }
        insert_pg_contract_rule(self.conn, org, &new_id, rule, eff_now_ms).await?;
        for slice in &split_slices {
            let sid = gen_fx_id("fxr")?;
            insert_pg_contract_rule(self.conn, org, &sid, slice, eff_now_ms).await?;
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
        book: BookScope,
        code: &str,
        ccy: CurrencyCode,
    ) -> Result<(), ProblemDetails> {
        let k = format!("fxspot:{}:{}:{code}:{ccy}", self.ctx.org_id, book.as_str());
        acquire_contract_advisory_locks(self.conn, &[k]).await
    }

    async fn load_spot_account_balance(
        &mut self,
        book: BookScope,
        code: &str,
        ccy: CurrencyCode,
        eval_date: BusinessDate,
    ) -> Result<SpotAccountBalance, ProblemDetails> {
        let (f_m, bu_m, nu_m, fc_opt, distinct_fc): (i64, i64, i64, Option<String>, i64) =
            sqlx::query_as(include_str!("../../../sql/fx_revaluation/spot_balance.sql"))
                .bind(self.ctx.org_id.as_str())
                .bind(book.as_str())
                .bind(code)
                .bind(ccy.as_str())
                .bind(eval_date.to_string())
                .fetch_one(&mut *self.conn)
                .await
                .map_err(pg_err)?;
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
        let rows: Vec<String> =
            sqlx::query_scalar(include_str!("../../../sql/fx_revaluation/read_active.sql"))
                .bind(self.ctx.org_id.as_str())
                .bind(Some(book.as_str()))
                .bind(Some(eval_date.to_string()))
                .bind(Some("MONTH_END_STAGE2"))
                .bind(run.map(PrefixedUlid::as_str))
                .bind(Option::<&str>::None)
                .fetch_all(&mut *self.conn)
                .await
                .map_err(pg_err)?;
        rows.iter()
            .map(|s| serde_json::from_str(s).map_err(db_err))
            .collect()
    }

    async fn load_active_revaluations_by_source(
        &mut self,
        source_id: &str,
    ) -> Result<Vec<FxRevaluationRecord>, ProblemDetails> {
        let rows: Vec<String> =
            sqlx::query_scalar(include_str!("../../../sql/fx_revaluation/read_active.sql"))
                .bind(self.ctx.org_id.as_str())
                .bind(Option::<&str>::None)
                .bind(Option::<&str>::None)
                .bind(Option::<&str>::None)
                .bind(Option::<&str>::None)
                .bind(Some(source_id))
                .fetch_all(&mut *self.conn)
                .await
                .map_err(pg_err)?;
        rows.iter()
            .map(|s| serde_json::from_str(s).map_err(db_err))
            .collect()
    }

    async fn insert_fx_revaluation(
        &mut self,
        r: &FxRevaluationRecord,
    ) -> Result<(), ProblemDetails> {
        let jcs = canonicalize_jcs_string(r).map_err(db_err)?;
        sqlx::query(include_str!("../../../sql/fx_revaluation/insert_fact.sql"))
            .bind(&jcs)
            .execute(&mut *self.conn)
            .await
            .map_err(pg_err)?;
        aifina_store_sqlite::adapters::finbridge::advance_fx_version(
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
        sqlx::query(
            "INSERT INTO public.sync_outbox (id,org_id,created_at,idempotency_key,item_type,aggregate_id,logical_version,payload,policy,status,attempt_count) \
             VALUES ($1,$2,$3,$4,'tax.kudir.fx_spread',$5,1,$6,'LOCAL_PROJECTION','PENDING',0)",
        )
        .bind(id.as_str()).bind(self.ctx.org_id.as_str()).bind(now_ms)
        .bind(format!("kudir:fx_spread:{}", event.source_id)).bind(&event.source_id).bind(&payload)
        .execute(&mut *self.conn).await.map_err(pg_err)?;
        Ok(())
    }
}

async fn insert_pg_contract_rule(
    conn: &mut PgConnection,
    org: &str,
    id: &PrefixedUlid,
    rule: &ContractFxRule,
    recorded_at: i64,
) -> Result<(), ProblemDetails> {
    let jcs = canonicalize_jcs_string(rule).map_err(db_err)?;
    sqlx::query(
        "WITH d AS (SELECT $3::text::jsonb AS j) \
         INSERT INTO public.fin_contract_fx_rule (id,org_id,contract_id,fx_clause_mode,rate_date_shift_days,spread_bps,corridor_min_nano,corridor_max_nano,fixed_rate_nano,valid_from,valid_to,recorded_at,created_at_ms) \
         SELECT $1,$2,j->>'contractId',j->>'clauseMode',CAST(j->>'rateDateShiftDays' AS BIGINT),CAST(j->>'spreadBps' AS BIGINT),\
           CAST(j->>'corridorMinNano' AS BIGINT),CAST(j->>'corridorMaxNano' AS BIGINT),CAST(j->>'fixedRateNano' AS BIGINT),\
           j->>'validFrom',j->>'validTo',$4,$4 FROM d",
    )
    .bind(id.as_str()).bind(org).bind(&jcs).bind(recorded_at)
    .execute(&mut *conn).await.map_err(pg_err)?;
    Ok(())
}

async fn load_basis(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    book: BookScope,
    eval_date: BusinessDate,
    item_id: Option<&PrefixedUlid>,
) -> Result<Vec<FxOpenItemBasis>, ProblemDetails> {
    let rows = sqlx::query(include_str!("../../../sql/fx_revaluation/load_basis.sql"))
        .bind(ctx.org_id.as_str())
        .bind(book.as_str())
        .bind(eval_date.to_string())
        .bind(item_id.map(PrefixedUlid::as_str))
        .fetch_all(&mut *conn)
        .await
        .map_err(pg_err)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let item = open_item_from_row(row)?;
        let av_id = PrefixedUlid::parse(
            &row.try_get::<String, _>("account_version_id")
                .map_err(db_err)?,
        )
        .map_err(db_err)?;
        let av = PgCoaRepository::new(&mut *conn)
            .resolve_version_by_id(ctx, &av_id)
            .await?
            .ok_or_else(|| db_err("account_version missing"))?;
        out.push(FxOpenItemBasis {
            item,
            account_version: av,
            direction_id: PrefixedUlid::parse(
                &row.try_get::<String, _>("direction_id").map_err(db_err)?,
            )
            .map_err(db_err)?,
            article_id: PrefixedUlid::parse(
                &row.try_get::<String, _>("article_id").map_err(db_err)?,
            )
            .map_err(db_err)?,
        });
    }
    Ok(out)
}

pub(super) async fn query_fx_revaluations(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    f: FxRevaluationQueryFilter,
) -> Result<Value, ProblemDetails> {
    let rows: Vec<String> =
        sqlx::query_scalar(include_str!("../../../sql/fx_revaluation/read_audit.sql"))
            .bind(ctx.org_id.as_str())
            .bind(f.book_code.map(BookScope::as_str))
            .bind(f.open_item_id.as_ref().map(PrefixedUlid::as_str))
            .bind(f.close_run_id.as_ref().map(PrefixedUlid::as_str))
            .bind(f.currency.map(|c| c.as_str().to_owned()))
            .bind(f.eval_date.map(|d| d.to_string()))
            .fetch_all(&mut *conn)
            .await
            .map_err(pg_err)?;
    let list: Vec<FxRevaluationRecord> = rows
        .iter()
        .map(|s| serde_json::from_str(s).map_err(db_err))
        .collect::<Result<_, _>>()?;
    serde_json::to_value(&list).map_err(db_err)
}
