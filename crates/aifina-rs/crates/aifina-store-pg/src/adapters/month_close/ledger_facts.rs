//! PostgreSQL 19 live GL aggregations (cost pools, P&L/PERM/YTD, year-end, prior deferred balances).

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, ProblemDetails, RationalRate};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::inputs::{
    CostPoolDiffBucket, CostPoolLedgerBalances, Pbu18Origin, PnlAndTaxLedgerFacts, PrecheckFacts,
    PriorDeferredTaxBalance,
};
use aifina_ledger::domain::periods::statutory_policy::MonthCloseAccountRoles;
use sqlx::{PgConnection, Row};

use super::db_err;

pub(super) async fn load_live_precheck_facts(
    conn: &mut PgConnection,
    org: &str,
    book: BookScope,
    period: &str,
    end_ms: i64,
    cur: CurrencyCode,
) -> Result<PrecheckFacts, ProblemDetails> {
    let trial_balance_imbalance_minor = sqlx::query_scalar(
        "SELECT COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0)::bigint \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
         WHERE l.org_id=$1 AND e.book_code=$2 AND e.posting_period=$3",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(period)
    .fetch_one(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut facts = PrecheckFacts {
        subledger_debt: {
            aifina_store_sqlite::adapters::finbridge::close_debt(
                &mut crate::adapters::tax::transaction::Transaction(conn),
                org,
            )
            .await?
        },
        trial_balance_imbalance_minor,
        ..PrecheckFacts::default()
    };

    let neg_rows = sqlx::query(
        "SELECT av.code, av.account_kind, \
                COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0)::bigint AS net_dr \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
         JOIN public.fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
         WHERE l.org_id=$1 AND e.book_code=$2 AND e.posting_period <= $3 AND av.disallow_negative_balance = TRUE \
         GROUP BY av.code, av.account_kind",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(period)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    for r in &neg_rows {
        let code: String = r.try_get("code").map_err(db_err)?;
        let kind: String = r.try_get("account_kind").map_err(db_err)?;
        let net_dr: i64 = r.try_get("net_dr").map_err(db_err)?;
        if kind == "active" && net_dr < 0 {
            facts.negative_disallowed_balances.insert(code, net_dr);
        } else if kind == "passive" && net_dr > 0 {
            facts.negative_disallowed_balances.insert(code, -net_dr);
        }
    }

    let miss_raw: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT oi.currency FROM public.fin_open_item oi \
         WHERE oi.org_id=$1 AND oi.book_code=$2 AND oi.open_amount_minor > 0 \
           AND oi.fx_settlement_mode = 'MONETARY_SPOT' AND oi.currency <> $3 \
           AND NOT EXISTS ( \
               SELECT 1 FROM public.ref_exchange_rate r \
               WHERE r.currency_from = oi.currency AND r.currency_to = $3 AND r.rate_date <= $4 \
           ) ORDER BY oi.currency",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(cur.as_str())
    .bind(end_ms)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    for c in miss_raw {
        facts
            .missing_fx_quote_currencies
            .push(CurrencyCode::parse(&c).map_err(db_err)?);
    }

    let cal_rows: Vec<String> = sqlx::query_scalar(
        "SELECT cal_date FROM public.ref_production_calendar \
         WHERE superseded_by_id IS NULL AND cal_date LIKE $1 \
           AND day_kind IN ('WEEKEND','HOLIDAY','NON_WORKING') ORDER BY cal_date",
    )
    .bind(format!("{period}-%"))
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    for d in cal_rows {
        facts
            .non_working_dates
            .push(BusinessDate::parse(&d).map_err(db_err)?);
    }
    Ok(facts)
}

pub(super) async fn load_cost_pool_balances(
    conn: &mut PgConnection,
    org: &str,
    book: BookScope,
    period: &str,
    roles: &MonthCloseAccountRoles,
) -> Result<CostPoolLedgerBalances, ProblemDetails> {
    let c29 = roles.code("service_pool")?;
    let c23 = roles.code("auxiliary_pool")?;
    let c25 = roles.code("manufacturing_overhead")?;
    let c20 = roles.code("main_production")?;
    let c26 = roles.code("admin_overhead")?;
    let c44 = roles.code("selling_expense")?;
    let codes = [c29, c23, c25, c20, c26, c44];
    let rows = sqlx::query(
        "SELECT av.code, l.tax_diff_code, \
                COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0)::bigint AS bu, \
                COALESCE(SUM(CASE WHEN l.side='debit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END), 0)::bigint AS nu \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
         JOIN public.fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
         WHERE l.org_id=$1 AND e.book_code=$2 AND e.posting_period=$3 AND av.code = ANY($4) \
         GROUP BY av.code, l.tax_diff_code ORDER BY av.code, l.tax_diff_code NULLS FIRST",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(period)
    .bind(&codes[..])
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let mut out = CostPoolLedgerBalances::default();
    for r in &rows {
        let code: String = r.try_get("code").map_err(db_err)?;
        let diff: Option<String> = r.try_get("tax_diff_code").map_err(db_err)?;
        let bu: i64 = r.try_get("bu").map_err(db_err)?;
        let nu: i64 = r.try_get("nu").map_err(db_err)?;
        if code == c29 {
            out.service_29.0 += bu;
            out.service_29.1 += nu;
        } else if code == c23 {
            out.auxiliary_23.0 += bu;
            out.auxiliary_23.1 += nu;
        } else if code == c25 {
            out.overhead_25.0 += bu;
            out.overhead_25.1 += nu;
        } else if code == c20 {
            out.direct_20.0 += bu;
            out.direct_20.1 += nu;
        } else if code == c26 {
            out.admin_26.0 += bu;
            out.admin_26.1 += nu;
            if bu != 0 || nu != 0 {
                out.admin_26_diff_buckets.push(CostPoolDiffBucket {
                    bu_minor: bu,
                    nu_minor: nu,
                    tax_diff_code: diff,
                });
            }
        } else if code == c44 {
            out.selling_44.0 += bu;
            out.selling_44.1 += nu;
        }
    }
    Ok(out)
}

pub(super) async fn load_pnl_and_tax_facts(
    conn: &mut PgConnection,
    org: &str,
    book: BookScope,
    period: &str,
    roles: &MonthCloseAccountRoles,
    special_regime: bool,
) -> Result<PnlAndTaxLedgerFacts, ProblemDetails> {
    let h90 = roles.code("sales_pnl_hub")?;
    let h91 = roles.code("other_pnl_hub")?;
    let rows = sqlx::query(
        "SELECT av.code, l.side, l.base_amount_minor, l.nu_amount_minor, l.tax_diff_code \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
         JOIN public.fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
         WHERE l.org_id=$1 AND e.book_code=$2 AND e.posting_period=$3 \
           AND (av.code LIKE '90.%' OR av.code LIKE '91.%')",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(period)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let mut f = PnlAndTaxLedgerFacts::default();
    for r in &rows {
        let code: String = r.try_get("code").map_err(db_err)?;
        let side: String = r.try_get("side").map_err(db_err)?;
        let bu: i64 = r.try_get("base_amount_minor").map_err(db_err)?;
        let nu: i64 = r.try_get("nu_amount_minor").map_err(db_err)?;
        let tdc: Option<String> = r.try_get("tax_diff_code").map_err(db_err)?;
        let (eb, en) = if side == "credit" {
            (bu, nu)
        } else {
            (-bu, -nu)
        };
        if code.starts_with("90.") {
            f.sales_bu_minor += eb;
            f.sales_nu_minor += en;
        } else {
            f.other_bu_minor += eb;
            f.other_nu_minor += en;
        }
        if code != h90 && code != h91 {
            let diff = en - eb;
            if tdc.as_deref().is_some_and(|c| c.starts_with("PERM_")) {
                f.perm_diff_signed_minor += diff;
            } else if tdc.is_none() && bu != nu {
                f.unclassified_bu_nu_pnl_diff_minor += diff;
            }
        }
    }

    let yr_start = format!("{}-01", &period[..4]);
    f.prior_ytd_tax_base_minor = sqlx::query_scalar(
        "SELECT COALESCE(SUM(CASE WHEN l.side='credit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END), 0)::bigint \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
         JOIN public.fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
         WHERE l.org_id=$1 AND e.book_code=$2 \
           AND e.posting_period >= $3 AND e.posting_period < $4 \
           AND (av.code LIKE '90.%' OR av.code LIKE '91.%') AND av.code NOT IN ($5, $6)",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(&yr_start)
    .bind(period)
    .bind(h90)
    .bind(h91)
    .fetch_one(&mut *conn)
    .await
    .map_err(db_err)?;

    let tax_acc = if special_regime {
        roles.code("special_regime_pnl")?
    } else {
        roles.code("current_tax_expense")?
    };
    f.prior_ytd_current_tax_minor = sqlx::query_scalar(
        "SELECT COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0)::bigint \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
         JOIN public.fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
         WHERE l.org_id=$1 AND e.book_code=$2 \
           AND e.posting_period >= $3 AND e.posting_period < $4 AND av.code = $5",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(&yr_start)
    .bind(period)
    .bind(tax_acc)
    .fetch_one(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(f)
}

pub(super) async fn load_year_end_balances(
    conn: &mut PgConnection,
    org: &str,
    book: BookScope,
    year: &str,
) -> Result<BTreeMap<String, i64>, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT av.code, \
                COALESCE(SUM(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0)::bigint AS bal \
         FROM public.fin_journal_line l \
         JOIN public.fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
         JOIN public.fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
         WHERE l.org_id=$1 AND e.book_code=$2 AND e.posting_period LIKE $3 \
           AND (av.code LIKE '90.%' OR av.code LIKE '91.%' OR av.code LIKE '99.%') \
         GROUP BY av.code ORDER BY av.code",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(format!("{year}-%"))
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut out = BTreeMap::new();
    for r in &rows {
        out.insert(
            r.try_get("code").map_err(db_err)?,
            r.try_get("bal").map_err(db_err)?,
        );
    }
    Ok(out)
}

pub(super) async fn load_prior_deferred_balances(
    conn: &mut PgConnection,
    org: &str,
    book: BookScope,
    period: &str,
) -> Result<Option<Vec<PriorDeferredTaxBalance>>, ProblemDetails> {
    let prior_run: Option<String> = sqlx::query_scalar(
        "SELECT id FROM public.fin_month_close_run \
         WHERE org_id=$1 AND book_code=$2 AND posting_period < $3 AND status='SUCCEEDED' \
         ORDER BY posting_period DESC, completed_at DESC LIMIT 1",
    )
    .bind(org)
    .bind(book.as_str())
    .bind(period)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    let Some(rid) = prior_run else {
        return Ok(None);
    };
    let rows = sqlx::query(
        "SELECT pbu18_category, pbu18_origin, profit_tax_rate_num, profit_tax_rate_den, \
                target_ona_09_minor, target_ono_77_minor \
         FROM public.tax_deferred_balance_snap \
         WHERE org_id=$1 AND close_run_id=$2 ORDER BY pbu18_category, pbu18_origin, id",
    )
    .bind(org)
    .bind(&rid)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        let orig_s: String = r.try_get("pbu18_origin").map_err(db_err)?;
        let origin = match orig_s.as_str() {
            "pnl_99" => Pbu18Origin::Pnl99,
            "oci_83" => Pbu18Origin::Oci83,
            "equity_84" => Pbu18Origin::Equity84,
            o => return Err(db_err(format!("invalid pbu18_origin `{o}`"))),
        };
        let rn: i64 = r.try_get("profit_tax_rate_num").map_err(db_err)?;
        let rd: i64 = r.try_get("profit_tax_rate_den").map_err(db_err)?;
        out.push(PriorDeferredTaxBalance {
            pbu18_category: r.try_get("pbu18_category").map_err(db_err)?,
            pbu18_origin: origin,
            rate: RationalRate::new(rn, rd).map_err(db_err)?,
            opening_ona_09_minor: r.try_get("target_ona_09_minor").map_err(db_err)?,
            opening_ono_77_minor: r.try_get("target_ono_77_minor").map_err(db_err)?,
        });
    }
    Ok(Some(out))
}
