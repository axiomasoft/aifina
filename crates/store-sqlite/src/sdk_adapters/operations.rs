//! Persistent SQLite implementations of treasury, assets, settings, outbox, reports,
//! real PDF/A & XLSX print rendering (persisted in `FileCustodyPort`), opening balance loader,
//! and HITL approvals.

use std::collections::BTreeMap;

use aifina_sdk_accounting::{OpeningBalanceItem, build_opening_balance_legs};
use aifina_sdk_domain::ids::{AssetId, PaymentRequestId};
use aifina_sdk_domain::{
    AssetDirectoryPort, AssetRecord, BudgetLimitSnapshot, HitlApprovalPort, HitlApprovalReceipt,
    HitlApprovalRequest, OpeningBalanceImportReceipt, OpeningBalanceLine, OpeningBalanceLoaderPort,
    OutboxPublisherPort, PaymentRequestDraft, PaymentRequestRecord, PrintFormPort,
    PrintRenderReceipt, PrintRenderRequest, ReportCellValue, ReportQueryPort, ReportQueryRequest,
    ReportResultRow, ReportResultSet, SettingRecord, SettingsStorePort, TreasuryPort,
};
use aifina_sdk_metadata::PrintOutputFormat;
use aifina_sdk_reporting::{
    DrilldownSigningContext, build_account_card, build_pnl_summary, build_trial_balance_osv,
    format_minor_decimal, sanitize_spreadsheet_cell,
};
use aifina_sdk_workflow::PostingSide;
use erp_sdk_core::{
    BusinessDate, CurrencyCode, DocumentId, EventEnvelope, Money, PartyId, ProblemDetails,
    TenantCtx,
};
use erp_sdk_ports::BoxFuture;
use erp_sdk_render::{
    DocKind, PdfaProfile, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle, XlsxCell,
    compile_pdfa, write_xlsx_constant_memory,
};
use rusqlite::{OptionalExtension, params};

use super::accounting::{compute_balances_conn, list_journal_entries_conn, post_journal_conn};
use super::catalogs::{list_accounts_conn, query_catalog_entries_conn};
use super::documents::get_document_conn;
use super::tx_manager::enqueue_outbox_conn;
use super::{SqliteSdkStore, checked_money_add, checked_money_sub, json_err, next_seq, sql_err};

fn to_sql_conv(e: impl ToString) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(e.to_string())),
    )
}

fn period_key(date: BusinessDate) -> String {
    let s = date.to_string();
    s.get(..7).unwrap_or(&s).to_owned()
}

fn parse_payment_request_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PaymentRequestRecord> {
    let id_s: String = r.get(0)?;
    let src_s: Option<String> = r.get(1)?;
    let pid_s: String = r.get(2)?;
    let cur_s: String = r.get(3)?;
    let minor: i64 = r.get(4)?;
    let due_s: String = r.get(5)?;
    let cur = CurrencyCode::parse(&cur_s).map_err(to_sql_conv)?;
    let source_document_id = match src_s {
        Some(s) => Some(DocumentId::parse(&s).map_err(to_sql_conv)?),
        None => None,
    };
    Ok(PaymentRequestRecord {
        id: PaymentRequestId::parse(&id_s).map_err(to_sql_conv)?,
        source_document_id,
        party_id: PartyId::parse(&pid_s).map_err(to_sql_conv)?,
        amount: Money::new(minor, cur).map_err(to_sql_conv)?,
        due_date: BusinessDate::parse(&due_s).map_err(to_sql_conv)?,
        budget_code: r.get(6)?,
        status: r.get(7)?,
        purpose: r.get(8)?,
    })
}

impl TreasuryPort for SqliteSdkStore {
    fn create_payment_request<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: PaymentRequestDraft,
    ) -> BoxFuture<'a, Result<PaymentRequestRecord, ProblemDetails>> {
        Box::pin(async move {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            let oid = ctx.org_id.as_str();
            let period = period_key(draft.due_date);

            let limit_row: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT currency, limit_minor, consumed_minor FROM sdk_budget_limits
                     WHERE org_id = ?1 AND budget_code = ?2 AND period = ?3",
                    params![oid, draft.budget_code, period],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(sql_err)?;
            if let Some((cur_s, limit_minor, consumed_minor)) = limit_row {
                let cur = CurrencyCode::parse(&cur_s)
                    .map_err(|e| ProblemDetails::from_code("aifina.infra.currency", e.to_string()))?;
                let limit = Money::new(limit_minor, cur)
                    .map_err(|e| ProblemDetails::from_code("aifina.money.invalid", e.to_string()))?;
                let consumed = Money::new(consumed_minor, cur)
                    .map_err(|e| ProblemDetails::from_code("aifina.money.invalid", e.to_string()))?;
                let next_consumed = checked_money_add(consumed, draft.amount)?;
                if next_consumed.minor > limit.minor {
                    return Err(ProblemDetails::from_code(
                        "aifina.treasury.budget_exceeded",
                        format!(
                            "payment request {} exceeds remaining budget for `{}` in `{period}`",
                            draft.amount.minor, draft.budget_code
                        ),
                    )
                    .with_status(409));
                }
                tx.execute(
                    "UPDATE sdk_budget_limits SET consumed_minor = ?1
                     WHERE org_id = ?2 AND budget_code = ?3 AND period = ?4",
                    params![next_consumed.minor, oid, draft.budget_code, period],
                )
                .map_err(sql_err)?;
            }

            let seq = next_seq(&tx, "prq")?;
            let id = PaymentRequestId::from_parts(1_700_000_000_000, 0, seq);
            let rec = PaymentRequestRecord {
                id: id.clone(),
                source_document_id: draft.source_document_id,
                party_id: draft.party_id,
                amount: draft.amount,
                due_date: draft.due_date,
                budget_code: draft.budget_code,
                status: "draft".to_owned(),
                purpose: draft.purpose,
            };
            tx.execute(
                "INSERT INTO sdk_payment_requests (
                    org_id, request_id, source_document_id, party_id, currency,
                    amount_minor, due_date, budget_code, status, purpose
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    oid,
                    id.as_str(),
                    rec.source_document_id.as_ref().map(DocumentId::as_str),
                    rec.party_id.as_str(),
                    rec.amount.currency.as_str(),
                    rec.amount.minor,
                    rec.due_date.to_string(),
                    rec.budget_code,
                    rec.status,
                    rec.purpose,
                ],
            )
            .map_err(sql_err)?;
            tx.commit().map_err(sql_err)?;
            Ok(rec)
        })
    }

    fn get_budget_limit<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        budget_code: &'a str,
        period: &'a str,
    ) -> BoxFuture<'a, Result<Option<BudgetLimitSnapshot>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let row: Option<(String, i64, i64)> = conn
                .query_row(
                    "SELECT currency, limit_minor, consumed_minor FROM sdk_budget_limits
                     WHERE org_id = ?1 AND budget_code = ?2 AND period = ?3",
                    params![ctx.org_id.as_str(), budget_code, period],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(sql_err)?;
            match row {
                Some((cur_s, limit_minor, consumed_minor)) => {
                    let cur = CurrencyCode::parse(&cur_s).map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.currency", e.to_string())
                    })?;
                    let limit_amount = Money::new(limit_minor, cur).map_err(|e| {
                        ProblemDetails::from_code("aifina.money.invalid", e.to_string())
                    })?;
                    let consumed_amount = Money::new(consumed_minor, cur).map_err(|e| {
                        ProblemDetails::from_code("aifina.money.invalid", e.to_string())
                    })?;
                    let remaining_amount = checked_money_sub(limit_amount, consumed_amount)?;
                    Ok(Some(BudgetLimitSnapshot {
                        budget_code: budget_code.to_owned(),
                        period: period.to_owned(),
                        limit_amount,
                        consumed_amount,
                        remaining_amount,
                    }))
                }
                None => Ok(None),
            }
        })
    }

    fn list_payment_requests<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<PaymentRequestRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT request_id, source_document_id, party_id, currency, amount_minor,
                            due_date, budget_code, status, purpose
                     FROM sdk_payment_requests WHERE org_id = ?1 ORDER BY request_id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], parse_payment_request_row)
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn set_budget_limit<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        snapshot: BudgetLimitSnapshot,
    ) -> BoxFuture<'a, Result<BudgetLimitSnapshot, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_budget_limits (
                    org_id, budget_code, period, currency, limit_minor, consumed_minor
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(org_id, budget_code, period) DO UPDATE SET
                    currency = excluded.currency,
                    limit_minor = excluded.limit_minor,
                    consumed_minor = excluded.consumed_minor",
                params![
                    ctx.org_id.as_str(),
                    snapshot.budget_code,
                    snapshot.period,
                    snapshot.limit_amount.currency.as_str(),
                    snapshot.limit_amount.minor,
                    snapshot.consumed_amount.minor,
                ],
            )
            .map_err(sql_err)?;
            Ok(snapshot)
        })
    }

    fn transition_payment_request<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a PaymentRequestId,
        next_status: &'a str,
    ) -> BoxFuture<'a, Result<PaymentRequestRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let changed = conn
                .execute(
                    "UPDATE sdk_payment_requests SET status = ?1 WHERE org_id = ?2 AND request_id = ?3",
                    params![next_status, ctx.org_id.as_str(), id.as_str()],
                )
                .map_err(sql_err)?;
            if changed == 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.not_found",
                    "payment request not found",
                )
                .with_status(404));
            }
            conn.query_row(
                "SELECT request_id, source_document_id, party_id, currency, amount_minor,
                        due_date, budget_code, status, purpose
                 FROM sdk_payment_requests WHERE org_id = ?1 AND request_id = ?2",
                params![ctx.org_id.as_str(), id.as_str()],
                parse_payment_request_row,
            )
            .map_err(sql_err)
        })
    }
}

impl AssetDirectoryPort for SqliteSdkStore {
    fn get_asset<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        asset_id: &'a AssetId,
    ) -> BoxFuture<'a, Result<Option<AssetRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let raw: Option<String> = conn
                .query_row(
                    "SELECT record_json FROM sdk_assets WHERE org_id = ?1 AND asset_id = ?2",
                    params![ctx.org_id.as_str(), asset_id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            match raw {
                Some(s) => Ok(Some(serde_json::from_str(&s).map_err(json_err)?)),
                None => Ok(None),
            }
        })
    }

    fn list_assets<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AssetRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare("SELECT record_json FROM sdk_assets WHERE org_id = ?1 ORDER BY asset_id ASC")
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], |r| r.get::<_, String>(0))
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                let s = row.map_err(sql_err)?;
                out.push(serde_json::from_str(&s).map_err(json_err)?);
            }
            Ok(out)
        })
    }

    fn upsert_asset<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        asset: AssetRecord,
    ) -> BoxFuture<'a, Result<AssetRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.execute(
                "INSERT INTO sdk_assets (org_id, asset_id, record_json) VALUES (?1, ?2, ?3)
                 ON CONFLICT(org_id, asset_id) DO UPDATE SET record_json = excluded.record_json",
                params![
                    ctx.org_id.as_str(),
                    asset.asset_id.as_str(),
                    serde_json::to_string(&asset).map_err(json_err)?,
                ],
            )
            .map_err(sql_err)?;
            Ok(asset)
        })
    }
}

impl SettingsStorePort for SqliteSdkStore {
    fn get_setting<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<SettingRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT setting_key, value_json, version, write_ability, updated_at_ms
                 FROM sdk_settings WHERE org_id = ?1 AND setting_key = ?2",
                params![ctx.org_id.as_str(), key],
                |r| {
                    let vs: String = r.get(1)?;
                    let ver: i64 = r.get(2)?;
                    Ok(SettingRecord {
                        key: r.get(0)?,
                        value: serde_json::from_str(&vs).map_err(to_sql_conv)?,
                        version: u64::try_from(ver).unwrap_or(0),
                        write_ability: r.get(3)?,
                        updated_at_ms: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(sql_err)
        })
    }

    fn set_setting<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        value: serde_json::Value,
        expected_version: Option<u64>,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<SettingRecord, ProblemDetails>> {
        Box::pin(async move {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            let current_ver: Option<i64> = tx
                .query_row(
                    "SELECT version FROM sdk_settings WHERE org_id = ?1 AND setting_key = ?2",
                    params![ctx.org_id.as_str(), key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            let current_u64 = current_ver.and_then(|v| u64::try_from(v).ok()).unwrap_or(0);
            if let Some(expected) = expected_version
                && expected != current_u64
            {
                return Err(ProblemDetails::from_code(
                    "aifina.settings.version_conflict",
                    format!("expected setting `{key}` version {expected}, got {current_u64}"),
                )
                .with_status(409));
            }
            let next_u64 = current_u64.checked_add(1).ok_or_else(|| {
                ProblemDetails::from_code("aifina.settings.version_overflow", "version overflow")
            })?;
            let next_i64 = i64::try_from(next_u64).map_err(|_| {
                ProblemDetails::from_code("aifina.settings.version_overflow", "version exceeds i64")
            })?;
            tx.execute(
                "INSERT INTO sdk_settings (org_id, setting_key, value_json, version, write_ability, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5)
                 ON CONFLICT(org_id, setting_key) DO UPDATE SET
                    value_json = excluded.value_json,
                    version = excluded.version,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    ctx.org_id.as_str(),
                    key,
                    serde_json::to_string(&value).map_err(json_err)?,
                    next_i64,
                    now_ms,
                ],
            )
            .map_err(sql_err)?;
            tx.commit().map_err(sql_err)?;
            Ok(SettingRecord {
                key: key.to_owned(),
                value,
                version: next_u64,
                write_ability: None,
                updated_at_ms: now_ms,
            })
        })
    }

    fn list_settings<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SettingRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT setting_key, value_json, version, write_ability, updated_at_ms
                     FROM sdk_settings WHERE org_id = ?1 ORDER BY setting_key ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], |r| {
                    let vs: String = r.get(1)?;
                    let ver: i64 = r.get(2)?;
                    Ok(SettingRecord {
                        key: r.get(0)?,
                        value: serde_json::from_str(&vs).map_err(to_sql_conv)?,
                        version: u64::try_from(ver).unwrap_or(0),
                        write_ability: r.get(3)?,
                        updated_at_ms: r.get(4)?,
                    })
                })
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                let rec = row.map_err(sql_err)?;
                if rec.key.starts_with(prefix) {
                    out.push(rec);
                }
            }
            Ok(out)
        })
    }
}

impl OutboxPublisherPort for SqliteSdkStore {
    fn enqueue_outbox<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: EventEnvelope,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            enqueue_outbox_conn(&conn, ctx.org_id.as_str(), &event)
        })
    }
}

impl ReportQueryPort for SqliteSdkStore {
    fn run_report<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: ReportQueryRequest,
    ) -> BoxFuture<'a, Result<ReportResultSet, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let currency = request
                .filters
                .get("currency")
                .and_then(|v| v.as_str())
                .and_then(|s| CurrencyCode::parse(s).ok())
                .unwrap_or(CurrencyCode::RUB);
            let epoch_start = BusinessDate::new(1970, 1, 1)
                .map_err(|e| ProblemDetails::from_code("aifina.reporting.invalid", e.to_string()))?;
            match request.report_key.as_str() {
                "standard.osv" => {
                    let entries = list_journal_entries_conn(
                        &conn,
                        ctx.org_id.as_str(),
                        epoch_start,
                        request.to_date,
                        None,
                    )?;
                    let osv = build_trial_balance_osv(
                        &entries,
                        request.from_date,
                        request.to_date,
                        currency,
                    )?;
                    let rows = osv
                        .rows
                        .into_iter()
                        .map(|r| ReportResultRow {
                            cells: BTreeMap::from([
                                ("accountCode".to_owned(), ReportCellValue::Text(r.account_code)),
                                ("openingDebit".to_owned(), ReportCellValue::Money(r.opening_debit)),
                                ("openingCredit".to_owned(), ReportCellValue::Money(r.opening_credit)),
                                ("periodDebit".to_owned(), ReportCellValue::Money(r.period_debit)),
                                ("periodCredit".to_owned(), ReportCellValue::Money(r.period_credit)),
                                ("closingDebit".to_owned(), ReportCellValue::Money(r.closing_debit)),
                                ("closingCredit".to_owned(), ReportCellValue::Money(r.closing_credit)),
                            ]),
                        })
                        .collect();
                    let totals = BTreeMap::from([
                        ("openingDebit".to_owned(), ReportCellValue::Money(osv.total_opening_debit)),
                        ("openingCredit".to_owned(), ReportCellValue::Money(osv.total_opening_credit)),
                        ("periodDebit".to_owned(), ReportCellValue::Money(osv.total_period_debit)),
                        ("periodCredit".to_owned(), ReportCellValue::Money(osv.total_period_credit)),
                        ("closingDebit".to_owned(), ReportCellValue::Money(osv.total_closing_debit)),
                        ("closingCredit".to_owned(), ReportCellValue::Money(osv.total_closing_credit)),
                        ("isBalanced".to_owned(), ReportCellValue::Bool(osv.is_balanced)),
                    ]);
                    Ok(ReportResultSet {
                        report_key: request.report_key,
                        columns: vec![
                            "accountCode".to_owned(),
                            "openingDebit".to_owned(),
                            "openingCredit".to_owned(),
                            "periodDebit".to_owned(),
                            "periodCredit".to_owned(),
                            "closingDebit".to_owned(),
                            "closingCredit".to_owned(),
                        ],
                        rows,
                        totals,
                    })
                }
                "standard.account_card" => {
                    let account_code = request
                        .filters
                        .get("accountCode")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.reporting.missing_filter",
                                "standard.account_card requires filters.accountCode",
                            )
                            .with_status(422)
                        })?;
                    let sign_drilldown = request
                        .filters
                        .get("signDrilldown")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let entries = list_journal_entries_conn(
                        &conn,
                        ctx.org_id.as_str(),
                        epoch_start,
                        request.to_date,
                        Some(account_code),
                    )?;
                    let signing_ctx = sign_drilldown.then(|| DrilldownSigningContext {
                        org_id: ctx.org_id.clone(),
                        actor_id: ctx.actor_id.clone(),
                        book: "statutory",
                        signing_key: &self.drilldown_key,
                    });
                    let card = build_account_card(
                        &entries,
                        account_code,
                        request.from_date,
                        request.to_date,
                        currency,
                        signing_ctx.as_ref(),
                    )?;
                    let rows = card
                        .lines
                        .into_iter()
                        .map(|l| {
                            let mut cells = BTreeMap::from([
                                ("economicDate".to_owned(), ReportCellValue::Date(l.economic_date)),
                                ("journalEntryId".to_owned(), ReportCellValue::Text(l.journal_entry_id)),
                                (
                                    "sourceDocumentId".to_owned(),
                                    ReportCellValue::Text(l.source_document_id.to_string()),
                                ),
                                ("debit".to_owned(), ReportCellValue::Money(l.debit)),
                                ("credit".to_owned(), ReportCellValue::Money(l.credit)),
                                (
                                    "runningBalance".to_owned(),
                                    ReportCellValue::Money(l.running_balance),
                                ),
                                ("memo".to_owned(), ReportCellValue::Text(l.memo)),
                            ]);
                            if let Some(uri) = l.drilldown_uri {
                                cells.insert("drilldownUri".to_owned(), ReportCellValue::Text(uri));
                            }
                            ReportResultRow { cells }
                        })
                        .collect();
                    let totals = BTreeMap::from([
                        ("openingBalance".to_owned(), ReportCellValue::Money(card.opening_balance)),
                        ("closingBalance".to_owned(), ReportCellValue::Money(card.closing_balance)),
                    ]);
                    Ok(ReportResultSet {
                        report_key: request.report_key,
                        columns: vec![
                            "economicDate".to_owned(),
                            "journalEntryId".to_owned(),
                            "sourceDocumentId".to_owned(),
                            "debit".to_owned(),
                            "credit".to_owned(),
                            "runningBalance".to_owned(),
                            "memo".to_owned(),
                        ],
                        rows,
                        totals,
                    })
                }
                "standard.pnl" => {
                    let accounts = list_accounts_conn(&conn, ctx.org_id.as_str())?;
                    let entries = list_journal_entries_conn(
                        &conn,
                        ctx.org_id.as_str(),
                        request.from_date,
                        request.to_date,
                        None,
                    )?;
                    let pnl = build_pnl_summary(
                        &accounts,
                        &entries,
                        request.from_date,
                        request.to_date,
                        currency,
                    )?;
                    Ok(ReportResultSet {
                        report_key: request.report_key,
                        columns: vec![
                            "revenue".to_owned(),
                            "expenses".to_owned(),
                            "netIncome".to_owned(),
                        ],
                        rows: vec![ReportResultRow {
                            cells: BTreeMap::from([
                                ("revenue".to_owned(), ReportCellValue::Money(pnl.revenue)),
                                ("expenses".to_owned(), ReportCellValue::Money(pnl.expenses)),
                                ("netIncome".to_owned(), ReportCellValue::Money(pnl.net_income)),
                            ]),
                        }],
                        totals: BTreeMap::from([
                            ("revenue".to_owned(), ReportCellValue::Money(pnl.revenue)),
                            ("expenses".to_owned(), ReportCellValue::Money(pnl.expenses)),
                            ("netIncome".to_owned(), ReportCellValue::Money(pnl.net_income)),
                        ]),
                    })
                }
                "standard.stock_balances" => {
                    let register_key = request
                        .filters
                        .get("registerKey")
                        .and_then(|v| v.as_str())
                        .unwrap_or("core.stock");
                    let bal = compute_balances_conn(
                        &conn,
                        ctx.org_id.as_str(),
                        register_key,
                        Some(request.to_date),
                    )?;
                    let rows = bal
                        .into_values()
                        .map(|b| {
                            let mut cells = BTreeMap::new();
                            for (k, v) in b.dimensions {
                                cells.insert(k, ReportCellValue::Text(v));
                            }
                            for (k, v) in b.qty_balances {
                                cells.insert(k, ReportCellValue::Qty(v));
                            }
                            for (k, v) in b.money_balances {
                                cells.insert(k, ReportCellValue::Money(v));
                            }
                            ReportResultRow { cells }
                        })
                        .collect();
                    Ok(ReportResultSet {
                        report_key: request.report_key,
                        columns: vec!["item".to_owned(), "qty".to_owned(), "cost".to_owned()],
                        rows,
                        totals: BTreeMap::new(),
                    })
                }
                other => Err(ProblemDetails::from_code(
                    "aifina.reporting.unknown_report",
                    format!("unknown report `{other}`"),
                )
                .with_status(404)),
            }
        })
    }

    fn run_query_dsl<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        spec: &'a erp_sdk_metadata::QueryDslSpec,
        params: BTreeMap<String, serde_json::Value>,
    ) -> BoxFuture<'a, Result<ReportResultSet, ProblemDetails>> {
        Box::pin(async move {
            spec.validate()?;
            let conn = self.lock_conn()?;
            let entity = spec.primary.entity_key.as_str();
            let mut rows: Vec<BTreeMap<String, ReportCellValue>> = Vec::new();
            for entry in query_catalog_entries_conn(&conn, ctx.org_id.as_str(), entity)? {
                let mut m = BTreeMap::new();
                m.insert("id".to_owned(), ReportCellValue::Text(entry.id.to_string()));
                m.insert("code".to_owned(), ReportCellValue::Text(entry.code));
                m.insert("title".to_owned(), ReportCellValue::Text(entry.title));
                m.insert("active".to_owned(), ReportCellValue::Bool(entry.active));
                for (k, v) in entry.fields {
                    m.insert(k, json_to_cell(&v));
                }
                rows.push(m);
            }
            if rows.is_empty() {
                let as_of = spec
                    .primary
                    .as_of_param
                    .as_deref()
                    .and_then(|k| params.get(k))
                    .and_then(|v| v.as_str())
                    .and_then(|s| BusinessDate::parse(s).ok())
                    .unwrap_or(BusinessDate::new(2099, 12, 31).map_err(|e| {
                        ProblemDetails::from_code("aifina.reporting.invalid_date", e.to_string())
                    })?);
                for b in compute_balances_conn(&conn, ctx.org_id.as_str(), entity, Some(as_of))?
                    .into_values()
                {
                    let mut m = BTreeMap::new();
                    for (k, v) in b.dimensions {
                        m.insert(k, ReportCellValue::Text(v));
                    }
                    for (k, v) in b.qty_balances {
                        m.insert(k, ReportCellValue::Int(v.raw()));
                    }
                    for (k, v) in b.money_balances {
                        m.insert(k, ReportCellValue::Int(v.minor));
                    }
                    rows.push(m);
                }
            }
            if let Some(filter) = &spec.filter {
                rows.retain(|r| eval_filter(filter, r, &params));
            }
            let limit = usize::try_from(spec.max_rows.max(1)).unwrap_or(500);
            let out_rows: Vec<ReportResultRow> = rows
                .into_iter()
                .take(limit)
                .map(|cells| ReportResultRow { cells })
                .collect();
            let columns: Vec<String> = spec.group_by.iter().map(|g| g.field.clone()).collect();
            Ok(ReportResultSet {
                report_key: spec.query_key.clone(),
                columns,
                rows: out_rows,
                totals: BTreeMap::new(),
            })
        })
    }
}

fn json_to_cell(v: &serde_json::Value) -> ReportCellValue {
    match v {
        serde_json::Value::Null => ReportCellValue::Null,
        serde_json::Value::Bool(b) => ReportCellValue::Bool(*b),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map_or_else(|| ReportCellValue::Text(n.to_string()), ReportCellValue::Int),
        serde_json::Value::String(s) => ReportCellValue::Text(s.clone()),
        other => ReportCellValue::Text(other.to_string()),
    }
}

fn eval_filter(
    expr: &erp_sdk_metadata::FilterExpr,
    row: &BTreeMap<String, ReportCellValue>,
    params: &BTreeMap<String, serde_json::Value>,
) -> bool {
    use erp_sdk_metadata::{CompareOp, FilterExpr, FilterValue};
    match expr {
        FilterExpr::And { items } => items.iter().all(|i| eval_filter(i, row, params)),
        FilterExpr::Or { items } => items.iter().any(|i| eval_filter(i, row, params)),
        FilterExpr::Not { item } => !eval_filter(item, row, params),
        FilterExpr::Compare { field, cmp, values } => {
            let lhs = row.get(&field.field).unwrap_or(&ReportCellValue::Null);
            let resolve = |fv: &FilterValue| match fv {
                FilterValue::Text(s) => ReportCellValue::Text(s.clone()),
                FilterValue::Int64(i) => ReportCellValue::Int(*i),
                FilterValue::Bool(b) => ReportCellValue::Bool(*b),
                FilterValue::Date(d) => ReportCellValue::Date(*d),
                FilterValue::Param(k) => params.get(k).map_or(ReportCellValue::Null, json_to_cell),
                FilterValue::Null => ReportCellValue::Null,
            };
            match cmp {
                CompareOp::IsNull => matches!(lhs, ReportCellValue::Null),
                CompareOp::IsNotNull => !matches!(lhs, ReportCellValue::Null),
                CompareOp::Eq => values.first().is_some_and(|v| lhs == &resolve(v)),
                CompareOp::Ne => values.first().is_some_and(|v| lhs != &resolve(v)),
                CompareOp::In => values.iter().any(|v| lhs == &resolve(v)),
                _ => true,
            }
        }
    }
}

fn typst_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('#', "\\#")
        .replace('$', "\\$")
}

impl PrintFormPort for SqliteSdkStore {
    fn render_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: PrintRenderRequest,
    ) -> BoxFuture<'a, Result<PrintRenderReceipt, ProblemDetails>> {
        Box::pin(async move {
            let doc = {
                let conn = self.lock_conn()?;
                get_document_conn(&conn, ctx.org_id.as_str(), &request.document_id)?
            }
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.document.not_found",
                    format!("document `{}` not found for printing", request.document_id),
                )
                .with_status(404)
            })?;

            let (bytes, content_type) = match request.format {
                PrintOutputFormat::PdfA2u | PrintOutputFormat::PdfA3u => {
                    let amount_str = format_minor_decimal(doc.total);
                    let mut main_typ = format!(
                        "#set page(paper: \"a4\", margin: 18mm)\n\
                         #set text(font: \"Liberation Sans\", size: 10pt)\n\
                         = Document {}\n\n\
                         *Kind:* {}\n\n\
                         *Date:* {}\n\n\
                         *Total:* {} {}\n\n\
                         *Status:* {:?}\n\n",
                        typst_escape(&doc.number),
                        typst_escape(&doc.doc_kind),
                        doc.economic_date,
                        amount_str,
                        doc.currency.as_str(),
                        doc.status,
                    );
                    if !doc.lines.is_empty() {
                        main_typ.push_str("== Lines\n");
                        for (idx, line) in doc.lines.iter().enumerate() {
                            let label = line
                                .get("sku")
                                .or_else(|| line.get("title"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("line");
                            main_typ.push_str(&format!(
                                "- #{}: {}\n",
                                idx + 1,
                                typst_escape(label)
                            ));
                        }
                    }
                    let req = RenderTypstPdfaRequest {
                        doc_id: doc.id.to_string(),
                        revision: u64::from(doc.version),
                        doc_kind: DocKind::InvoiceToPay,
                        stamp_mode: StampMode::None,
                        profile: PdfaProfile::Pdfa2uArchival,
                        template_bundle: TypstTemplateBundle {
                            main_typ,
                            virtual_files: BTreeMap::new(),
                            custom_fonts: None,
                        },
                        inputs_jcs: b"{}".to_vec(),
                        embedded_xml_win1251: None,
                    };
                    let art = compile_pdfa(&req).map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.print.render_failed",
                            format!("Typst PDF/A render failed: {e}"),
                        )
                        .with_status(500)
                    })?;
                    (art.pdf_bytes, "application/pdf")
                }
                PrintOutputFormat::Xlsx => {
                    let headers = vec![
                        "Number".to_owned(),
                        "Kind".to_owned(),
                        "Date".to_owned(),
                        "Currency".to_owned(),
                        "Total".to_owned(),
                        "Detail".to_owned(),
                    ];
                    let mut rows = vec![vec![
                        XlsxCell::Text {
                            value: sanitize_spreadsheet_cell(&doc.number),
                        },
                        XlsxCell::Text {
                            value: sanitize_spreadsheet_cell(&doc.doc_kind),
                        },
                        XlsxCell::Text {
                            value: doc.economic_date.to_string(),
                        },
                        XlsxCell::Text {
                            value: doc.currency.as_str().to_owned(),
                        },
                        XlsxCell::Text {
                            value: format_minor_decimal(doc.total),
                        },
                        XlsxCell::Text {
                            value: sanitize_spreadsheet_cell(&format!("{:?}", doc.status)),
                        },
                    ]];
                    for (idx, line) in doc.lines.iter().enumerate() {
                        rows.push(vec![
                            XlsxCell::Text {
                                value: format!("L{}", idx + 1),
                            },
                            XlsxCell::Text {
                                value: "line".to_owned(),
                            },
                            XlsxCell::Text {
                                value: doc.economic_date.to_string(),
                            },
                            XlsxCell::Text {
                                value: doc.currency.as_str().to_owned(),
                            },
                            XlsxCell::Empty,
                            XlsxCell::Text {
                                value: sanitize_spreadsheet_cell(&line.to_string()),
                            },
                        ]);
                    }
                    let xlsx_bytes = write_xlsx_constant_memory("Document", &headers, &rows, None)
                        .map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.print.render_failed",
                                format!("XLSX render failed: {e}"),
                            )
                            .with_status(500)
                        })?;
                    (
                        xlsx_bytes,
                        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                    )
                }
            };

            let idem_key = format!(
                "print-{}-{}-{:?}-v{}",
                request.template_key, doc.id, request.format, doc.version
            );
            let put = self
                .custody
                .put_immutable_blob(&ctx.org_id, &bytes, content_type, &idem_key)
                .await?;
            Ok(PrintRenderReceipt {
                artifact_ref: put.blob_ref.0,
                format: request.format,
                sha256_hex: put.sha256_hex,
                size_bytes: put.size_bytes,
            })
        })
    }
}

impl OpeningBalanceLoaderPort for SqliteSdkStore {
    fn load_opening_balances<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        batch_id: &'a str,
        as_of: BusinessDate,
        lines: Vec<OpeningBalanceLine>,
    ) -> BoxFuture<'a, Result<OpeningBalanceImportReceipt, ProblemDetails>> {
        Box::pin(async move {
            let line_count = lines.len();
            let currency = lines
                .first()
                .map_or(CurrencyCode::RUB, |l| l.signed_amount.currency);
            let mut items = Vec::with_capacity(line_count);
            for line in lines {
                if line.signed_amount.minor == 0 {
                    continue;
                }
                let side = if line.signed_amount.minor > 0 {
                    PostingSide::Debit
                } else {
                    PostingSide::Credit
                };
                let abs = line.signed_amount.minor.checked_abs().ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "opening amount overflow")
                })?;
                items.push(OpeningBalanceItem {
                    account_code: line.account_code,
                    side,
                    amount: Money::new(abs, line.signed_amount.currency).map_err(|e| {
                        ProblemDetails::from_code("aifina.money.overflow", e.to_string())
                    })?,
                    dimensions: line.dimensions,
                });
            }
            let legs = build_opening_balance_legs(&items, "000", currency)?;
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            let doc_id = DocumentId::from_parts(1_700_000_000_000, 0, next_seq(&tx, "open_bal")?);
            post_journal_conn(
                &tx,
                ctx.org_id.as_str(),
                aifina_sdk_domain::JournalPostRequest {
                    idempotency_key: format!("opening:{batch_id}"),
                    source_document_id: doc_id,
                    economic_date: as_of,
                    legs,
                },
                None,
            )?;
            tx.commit().map_err(sql_err)?;
            Ok(OpeningBalanceImportReceipt {
                batch_id: batch_id.to_owned(),
                line_count,
                as_of,
            })
        })
    }
}

impl HitlApprovalPort for SqliteSdkStore {
    fn create_request<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: HitlApprovalRequest,
    ) -> BoxFuture<'a, Result<HitlApprovalReceipt, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let seq = next_seq(&conn, "hitl")?;
            let request_id = format!("hitl_{seq:06}");
            conn.execute(
                "INSERT INTO sdk_hitl_approvals (
                    org_id, request_id, target_kind, target_id, summary,
                    risk_tier, preview_json, status
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending')",
                params![
                    ctx.org_id.as_str(),
                    request_id,
                    request.target_kind,
                    request.target_id,
                    request.summary,
                    request.risk_tier,
                    serde_json::to_string(&request.preview_payload).map_err(json_err)?,
                ],
            )
            .map_err(sql_err)?;
            Ok(HitlApprovalReceipt {
                request_id,
                status: "pending".to_owned(),
                target_id: request.target_id,
            })
        })
    }

    fn get_status<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<HitlApprovalReceipt>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT request_id, status, target_id FROM sdk_hitl_approvals
                 WHERE org_id = ?1 AND request_id = ?2",
                params![ctx.org_id.as_str(), request_id],
                |r| {
                    Ok(HitlApprovalReceipt {
                        request_id: r.get(0)?,
                        status: r.get(1)?,
                        target_id: r.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(sql_err)
        })
    }
}
