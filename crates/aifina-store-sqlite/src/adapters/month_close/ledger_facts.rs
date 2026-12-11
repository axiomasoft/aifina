//! SQLite 3.54+ STRICT live GL aggregations (cost pools, P&L/PERM/YTD, year-end, prior deferred).

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, ProblemDetails, RationalRate};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::inputs::{
    CostPoolDiffBucket, CostPoolLedgerBalances, Pbu18Origin, PnlAndTaxLedgerFacts, PrecheckFacts,
    PriorDeferredTaxBalance,
};
use aifina_ledger::domain::periods::statutory_policy::MonthCloseAccountRoles;
use rusqlite::{Connection, OptionalExtension, params};

use super::db_err;

pub(super) fn load_live_precheck_facts(
    conn: &Connection,
    org: &str,
    book: BookScope,
    period: &str,
    end_ms: i64,
    cur: CurrencyCode,
) -> Result<PrecheckFacts, ProblemDetails> {
    let trial_balance_imbalance_minor = conn
        .query_row(
            "SELECT COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0) \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             WHERE l.org_id=?1 AND e.book_code=?2 AND e.posting_period=?3",
            params![org, book.as_str(), period],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let mut facts = PrecheckFacts {
        subledger_debt: {
            use futures_util::FutureExt;
            crate::adapters::finbridge::close_debt(
                &mut crate::adapters::tax::transaction::Transaction(conn),
                org,
            )
            .now_or_never()
            .ok_or_else(|| db_err("SQLite close evidence yielded"))??
        },
        trial_balance_imbalance_minor,
        ..PrecheckFacts::default()
    };

    let mut neg_stmt = conn
        .prepare(
            "SELECT av.code, av.account_kind, \
                    COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0) AS net_dr \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
             WHERE l.org_id=?1 AND e.book_code=?2 AND e.posting_period <= ?3 AND av.disallow_negative_balance = 1 \
             GROUP BY av.code, av.account_kind",
        )
        .map_err(db_err)?;
    let neg_rows = neg_stmt
        .query_map(params![org, book.as_str(), period], |r| {
            Ok((
                r.get::<_, String>("code")?,
                r.get::<_, String>("account_kind")?,
                r.get::<_, i64>("net_dr")?,
            ))
        })
        .map_err(db_err)?;
    for row in neg_rows {
        let (code, kind, net_dr) = row.map_err(db_err)?;
        if kind == "active" && net_dr < 0 {
            facts.negative_disallowed_balances.insert(code, net_dr);
        } else if kind == "passive" && net_dr > 0 {
            facts.negative_disallowed_balances.insert(code, -net_dr);
        }
    }

    let mut fx_stmt = conn
        .prepare(
            "SELECT DISTINCT oi.currency FROM fin_open_item oi \
             WHERE oi.org_id=?1 AND oi.book_code=?2 AND oi.open_amount_minor > 0 \
               AND oi.fx_settlement_mode = 'MONETARY_SPOT' AND oi.currency <> ?3 \
               AND NOT EXISTS ( \
                   SELECT 1 FROM ref_exchange_rate r \
                   WHERE r.currency_from = oi.currency AND r.currency_to = ?3 AND r.rate_date <= ?4 \
               ) ORDER BY oi.currency",
        )
        .map_err(db_err)?;
    let miss_raw: Vec<String> = fx_stmt
        .query_map(params![org, book.as_str(), cur.as_str(), end_ms], |r| {
            r.get(0)
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    for c in miss_raw {
        facts
            .missing_fx_quote_currencies
            .push(CurrencyCode::parse(&c).map_err(db_err)?);
    }

    let mut cal_stmt = conn
        .prepare(
            "SELECT cal_date FROM ref_production_calendar \
             WHERE superseded_by_id IS NULL AND cal_date LIKE ?1 \
               AND day_kind IN ('WEEKEND','HOLIDAY','NON_WORKING') ORDER BY cal_date",
        )
        .map_err(db_err)?;
    let cal_rows: Vec<String> = cal_stmt
        .query_map(params![format!("{period}-%")], |r| r.get(0))
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    for d in cal_rows {
        facts
            .non_working_dates
            .push(BusinessDate::parse(&d).map_err(db_err)?);
    }
    Ok(facts)
}

pub(super) fn load_cost_pool_balances(
    conn: &Connection,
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
    let mut stmt = conn
        .prepare(
            "SELECT av.code, l.tax_diff_code, \
                    COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0) AS bu, \
                    COALESCE(SUM(CASE WHEN l.side='debit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END), 0) AS nu \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
             WHERE l.org_id=?1 AND e.book_code=?2 AND e.posting_period=?3 \
               AND av.code IN (?4,?5,?6,?7,?8,?9) \
             GROUP BY av.code, l.tax_diff_code ORDER BY av.code, l.tax_diff_code",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(
            params![org, book.as_str(), period, c29, c23, c25, c20, c26, c44],
            |r| {
                Ok((
                    r.get::<_, String>("code")?,
                    r.get::<_, Option<String>>("tax_diff_code")?,
                    r.get::<_, i64>("bu")?,
                    r.get::<_, i64>("nu")?,
                ))
            },
        )
        .map_err(db_err)?;
    let mut out = CostPoolLedgerBalances::default();
    for item in rows {
        let (code, diff, bu, nu) = item.map_err(db_err)?;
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

pub(super) fn load_pnl_and_tax_facts(
    conn: &Connection,
    org: &str,
    book: BookScope,
    period: &str,
    roles: &MonthCloseAccountRoles,
    special_regime: bool,
) -> Result<PnlAndTaxLedgerFacts, ProblemDetails> {
    let h90 = roles.code("sales_pnl_hub")?;
    let h91 = roles.code("other_pnl_hub")?;
    let mut stmt = conn
        .prepare(
            "SELECT av.code, l.side, l.base_amount_minor, l.nu_amount_minor, l.tax_diff_code \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
             WHERE l.org_id=?1 AND e.book_code=?2 AND e.posting_period=?3 \
               AND (av.code LIKE '90.%' OR av.code LIKE '91.%')",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![org, book.as_str(), period], |r| {
            Ok((
                r.get::<_, String>("code")?,
                r.get::<_, String>("side")?,
                r.get::<_, i64>("base_amount_minor")?,
                r.get::<_, i64>("nu_amount_minor")?,
                r.get::<_, Option<String>>("tax_diff_code")?,
            ))
        })
        .map_err(db_err)?;
    let mut f = PnlAndTaxLedgerFacts::default();
    for item in rows {
        let (code, side, bu, nu, tdc) = item.map_err(db_err)?;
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
    f.prior_ytd_tax_base_minor = conn
        .query_row(
            "SELECT COALESCE(SUM(CASE WHEN l.side='credit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END), 0) \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
             WHERE l.org_id=?1 AND e.book_code=?2 \
               AND e.posting_period >= ?3 AND e.posting_period < ?4 \
               AND (av.code LIKE '90.%' OR av.code LIKE '91.%') AND av.code NOT IN (?5, ?6)",
            params![org, book.as_str(), yr_start, period, h90, h91],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let tax_acc = if special_regime {
        roles.code("special_regime_pnl")?
    } else {
        roles.code("current_tax_expense")?
    };
    f.prior_ytd_current_tax_minor = conn
        .query_row(
            "SELECT COALESCE(SUM(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0) \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
             WHERE l.org_id=?1 AND e.book_code=?2 \
               AND e.posting_period >= ?3 AND e.posting_period < ?4 AND av.code = ?5",
            params![org, book.as_str(), yr_start, period, tax_acc],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    Ok(f)
}

pub(super) fn load_year_end_balances(
    conn: &Connection,
    org: &str,
    book: BookScope,
    year: &str,
) -> Result<BTreeMap<String, i64>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT av.code, \
                    COALESCE(SUM(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0) AS bal \
             FROM fin_journal_line l \
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id \
             JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id \
             WHERE l.org_id=?1 AND e.book_code=?2 AND e.posting_period LIKE ?3 \
               AND (av.code LIKE '90.%' OR av.code LIKE '91.%' OR av.code LIKE '99.%') \
             GROUP BY av.code ORDER BY av.code",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![org, book.as_str(), format!("{year}-%")], |r| {
            Ok((r.get::<_, String>("code")?, r.get::<_, i64>("bal")?))
        })
        .map_err(db_err)?;
    let mut out = BTreeMap::new();
    for item in rows {
        let (code, bal) = item.map_err(db_err)?;
        out.insert(code, bal);
    }
    Ok(out)
}

pub(super) fn load_prior_deferred_balances(
    conn: &Connection,
    org: &str,
    book: BookScope,
    period: &str,
) -> Result<Option<Vec<PriorDeferredTaxBalance>>, ProblemDetails> {
    let prior_run: Option<String> = conn
        .query_row(
            "SELECT id FROM fin_month_close_run \
             WHERE org_id=?1 AND book_code=?2 AND posting_period < ?3 AND status='SUCCEEDED' \
             ORDER BY posting_period DESC, completed_at DESC LIMIT 1",
            params![org, book.as_str(), period],
            |r| r.get("id"),
        )
        .optional()
        .map_err(db_err)?;
    let Some(rid) = prior_run else {
        return Ok(None);
    };
    let mut stmt = conn
        .prepare(
            "SELECT pbu18_category, pbu18_origin, profit_tax_rate_num, profit_tax_rate_den, \
                    target_ona_09_minor, target_ono_77_minor \
             FROM tax_deferred_balance_snap \
             WHERE org_id=?1 AND close_run_id=?2 ORDER BY pbu18_category, pbu18_origin, id",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![org, rid], |r| {
            Ok((
                r.get::<_, String>("pbu18_category")?,
                r.get::<_, String>("pbu18_origin")?,
                r.get::<_, i64>("profit_tax_rate_num")?,
                r.get::<_, i64>("profit_tax_rate_den")?,
                r.get::<_, i64>("target_ona_09_minor")?,
                r.get::<_, i64>("target_ono_77_minor")?,
            ))
        })
        .map_err(db_err)?;
    let mut out = Vec::new();
    for item in rows {
        let (cat, orig_s, rn, rd, o09, o77) = item.map_err(db_err)?;
        let origin = match orig_s.as_str() {
            "pnl_99" => Pbu18Origin::Pnl99,
            "oci_83" => Pbu18Origin::Oci83,
            "equity_84" => Pbu18Origin::Equity84,
            o => return Err(db_err(format!("invalid pbu18_origin `{o}`"))),
        };
        out.push(PriorDeferredTaxBalance {
            pbu18_category: cat,
            pbu18_origin: origin,
            rate: RationalRate::new(rn, rd).map_err(db_err)?,
            opening_ona_09_minor: o09,
            opening_ono_77_minor: o77,
        });
    }
    Ok(Some(out))
}
