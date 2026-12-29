//! Persistent SQLite implementations of ledger, accumulation, info, calculation, and tax ports.

use std::collections::BTreeMap;

use aifina_sdk_domain::ids::JournalEntryId;
use aifina_sdk_domain::{
    AccumulationBalanceQuery, AccumulationBalanceRow, AccumulationBalanceTurnoverRow,
    AccumulationRegisterPort, AccumulationTurnoverQuery, AccumulationTurnoverRow,
    CalculationRegisterPort, CalculationRegisterRecord, InfoRegisterEntry, InfoRegisterPort,
    InfoRegisterQuery, JournalEntrySummary, JournalPostReceipt, JournalPostRequest,
    LedgerPostingPort, TaxCalculationPort, TaxLineInput, TaxLineResult, TaxRegimeSnapshot,
    TrialBalanceRow,
};
use aifina_sdk_metadata::BalanceGuardMode;
use aifina_sdk_workflow::{AccumulationDelta, InfoRegisterWrite, LedgerLeg, PostingSide, RegisterSign};
use erp_sdk_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, QtyMicro,
    RationalRate, apply_rational_rate,
};
use erp_sdk_ports::BoxFuture;
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    SqliteSdkStore, checked_money_add, checked_money_sub, checked_qty_add, checked_qty_sub,
    dim_key, json_err, matches_filter, next_seq, read_guard_mode, sql_err,
};

fn to_sql_conv(e: impl ToString) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(e.to_string())),
    )
}

fn validate_and_sum_legs(
    legs: &[LedgerLeg],
) -> Result<BTreeMap<CurrencyCode, Money>, ProblemDetails> {
    if legs.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.empty_entry",
            "journal entry must contain at least one leg",
        )
        .with_status(422));
    }
    let mut nets: BTreeMap<CurrencyCode, i128> = BTreeMap::new();
    let mut debits: BTreeMap<CurrencyCode, i128> = BTreeMap::new();
    for leg in legs {
        if leg.amount.minor <= 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_amount",
                "ledger leg amount must be strictly positive",
            )
            .with_status(422));
        }
        let amt = i128::from(leg.amount.minor);
        match leg.side {
            PostingSide::Debit => {
                let n = nets.entry(leg.amount.currency).or_insert(0);
                *n = n.checked_add(amt).ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "net overflow")
                })?;
                let d = debits.entry(leg.amount.currency).or_insert(0);
                *d = d.checked_add(amt).ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "debit overflow")
                })?;
            }
            PostingSide::Credit => {
                let neg = amt.checked_neg().ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "negation overflow")
                })?;
                let n = nets.entry(leg.amount.currency).or_insert(0);
                *n = n.checked_add(neg).ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "net overflow")
                })?;
            }
        }
    }
    for (cur, net) in nets {
        if net != 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.unbalanced",
                format!("unbalanced journal entry for {cur}: net={net}"),
            )
            .with_status(422));
        }
    }
    let mut out = BTreeMap::new();
    for (cur, d) in debits {
        let minor = i64::try_from(d).map_err(|_| {
            ProblemDetails::from_code("aifina.money.overflow", "debit total exceeds i64")
        })?;
        out.insert(
            cur,
            Money::new(minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.overflow", e.to_string()))?,
        );
    }
    Ok(out)
}

pub(crate) fn post_journal_conn(
    conn: &Connection,
    org_id: &str,
    request: JournalPostRequest,
    reversal_of: Option<&JournalEntryId>,
) -> Result<JournalPostReceipt, ProblemDetails> {
    let debit_totals = validate_and_sum_legs(&request.legs)?;
    let existing: Option<(String, String, i64, String)> = conn
        .query_row(
            "SELECT journal_entry_id, economic_date, leg_count, debit_totals_json
             FROM sdk_journal_entries WHERE org_id = ?1 AND idempotency_key = ?2",
            params![org_id, request.idempotency_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(sql_err)?;
    if let Some((jid_s, date_s, leg_cnt, dt_s)) = existing {
        return Ok(JournalPostReceipt {
            journal_entry_id: JournalEntryId::parse(&jid_s)
                .map_err(|e| ProblemDetails::from_code("aifina.infra.id_parse", e.to_string()))?,
            economic_date: BusinessDate::parse(&date_s)
                .map_err(|e| ProblemDetails::from_code("aifina.infra.date_parse", e.to_string()))?,
            leg_count: usize::try_from(leg_cnt).unwrap_or(0),
            debit_totals: serde_json::from_str(&dt_s).map_err(json_err)?,
        });
    }
    let seq = next_seq(conn, "journal")?;
    let jid = JournalEntryId::from_parts(1_700_000_000_000, 0, seq);
    let receipt = JournalPostReceipt {
        journal_entry_id: jid.clone(),
        economic_date: request.economic_date,
        leg_count: request.legs.len(),
        debit_totals,
    };
    conn.execute(
        "INSERT INTO sdk_journal_entries (
            org_id, journal_entry_id, idempotency_key, source_document_id,
            economic_date, reversal_of, debit_totals_json, leg_count
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            org_id,
            jid.as_str(),
            request.idempotency_key,
            request.source_document_id.as_str(),
            request.economic_date.to_string(),
            reversal_of.map(JournalEntryId::as_str),
            serde_json::to_string(&receipt.debit_totals).map_err(json_err)?,
            i64::try_from(request.legs.len()).unwrap_or(0),
        ],
    )
    .map_err(sql_err)?;
    for leg in request.legs {
        conn.execute(
            "INSERT INTO sdk_journal_legs (
                org_id, journal_entry_id, line_id, account_code, side_json,
                currency, amount_minor, memo, dimensions_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                org_id,
                jid.as_str(),
                leg.line_id.as_str(),
                leg.account_code,
                serde_json::to_string(&leg.side).map_err(json_err)?,
                leg.amount.currency.as_str(),
                leg.amount.minor,
                leg.memo,
                serde_json::to_string(&leg.dimensions).map_err(json_err)?,
            ],
        )
        .map_err(sql_err)?;
    }
    Ok(receipt)
}

pub(crate) fn list_journal_entries_conn(
    conn: &Connection,
    org_id: &str,
    from_date: BusinessDate,
    to_date: BusinessDate,
    account_code: Option<&str>,
) -> Result<Vec<JournalEntrySummary>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT journal_entry_id, source_document_id, economic_date, reversal_of
             FROM sdk_journal_entries
             WHERE org_id = ?1 AND economic_date >= ?2 AND economic_date <= ?3
             ORDER BY economic_date ASC, journal_entry_id ASC",
        )
        .map_err(sql_err)?;
    let headers: Vec<(String, String, String, Option<String>)> = stmt
        .query_map(
            params![org_id, from_date.to_string(), to_date.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(sql_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_err)?;

    let mut leg_stmt = conn
        .prepare(
            "SELECT line_id, account_code, side_json, currency, amount_minor, memo, dimensions_json
             FROM sdk_journal_legs WHERE org_id = ?1 AND journal_entry_id = ?2 ORDER BY id ASC",
        )
        .map_err(sql_err)?;

    let mut out = Vec::new();
    for (jid_s, doc_s, date_s, rev_s) in headers {
        let legs: Vec<LedgerLeg> = leg_stmt
            .query_map(params![org_id, &jid_s], |r| {
                let lid_s: String = r.get(0)?;
                let side_s: String = r.get(2)?;
                let cur_s: String = r.get(3)?;
                let minor: i64 = r.get(4)?;
                let dims_s: String = r.get(6)?;
                let cur = CurrencyCode::parse(&cur_s).map_err(to_sql_conv)?;
                Ok(LedgerLeg {
                    line_id: PrefixedUlid::parse(&lid_s).map_err(to_sql_conv)?,
                    account_code: r.get(1)?,
                    side: serde_json::from_str(&side_s).map_err(to_sql_conv)?,
                    amount: Money::new(minor, cur).map_err(to_sql_conv)?,
                    memo: r.get(5)?,
                    dimensions: serde_json::from_str(&dims_s).map_err(to_sql_conv)?,
                })
            })
            .map_err(sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql_err)?;
        if account_code.is_some_and(|code| !legs.iter().any(|l| l.account_code == code)) {
            continue;
        }
        let reversal_of = match rev_s {
            Some(s) => Some(JournalEntryId::parse(&s).map_err(|e| {
                ProblemDetails::from_code("aifina.infra.id_parse", e.to_string())
            })?),
            None => None,
        };
        out.push(JournalEntrySummary {
            journal_entry_id: JournalEntryId::parse(&jid_s)
                .map_err(|e| ProblemDetails::from_code("aifina.infra.id_parse", e.to_string()))?,
            source_document_id: DocumentId::parse(&doc_s)
                .map_err(|e| ProblemDetails::from_code("aifina.infra.id_parse", e.to_string()))?,
            economic_date: BusinessDate::parse(&date_s)
                .map_err(|e| ProblemDetails::from_code("aifina.infra.date_parse", e.to_string()))?,
            reversal_of,
            legs,
        });
    }
    Ok(out)
}

pub(crate) fn reverse_journal_conn(
    conn: &Connection,
    org_id: &str,
    journal_entry_id: &JournalEntryId,
    reversal_date: BusinessDate,
    idempotency_key: &str,
) -> Result<JournalPostReceipt, ProblemDetails> {
    let source_doc_s: Option<String> = conn
        .query_row(
            "SELECT source_document_id FROM sdk_journal_entries
             WHERE org_id = ?1 AND journal_entry_id = ?2",
            params![org_id, journal_entry_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    let source_doc_s = source_doc_s.ok_or_else(|| {
        ProblemDetails::from_code("aifina.ledger.entry_not_found", "journal entry not found")
            .with_status(404)
    })?;
    let mut leg_stmt = conn
        .prepare(
            "SELECT line_id, account_code, side_json, currency, amount_minor, memo, dimensions_json
             FROM sdk_journal_legs WHERE org_id = ?1 AND journal_entry_id = ?2 ORDER BY id ASC",
        )
        .map_err(sql_err)?;
    let rev_legs: Vec<LedgerLeg> = leg_stmt
        .query_map(params![org_id, journal_entry_id.as_str()], |r| {
            let lid_s: String = r.get(0)?;
            let side_s: String = r.get(2)?;
            let cur_s: String = r.get(3)?;
            let minor: i64 = r.get(4)?;
            let memo: String = r.get(5)?;
            let dims_s: String = r.get(6)?;
            let cur = CurrencyCode::parse(&cur_s).map_err(to_sql_conv)?;
            let side: PostingSide = serde_json::from_str(&side_s).map_err(to_sql_conv)?;
            Ok(LedgerLeg {
                line_id: PrefixedUlid::parse(&lid_s).map_err(to_sql_conv)?,
                account_code: r.get(1)?,
                side: side.opposite(),
                amount: Money::new(minor, cur).map_err(to_sql_conv)?,
                memo: format!("REVERSAL: {memo}"),
                dimensions: serde_json::from_str(&dims_s).map_err(to_sql_conv)?,
            })
        })
        .map_err(sql_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_err)?;

    let source_document_id = DocumentId::parse(&source_doc_s)
        .map_err(|e| ProblemDetails::from_code("aifina.infra.id_parse", e.to_string()))?;
    post_journal_conn(
        conn,
        org_id,
        JournalPostRequest {
            idempotency_key: idempotency_key.to_owned(),
            source_document_id,
            economic_date: reversal_date,
            legs: rev_legs,
        },
        Some(journal_entry_id),
    )
}

impl LedgerPostingPort for SqliteSdkStore {
    fn post_journal<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        request: JournalPostRequest,
    ) -> BoxFuture<'a, Result<JournalPostReceipt, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            post_journal_conn(&conn, ctx.org_id.as_str(), request, None)
        })
    }

    fn reverse_journal<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        journal_entry_id: &'a JournalEntryId,
        reversal_date: BusinessDate,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<JournalPostReceipt, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            reverse_journal_conn(
                &conn,
                ctx.org_id.as_str(),
                journal_entry_id,
                reversal_date,
                idempotency_key,
            )
        })
    }

    fn get_trial_balance<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        from_date: BusinessDate,
        to_date: BusinessDate,
    ) -> BoxFuture<'a, Result<Vec<TrialBalanceRow>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let entries =
                list_journal_entries_conn(&conn, ctx.org_id.as_str(), from_date, to_date, None)?;
            let mut acc: BTreeMap<(String, CurrencyCode), (i128, i128)> = BTreeMap::new();
            for e in entries {
                for leg in e.legs {
                    let slot = acc
                        .entry((leg.account_code, leg.amount.currency))
                        .or_insert((0, 0));
                    match leg.side {
                        PostingSide::Debit => {
                            slot.0 = slot.0.checked_add(i128::from(leg.amount.minor)).ok_or_else(
                                || ProblemDetails::from_code("aifina.money.overflow", "overflow"),
                            )?;
                        }
                        PostingSide::Credit => {
                            slot.1 = slot.1.checked_add(i128::from(leg.amount.minor)).ok_or_else(
                                || ProblemDetails::from_code("aifina.money.overflow", "overflow"),
                            )?;
                        }
                    }
                }
            }
            let mut rows = Vec::with_capacity(acc.len());
            for ((code, cur), (d, c)) in acc {
                let net = d.checked_sub(c).ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "net overflow")
                })?;
                rows.push(TrialBalanceRow {
                    account_code: code,
                    currency: cur,
                    debit_turnover: Money::new(
                        i64::try_from(d).map_err(|_| {
                            ProblemDetails::from_code("aifina.money.overflow", "debit exceeds i64")
                        })?,
                        cur,
                    )
                    .map_err(|e| ProblemDetails::from_code("aifina.money.overflow", e.to_string()))?,
                    credit_turnover: Money::new(
                        i64::try_from(c).map_err(|_| {
                            ProblemDetails::from_code("aifina.money.overflow", "credit exceeds i64")
                        })?,
                        cur,
                    )
                    .map_err(|e| ProblemDetails::from_code("aifina.money.overflow", e.to_string()))?,
                    net_balance: Money::new(
                        i64::try_from(net).map_err(|_| {
                            ProblemDetails::from_code("aifina.money.overflow", "net exceeds i64")
                        })?,
                        cur,
                    )
                    .map_err(|e| ProblemDetails::from_code("aifina.money.overflow", e.to_string()))?,
                });
            }
            Ok(rows)
        })
    }

    fn get_account_balance<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        account_code: &'a str,
        currency: CurrencyCode,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<Money, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let epoch = BusinessDate::new(1970, 1, 1)
                .map_err(|e| ProblemDetails::from_code("aifina.infra.date", e.to_string()))?;
            let entries = list_journal_entries_conn(
                &conn,
                ctx.org_id.as_str(),
                epoch,
                as_of,
                Some(account_code),
            )?;
            let mut net: i128 = 0;
            for e in entries {
                for leg in e.legs {
                    if leg.account_code != account_code || leg.amount.currency != currency {
                        continue;
                    }
                    let amt = i128::from(leg.amount.minor);
                    net = match leg.side {
                        PostingSide::Debit => net.checked_add(amt),
                        PostingSide::Credit => net.checked_sub(amt),
                    }
                    .ok_or_else(|| {
                        ProblemDetails::from_code("aifina.money.overflow", "balance overflow")
                    })?;
                }
            }
            Money::new(
                i64::try_from(net).map_err(|_| {
                    ProblemDetails::from_code("aifina.money.overflow", "balance exceeds i64")
                })?,
                currency,
            )
            .map_err(|e| ProblemDetails::from_code("aifina.money.overflow", e.to_string()))
        })
    }

    fn list_journal_entries<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        from_date: BusinessDate,
        to_date: BusinessDate,
        account_code: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Vec<JournalEntrySummary>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            list_journal_entries_conn(&conn, ctx.org_id.as_str(), from_date, to_date, account_code)
        })
    }
}

pub(crate) fn compute_balances_conn(
    conn: &Connection,
    org_id: &str,
    register_key: &str,
    as_of: Option<BusinessDate>,
) -> Result<BTreeMap<String, AccumulationBalanceRow>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT economic_date, sign_json, dimensions_json, money_deltas_json, qty_deltas_json
             FROM sdk_accum_movements
             WHERE org_id = ?1 AND register_key = ?2 ORDER BY id ASC",
        )
        .map_err(sql_err)?;
    let rows_iter = stmt
        .query_map(params![org_id, register_key], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(sql_err)?;

    let mut rows: BTreeMap<String, AccumulationBalanceRow> = BTreeMap::new();
    for item in rows_iter {
        let (date_s, sign_s, dims_s, money_s, qty_s) = item.map_err(sql_err)?;
        let eco = BusinessDate::parse(&date_s)
            .map_err(|e| ProblemDetails::from_code("aifina.infra.date_parse", e.to_string()))?;
        if as_of.is_some_and(|cutoff| eco > cutoff) {
            continue;
        }
        let sign: RegisterSign = serde_json::from_str(&sign_s).map_err(json_err)?;
        let dims: BTreeMap<String, String> = serde_json::from_str(&dims_s).map_err(json_err)?;
        let money_deltas: BTreeMap<String, Money> =
            serde_json::from_str(&money_s).map_err(json_err)?;
        let qty_deltas: BTreeMap<String, QtyMicro> =
            serde_json::from_str(&qty_s).map_err(json_err)?;
        let dk = dim_key(&dims);
        let entry = rows.entry(dk).or_insert_with(|| AccumulationBalanceRow {
            dimensions: dims,
            money_balances: BTreeMap::new(),
            qty_balances: BTreeMap::new(),
        });
        for (res, amt) in money_deltas {
            let cur = entry
                .money_balances
                .get(&res)
                .copied()
                .unwrap_or_else(|| Money::zero(amt.currency));
            let next = match sign {
                RegisterSign::Receipt => checked_money_add(cur, amt)?,
                RegisterSign::Expense => checked_money_sub(cur, amt)?,
            };
            entry.money_balances.insert(res, next);
        }
        for (res, qty) in qty_deltas {
            let cur = entry.qty_balances.get(&res).copied().unwrap_or(QtyMicro(0));
            let next = match sign {
                RegisterSign::Receipt => checked_qty_add(cur, qty)?,
                RegisterSign::Expense => checked_qty_sub(cur, qty)?,
            };
            entry.qty_balances.insert(res, next);
        }
    }
    Ok(rows)
}

pub(crate) fn record_deltas_conn(
    conn: &Connection,
    org_id: &str,
    source_document_id: &DocumentId,
    economic_date: BusinessDate,
    deltas: Vec<AccumulationDelta>,
) -> Result<(), ProblemDetails> {
    let mut touched = Vec::new();
    for delta in &deltas {
        if !touched.contains(&delta.register_key) {
            touched.push(delta.register_key.clone());
        }
        conn.execute(
            "INSERT INTO sdk_accum_movements (
                org_id, register_key, source_document_id, economic_date,
                sign_json, dimensions_json, money_deltas_json, qty_deltas_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                org_id,
                delta.register_key,
                source_document_id.as_str(),
                economic_date.to_string(),
                serde_json::to_string(&delta.sign).map_err(json_err)?,
                serde_json::to_string(&delta.dimensions).map_err(json_err)?,
                serde_json::to_string(&delta.money_deltas).map_err(json_err)?,
                serde_json::to_string(&delta.qty_deltas).map_err(json_err)?,
            ],
        )
        .map_err(sql_err)?;
    }
    for reg in touched {
        if read_guard_mode(conn, &reg)? == BalanceGuardMode::ForbidNegative {
            let bal = compute_balances_conn(conn, org_id, &reg, None)?;
            for row in bal.values() {
                for (res, money) in &row.money_balances {
                    if money.minor < 0 {
                        return Err(ProblemDetails::from_code(
                            "aifina.register.negative_balance",
                            format!("negative money balance forbidden in `{reg}.{res}`"),
                        )
                        .with_status(409));
                    }
                }
                for (res, qty) in &row.qty_balances {
                    if qty.raw() < 0 {
                        return Err(ProblemDetails::from_code(
                            "aifina.register.negative_balance",
                            format!("negative qty balance forbidden in `{reg}.{res}`"),
                        )
                        .with_status(409));
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn reverse_deltas_conn(
    conn: &Connection,
    org_id: &str,
    source_document_id: &DocumentId,
    reversal_date: BusinessDate,
) -> Result<(), ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT register_key, sign_json, dimensions_json, money_deltas_json, qty_deltas_json
             FROM sdk_accum_movements
             WHERE org_id = ?1 AND source_document_id = ?2 ORDER BY id ASC",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![org_id, source_document_id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(sql_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_err)?;
    let mut to_reverse = Vec::with_capacity(rows.len());
    for (reg, sign_s, dims_s, money_s, qty_s) in rows {
        let sign: RegisterSign = serde_json::from_str(&sign_s).map_err(json_err)?;
        to_reverse.push(AccumulationDelta {
            register_key: reg,
            sign: sign.opposite(),
            dimensions: serde_json::from_str(&dims_s).map_err(json_err)?,
            money_deltas: serde_json::from_str(&money_s).map_err(json_err)?,
            qty_deltas: serde_json::from_str(&qty_s).map_err(json_err)?,
        });
    }
    if to_reverse.is_empty() {
        return Ok(());
    }
    record_deltas_conn(conn, org_id, source_document_id, reversal_date, to_reverse)
}

impl AccumulationRegisterPort for SqliteSdkStore {
    fn record_deltas<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        source_document_id: &'a DocumentId,
        economic_date: BusinessDate,
        deltas: Vec<AccumulationDelta>,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            record_deltas_conn(&tx, ctx.org_id.as_str(), source_document_id, economic_date, deltas)?;
            tx.commit().map_err(sql_err)
        })
    }

    fn reverse_deltas<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        source_document_id: &'a DocumentId,
        reversal_date: BusinessDate,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            reverse_deltas_conn(&tx, ctx.org_id.as_str(), source_document_id, reversal_date)?;
            tx.commit().map_err(sql_err)
        })
    }

    fn query_balances<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        query: AccumulationBalanceQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationBalanceRow>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let all = compute_balances_conn(
                &conn,
                ctx.org_id.as_str(),
                &query.register_key,
                Some(query.as_of),
            )?;
            Ok(all
                .into_values()
                .filter(|r| matches_filter(&r.dimensions, &query.dimension_filter))
                .collect())
        })
    }

    fn query_turnovers<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationTurnoverRow>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT economic_date, sign_json, dimensions_json, money_deltas_json, qty_deltas_json
                     FROM sdk_accum_movements
                     WHERE org_id = ?1 AND register_key = ?2
                       AND economic_date >= ?3 AND economic_date <= ?4
                     ORDER BY id ASC",
                )
                .map_err(sql_err)?;
            let iter = stmt
                .query_map(
                    params![
                        ctx.org_id.as_str(),
                        query.register_key,
                        query.from_date.to_string(),
                        query.to_date.to_string(),
                    ],
                    |r| {
                        Ok((
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .map_err(sql_err)?;
            let mut rows: BTreeMap<String, AccumulationTurnoverRow> = BTreeMap::new();
            for item in iter {
                let (sign_s, dims_s, money_s, qty_s) = item.map_err(sql_err)?;
                let sign: RegisterSign = serde_json::from_str(&sign_s).map_err(json_err)?;
                let dims: BTreeMap<String, String> =
                    serde_json::from_str(&dims_s).map_err(json_err)?;
                if !matches_filter(&dims, &query.dimension_filter) {
                    continue;
                }
                let money_deltas: BTreeMap<String, Money> =
                    serde_json::from_str(&money_s).map_err(json_err)?;
                let qty_deltas: BTreeMap<String, QtyMicro> =
                    serde_json::from_str(&qty_s).map_err(json_err)?;
                let dk = dim_key(&dims);
                let row = rows.entry(dk).or_insert_with(|| AccumulationTurnoverRow {
                    dimensions: dims,
                    money_receipts: BTreeMap::new(),
                    money_expenses: BTreeMap::new(),
                    qty_receipts: BTreeMap::new(),
                    qty_expenses: BTreeMap::new(),
                });
                for (res, amt) in money_deltas {
                    let target = match sign {
                        RegisterSign::Receipt => &mut row.money_receipts,
                        RegisterSign::Expense => &mut row.money_expenses,
                    };
                    let cur = target
                        .get(&res)
                        .copied()
                        .unwrap_or_else(|| Money::zero(amt.currency));
                    target.insert(res, checked_money_add(cur, amt)?);
                }
                for (res, qty) in qty_deltas {
                    let target = match sign {
                        RegisterSign::Receipt => &mut row.qty_receipts,
                        RegisterSign::Expense => &mut row.qty_expenses,
                    };
                    let cur = target.get(&res).copied().unwrap_or(QtyMicro(0));
                    target.insert(res, checked_qty_add(cur, qty)?);
                }
            }
            Ok(rows.into_values().collect())
        })
    }

    fn query_balances_and_turnovers<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationBalanceTurnoverRow>, ProblemDetails>> {
        Box::pin(async move {
            let before_date = query.from_date.checked_add_days(-1).map_err(|e| {
                ProblemDetails::from_code("aifina.register.invalid_date", e.to_string())
            })?;
            let opening_rows = self
                .query_balances(
                    ctx,
                    AccumulationBalanceQuery {
                        register_key: query.register_key.clone(),
                        as_of: before_date,
                        dimension_filter: query.dimension_filter.clone(),
                    },
                )
                .await?;
            let turnover_rows = self.query_turnovers(ctx, query.clone()).await?;
            let closing_rows = self
                .query_balances(
                    ctx,
                    AccumulationBalanceQuery {
                        register_key: query.register_key,
                        as_of: query.to_date,
                        dimension_filter: query.dimension_filter,
                    },
                )
                .await?;
            let mut map: BTreeMap<String, AccumulationBalanceTurnoverRow> = BTreeMap::new();
            for r in opening_rows {
                let dk = dim_key(&r.dimensions);
                let e = map.entry(dk).or_insert_with(|| AccumulationBalanceTurnoverRow {
                    dimensions: r.dimensions,
                    opening_money: BTreeMap::new(),
                    receipt_money: BTreeMap::new(),
                    expense_money: BTreeMap::new(),
                    closing_money: BTreeMap::new(),
                    opening_qty: BTreeMap::new(),
                    receipt_qty: BTreeMap::new(),
                    expense_qty: BTreeMap::new(),
                    closing_qty: BTreeMap::new(),
                });
                e.opening_money = r.money_balances;
                e.opening_qty = r.qty_balances;
            }
            for r in turnover_rows {
                let dk = dim_key(&r.dimensions);
                let e = map.entry(dk).or_insert_with(|| AccumulationBalanceTurnoverRow {
                    dimensions: r.dimensions,
                    opening_money: BTreeMap::new(),
                    receipt_money: BTreeMap::new(),
                    expense_money: BTreeMap::new(),
                    closing_money: BTreeMap::new(),
                    opening_qty: BTreeMap::new(),
                    receipt_qty: BTreeMap::new(),
                    expense_qty: BTreeMap::new(),
                    closing_qty: BTreeMap::new(),
                });
                e.receipt_money = r.money_receipts;
                e.expense_money = r.money_expenses;
                e.receipt_qty = r.qty_receipts;
                e.expense_qty = r.qty_expenses;
            }
            for r in closing_rows {
                let dk = dim_key(&r.dimensions);
                let e = map.entry(dk).or_insert_with(|| AccumulationBalanceTurnoverRow {
                    dimensions: r.dimensions,
                    opening_money: BTreeMap::new(),
                    receipt_money: BTreeMap::new(),
                    expense_money: BTreeMap::new(),
                    closing_money: BTreeMap::new(),
                    opening_qty: BTreeMap::new(),
                    receipt_qty: BTreeMap::new(),
                    expense_qty: BTreeMap::new(),
                    closing_qty: BTreeMap::new(),
                });
                e.closing_money = r.money_balances;
                e.closing_qty = r.qty_balances;
            }
            Ok(map.into_values().collect())
        })
    }
}

pub(crate) fn write_info_conn(
    conn: &Connection,
    org_id: &str,
    record: InfoRegisterWrite,
) -> Result<InfoRegisterEntry, ProblemDetails> {
    let seq = next_seq(conn, "info_reg")?;
    let known_at_ms = 1_700_000_000_000i64
        .checked_add(i64::try_from(seq).unwrap_or(0))
        .unwrap_or(1_700_000_000_000i64);
    conn.execute(
        "INSERT INTO sdk_info_register (
            org_id, register_key, valid_from, known_at_ms, dimensions_json, values_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            org_id,
            record.register_key,
            record.valid_from.to_string(),
            known_at_ms,
            serde_json::to_string(&record.dimensions).map_err(json_err)?,
            serde_json::to_string(&record.values).map_err(json_err)?,
        ],
    )
    .map_err(sql_err)?;
    Ok(InfoRegisterEntry {
        register_key: record.register_key,
        valid_from: record.valid_from,
        known_at_ms,
        dimensions: record.dimensions,
        values: record.values,
    })
}

fn load_info_entries(
    conn: &Connection,
    org_id: &str,
    register_key: &str,
    dimension_filter: &BTreeMap<String, String>,
) -> Result<Vec<InfoRegisterEntry>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT valid_from, known_at_ms, dimensions_json, values_json
             FROM sdk_info_register
             WHERE org_id = ?1 AND register_key = ?2
             ORDER BY valid_from ASC, known_at_ms ASC, seq ASC",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![org_id, register_key], |r| {
            let vf_s: String = r.get(0)?;
            let known_at_ms: i64 = r.get(1)?;
            let dims_s: String = r.get(2)?;
            let vals_s: String = r.get(3)?;
            Ok(InfoRegisterEntry {
                register_key: register_key.to_owned(),
                valid_from: BusinessDate::parse(&vf_s).map_err(to_sql_conv)?,
                known_at_ms,
                dimensions: serde_json::from_str(&dims_s).map_err(to_sql_conv)?,
                values: serde_json::from_str(&vals_s).map_err(to_sql_conv)?,
            })
        })
        .map_err(sql_err)?;
    let mut out = Vec::new();
    for r in rows {
        let entry = r.map_err(sql_err)?;
        if matches_filter(&entry.dimensions, dimension_filter) {
            out.push(entry);
        }
    }
    Ok(out)
}

impl InfoRegisterPort for SqliteSdkStore {
    fn write_record<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        record: InfoRegisterWrite,
    ) -> BoxFuture<'a, Result<InfoRegisterEntry, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            write_info_conn(&conn, ctx.org_id.as_str(), record)
        })
    }

    fn slice_last<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        query: InfoRegisterQuery,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let all = load_info_entries(
                &conn,
                ctx.org_id.as_str(),
                &query.register_key,
                &query.dimension_filter,
            )?;
            let mut best: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for e in all {
                if e.valid_from > query.as_of {
                    continue;
                }
                let dk = dim_key(&e.dimensions);
                let replace = best.get(&dk).is_none_or(|prev| {
                    (e.valid_from, e.known_at_ms) >= (prev.valid_from, prev.known_at_ms)
                });
                if replace {
                    best.insert(dk, e);
                }
            }
            Ok(best.into_values().collect())
        })
    }

    fn slice_first<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        query: InfoRegisterQuery,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let all = load_info_entries(
                &conn,
                ctx.org_id.as_str(),
                &query.register_key,
                &query.dimension_filter,
            )?;
            let mut best: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for e in all {
                if e.valid_from < query.as_of {
                    continue;
                }
                let dk = dim_key(&e.dimensions);
                let replace = best.get(&dk).is_none_or(|prev| {
                    (e.valid_from, e.known_at_ms) < (prev.valid_from, prev.known_at_ms)
                });
                if replace {
                    best.insert(dk, e);
                }
            }
            Ok(best.into_values().collect())
        })
    }

    fn query_history<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        register_key: &'a str,
        dimension_filter: BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            load_info_entries(&conn, ctx.org_id.as_str(), register_key, &dimension_filter)
        })
    }
}

pub(crate) fn write_calc_conn(
    conn: &Connection,
    org_id: &str,
    record: &CalculationRegisterRecord,
) -> Result<(), ProblemDetails> {
    conn.execute(
        "INSERT INTO sdk_calc_entries (
            org_id, register_key, record_id, source_document_id,
            record_json, action_start, action_end
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(org_id, register_key, record_id) DO UPDATE SET
            record_json = excluded.record_json,
            action_start = excluded.action_start,
            action_end = excluded.action_end",
        params![
            org_id,
            record.register_key,
            record.record_id,
            record.source_document_id.as_str(),
            serde_json::to_string(record).map_err(json_err)?,
            record.action_period_start.to_string(),
            record.action_period_end.to_string(),
        ],
    )
    .map_err(sql_err)?;
    Ok(())
}

impl CalculationRegisterPort for SqliteSdkStore {
    fn write_calculation<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        record: CalculationRegisterRecord,
    ) -> BoxFuture<'a, Result<CalculationRegisterRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            write_calc_conn(&conn, ctx.org_id.as_str(), &record)?;
            Ok(record)
        })
    }

    fn query_calculations<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        register_key: &'a str,
        from_date: BusinessDate,
        to_date: BusinessDate,
        dimension_filter: BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Vec<CalculationRegisterRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT record_json FROM sdk_calc_entries
                     WHERE org_id = ?1 AND register_key = ?2
                       AND action_end >= ?3 AND action_start <= ?4
                     ORDER BY action_start ASC, record_id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(
                    params![
                        ctx.org_id.as_str(),
                        register_key,
                        from_date.to_string(),
                        to_date.to_string(),
                    ],
                    |r| r.get::<_, String>(0),
                )
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                let raw = row.map_err(sql_err)?;
                let rec: CalculationRegisterRecord =
                    serde_json::from_str(&raw).map_err(json_err)?;
                if matches_filter(&rec.dimensions, &dimension_filter) {
                    out.push(rec);
                }
            }
            Ok(out)
        })
    }

    fn reverse_calculations<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        register_key: &'a str,
        source_document_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<CalculationRegisterRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT record_json FROM sdk_calc_entries
                     WHERE org_id = ?1 AND register_key = ?2 AND source_document_id = ?3
                     ORDER BY record_id ASC",
                )
                .map_err(sql_err)?;
            let raws = stmt
                .query_map(
                    params![ctx.org_id.as_str(), register_key, source_document_id.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .map_err(sql_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(sql_err)?;
            let mut revs = Vec::new();
            for raw in raws {
                let orig: CalculationRegisterRecord =
                    serde_json::from_str(&raw).map_err(json_err)?;
                if orig.is_reversal {
                    continue;
                }
                let neg = orig.amount.minor.checked_neg().ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "reversal overflow")
                })?;
                let rev = CalculationRegisterRecord {
                    record_id: format!("{}_rev", orig.record_id),
                    is_reversal: true,
                    amount: Money::new(neg, orig.amount.currency).map_err(|e| {
                        ProblemDetails::from_code("aifina.money.overflow", e.to_string())
                    })?,
                    ..orig
                };
                write_calc_conn(&conn, ctx.org_id.as_str(), &rev)?;
                revs.push(rev);
            }
            Ok(revs)
        })
    }
}

impl TaxCalculationPort for SqliteSdkStore {
    fn compute_line_tax<'a>(
        &'a self,
        _ctx: &'a erp_sdk_core::TenantCtx,
        input: TaxLineInput,
    ) -> BoxFuture<'a, Result<TaxLineResult, ProblemDetails>> {
        Box::pin(async move {
            if input.inclusive {
                let one_plus = RationalRate::new(
                    input
                        .rate
                        .num()
                        .checked_add(input.rate.den())
                        .ok_or_else(|| {
                            ProblemDetails::from_code("aifina.tax.overflow", "rate overflow")
                        })?,
                    input.rate.den(),
                )
                .map_err(|e| ProblemDetails::from_code("aifina.tax.invalid_rate", e.to_string()))?;
                let inv = RationalRate::new(one_plus.den(), one_plus.num()).map_err(|e| {
                    ProblemDetails::from_code("aifina.tax.invalid_rate", e.to_string())
                })?;
                let net_minor = apply_rational_rate(input.amount.minor, inv, input.rounding)
                    .map_err(|e| ProblemDetails::from_code("aifina.tax.overflow", e.to_string()))?;
                let net = Money::new(net_minor, input.amount.currency).map_err(|e| {
                    ProblemDetails::from_code("aifina.money.overflow", e.to_string())
                })?;
                let tax = checked_money_sub(input.amount, net)?;
                Ok(TaxLineResult {
                    net,
                    tax,
                    gross: input.amount,
                })
            } else {
                let tax_minor =
                    apply_rational_rate(input.amount.minor, input.rate, input.rounding).map_err(
                        |e| ProblemDetails::from_code("aifina.tax.overflow", e.to_string()),
                    )?;
                let tax = Money::new(tax_minor, input.amount.currency).map_err(|e| {
                    ProblemDetails::from_code("aifina.money.overflow", e.to_string())
                })?;
                let gross = checked_money_add(input.amount, tax)?;
                Ok(TaxLineResult {
                    net: input.amount,
                    tax,
                    gross,
                })
            }
        })
    }

    fn get_active_regime<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<TaxRegimeSnapshot, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let found: Option<TaxRegimeSnapshot> = conn
                .query_row(
                    "SELECT regime_code, effective_from, rate_num, rate_den, currency
                     FROM sdk_tax_regimes
                     WHERE org_id = ?1 AND effective_from <= ?2
                     ORDER BY effective_from DESC LIMIT 1",
                    params![ctx.org_id.as_str(), as_of.to_string()],
                    |r| {
                        let eff: String = r.get(1)?;
                        let num: i64 = r.get(2)?;
                        let den: i64 = r.get(3)?;
                        let cur: String = r.get(4)?;
                        Ok(TaxRegimeSnapshot {
                            regime_code: r.get(0)?,
                            effective_from: BusinessDate::parse(&eff).map_err(to_sql_conv)?,
                            default_rate: RationalRate::new(num, den)
                                .map_err(to_sql_conv)?,
                            currency: CurrencyCode::parse(&cur).map_err(to_sql_conv)?,
                        })
                    },
                )
                .optional()
                .map_err(sql_err)?;
            Ok(found.unwrap_or(TaxRegimeSnapshot {
                regime_code: "standard_vat".to_owned(),
                effective_from: BusinessDate::new(2026, 1, 1)
                    .map_err(|e| ProblemDetails::from_code("aifina.infra.date", e.to_string()))?,
                default_rate: RationalRate::new(20, 100)
                    .map_err(|e| ProblemDetails::from_code("aifina.tax.invalid", e.to_string()))?,
                currency: CurrencyCode::RUB,
            }))
        })
    }

    fn set_active_regime<'a>(
        &'a self,
        ctx: &'a erp_sdk_core::TenantCtx,
        regime: TaxRegimeSnapshot,
    ) -> BoxFuture<'a, Result<TaxRegimeSnapshot, ProblemDetails>> {
        Box::pin(async move {
            let num = regime.default_rate.num();
            let den = regime.default_rate.den();
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_tax_regimes (
                    org_id, regime_code, effective_from, rate_num, rate_den, currency
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(org_id, effective_from) DO UPDATE SET
                    regime_code = excluded.regime_code,
                    rate_num = excluded.rate_num,
                    rate_den = excluded.rate_den,
                    currency = excluded.currency",
                params![
                    ctx.org_id.as_str(),
                    regime.regime_code,
                    regime.effective_from.to_string(),
                    num,
                    den,
                    regime.currency.as_str(),
                ],
            )
            .map_err(sql_err)?;
            Ok(regime)
        })
    }
}
