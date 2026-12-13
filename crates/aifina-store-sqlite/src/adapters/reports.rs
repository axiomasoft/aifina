//! Bound report inputs and portable sealed journal projections shared by both stores.
pub mod copilot;
mod management;
mod statement;

use aifina_analytics::{
    drilldown::uri_codec::{DrilldownScope, DrilldownToken},
    planner::semantic_query_v2::{AccountingLayer, Metric, PeriodAccess, SemanticQueryPlan},
    reports::{ReportLine, Snapshot, account_analysis_and_chess::Correspondence},
};
use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, DateRange, Money, PartyId, PrefixedUlid, ProblemDetails,
    TenantCtx,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope, LegSide};
use aifina_ports::{QueryPage, QueryRequest};
use rusqlite::{Connection, params};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

/// Report families accepted at both semantic boundaries.
pub fn registered(key: &str) -> bool {
    key == "analytics.month_close_findings"
        || copilot::ability(key).is_some()
        || matches!(
            key,
            "reports.osv"
                | "reports.account_osv"
                | "reports.card"
                | "reports.chess"
                | "reports.analysis"
                | "reports.ledger"
                | "reports.pnl"
                | "reports.bridge"
                | "reports.balance"
                | "reports.cashflow"
                | "reports.plan_fact"
                | "reports.unit_economics"
                | "reports.reconciliation"
                | "reports.drilldown"
        )
}
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.analytics.invalid_report", e.to_string()).with_status(422)
}
fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.analytics.scope_partial_restricted",
        "Report detail is outside the authorized scope",
    )
    .with_status(403)
}
fn backend(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.analytics.report_read_failed", e.to_string()).with_status(503)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Filters {
    #[serde(default)]
    postings: Vec<copilot::Posting>,
    scenario: Option<copilot::Scenario>,
    book_code: BookScope,
    currency: CurrencyCode,
    period: DateRange,
    account_id: Option<AccountId>,
    party_id: Option<PartyId>,
    contract_id: Option<PrefixedUlid>,
    pinned_watermark: Option<String>,
    token: Option<String>,
    #[serde(default)]
    include_internal_reclass: bool,
    #[serde(default)]
    roles: BTreeMap<AccountId, management::Role>,
    plan: Option<Money>,
    units: Option<String>,
    layer: Option<String>,
    #[serde(rename = "minWalLsn")]
    _lsn: Option<String>,
}
/// Compiled and authenticated before reading any journal rows.
pub struct Report {
    request: QueryRequest,
    f: Filters,
    pin: Option<i64>,
    token: Option<DrilldownToken>,
}
fn session_key(ctx: &TenantCtx) -> Result<[u8; 32], ProblemDetails> {
    static SECRET: OnceLock<Result<[u8; 32], getrandom::Error>> = OnceLock::new();
    let secret = SECRET
        .get_or_init(|| {
            let mut key = [0; 32];
            getrandom::fill(&mut key)?;
            Ok(key)
        })
        .as_ref()
        .map_err(backend)?;
    let mut key = blake3::Hasher::new_keyed(secret);
    // A session may outlive a role assignment or a narrowing of its grants.
    key.update(
        &aifina_core::canonicalize_jcs_bytes(&(
            &ctx.tenant_id,
            &ctx.org_id,
            &ctx.session_id,
            &ctx.active_role_id,
            ctx.policy_epoch.to_string(),
            ctx.staff_epoch.to_string(),
            &ctx.visible_direction_ids,
            ctx.read_sensitive,
        ))
        .map_err(backend)?,
    );
    Ok(*key.finalize().as_bytes())
}
impl Report {
    /// Validate scope, pagination and signed membership against the current principal.
    pub fn compile(ctx: &TenantCtx, q: QueryRequest) -> Result<Self, ProblemDetails> {
        let drill = q.view_key == "reports.drilldown";
        let f: Filters = serde_json::from_value(q.filters.clone())
            .map_err(|e| if drill { denied() } else { invalid(e) })?;
        let token = if drill {
            let scope = scope(ctx, &f, f.account_id.as_ref().ok_or_else(denied)?, f.period);
            Some(
                DrilldownToken::verify(
                    f.token.as_deref().ok_or_else(denied)?,
                    &scope,
                    &session_key(ctx)?,
                )
                .map_err(|_| denied())?,
            )
        } else {
            None
        };
        if !registered(&q.view_key) || f.book_code == BookScope::Shared {
            return Err(invalid("unknown report or book"));
        }
        if copilot::ability(&q.view_key).is_some() {
            let close = q.view_key == copilot::CLOSE;
            if f.book_code
                != (if close {
                    BookScope::Rsbu
                } else {
                    BookScope::Mgmt
                })
                || f.layer.as_deref().is_some_and(|s| s != "BU")
                || close == f.scenario.is_some()
                || !close && !f.postings.is_empty()
            {
                return Err(invalid("invalid book, layer or scenario for copilot view"));
            }
        } else if f.scenario.is_some() || !f.postings.is_empty() {
            return Err(invalid("scenario inputs require a copilot view"));
        }
        let plan = SemanticQueryPlan::compile(
            &q,
            Metric::Simple,
            AccountingLayer::Bu,
            PeriodAccess::Scoped,
        )
        .map_err(invalid)?;
        if q.limit > 5000 {
            return Err(invalid("report limit exceeds 5000"));
        }
        let explicit = f
            .pinned_watermark
            .as_deref()
            .map(str::parse::<i64>)
            .transpose()
            .map_err(invalid)?;
        let from_cursor = plan
            .after
            .as_ref()
            .map(|k| k.sort_key.split('/').next().unwrap_or("").parse::<i64>())
            .transpose()
            .map_err(invalid)?;
        let signed = token
            .as_ref()
            .map(|t| i64::try_from(t.pinned_watermark()))
            .transpose()
            .map_err(invalid)?;
        let pin = signed.or(explicit).or(from_cursor);
        if [signed, explicit, from_cursor]
            .into_iter()
            .flatten()
            .any(|n| Some(n) != pin)
        {
            return Err(invalid("inconsistent watermark"));
        }
        Ok(Self {
            request: q,
            f,
            pin,
            token,
        })
    }
    /// Bound SQL book.
    pub fn book(&self) -> &str {
        self.f.book_code.as_str()
    }
    /// Bound functional currency.
    pub fn currency(&self) -> &str {
        self.f.currency.as_str()
    }
    /// Inclusive last accounting date.
    pub fn end(&self) -> String {
        self.f.period.end().to_string()
    }
    /// Opening balances include the authorized historical prefix.
    pub fn start(&self) -> String {
        if matches!(
            self.request.view_key.as_str(),
            "reports.card"
                | "reports.drilldown"
                | "reports.chess"
                | "reports.analysis"
                | "reports.bridge"
        ) {
            self.f.period.start().to_string()
        } else {
            "0001-01-01".into()
        }
    }
    /// Bridge reconciliation reads each book's actual emissions.
    pub fn books(&self) -> Vec<&str> {
        if self.request.view_key == "reports.bridge" {
            vec!["RSBU", "MGMT", "MGMT_ELIM"]
        } else {
            vec![self.book()]
        }
    }
    /// Correspondences are needed only for these statements.
    pub fn needs_pairs(&self) -> bool {
        matches!(
            self.request.view_key.as_str(),
            "reports.chess" | "reports.analysis" | "reports.cashflow"
        )
    }
    /// Enforce the committed prefix of this transaction.
    pub fn horizon(&self, latest: i64) -> Result<i64, ProblemDetails> {
        let pin = self.pin.unwrap_or(latest);
        if !(0..=latest).contains(&pin) {
            return Err(invalid("watermark outside committed prefix"));
        }
        Ok(pin)
    }
}
fn scope(ctx: &TenantCtx, f: &Filters, account: &AccountId, period: DateRange) -> DrilldownScope {
    DrilldownScope {
        org: ctx.org_id.clone(),
        actor: ctx.actor_id.clone(),
        book: f.book_code,
        currency: f.currency,
        account: account.clone(),
        period,
    }
}

/// Projection order matches StoredLine. Both dialects support SQL/JSON arrays.
pub const LINES:&str="SELECT CAST(json_array(e.sequence,e.occurred_on,l.id,v.account_id,v.account_kind,l.side,
 l.party_id,l.contract_id,l.base_amount_minor,l.nu_amount_minor,l.amount_minor,l.currency,
 e.id,e.document_id,e.book_code,e.posting_group_id,e.recon_bridge_code,l.tax_diff_code,e.close_run_id) AS TEXT)
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
 WHERE e.org_id=$1 AND e.book_code=$2 AND e.functional_currency=$3 AND e.occurred_on BETWEEN $4 AND $5 AND e.sequence<=$6
 ORDER BY e.sequence,l.id LIMIT 50001";
/// Explicit allocations, including signed storno. Never infer pairs from leg combinations.
pub const PAIRS:&str="SELECT CAST(json_array(e.sequence,e.occurred_on,d.account_id,c.account_id,p.base_amount_minor,
 CASE WHEN d.account_id=c.account_id OR e.entry_kind='internal_reclass' THEN 1 ELSE 0 END) AS TEXT)
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_corr_pair p ON p.org_id=e.org_id AND p.entry_id=e.id
 JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
 JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
 WHERE e.org_id=$1 AND e.book_code=$2 AND e.functional_currency=$3 AND e.occurred_on BETWEEN $4 AND $5 AND e.sequence<=$6
 ORDER BY e.sequence,p.id LIMIT 50001";
#[derive(Deserialize)]
struct StoredLine {
    seq: u64,
    day: BusinessDate,
    id: PrefixedUlid,
    account: AccountId,
    kind: AccountKind,
    side: LegSide,
    party: Option<PartyId>,
    contract: Option<PrefixedUlid>,
    base: i64,
    nu: i64,
    amount: i64,
    currency: CurrencyCode,
    entry: PrefixedUlid,
    doc: Option<PrefixedUlid>,
    book: BookScope,
    group: PrefixedUlid,
    bridge: aifina_ledger::domain::journal::ReconBridgeCode,
    difference: Option<String>,
    #[serde(default)]
    close_run: Option<String>,
}
struct Origin {
    close: bool,
    entry: PrefixedUlid,
    doc: Option<PrefixedUlid>,
    group: PrefixedUlid,
    bridge: aifina_ledger::domain::journal::ReconBridgeCode,
}
/// Assemble the same typed core snapshot from either dialect.
pub fn evaluate(
    ctx: &TenantCtx,
    p: &Report,
    seq: i64,
    raw: Vec<String>,
    allocations: Vec<String>,
) -> Result<QueryPage, ProblemDetails> {
    if raw.len() > 50000 || allocations.len() > 50000 {
        return Err(invalid("report scan ceiling exceeded"));
    }
    let currency = p.f.currency;
    let money = |n| Money::new(n, currency).map_err(invalid);
    let snapshot = Snapshot {
        org: ctx.org_id.clone(),
        book: p.f.book_code,
        pinned_watermark: u64::try_from(seq).map_err(invalid)?,
    };
    let mut origins = BTreeMap::new();
    let mut lines = Vec::with_capacity(raw.len());
    for row in raw {
        let l: StoredLine = serde_json::from_str(&row).map_err(backend)?;
        origins.insert(
            l.id.clone(),
            Origin {
                close: l.close_run.is_some(),
                entry: l.entry,
                doc: l.doc,
                group: l.group,
                bridge: l.bridge,
            },
        );
        let difference = l
            .base
            .checked_sub(l.nu)
            .ok_or_else(|| invalid("measure overflow"))?;
        let code = l.difference.as_deref().unwrap_or("");
        lines.push(ReportLine {
            org: ctx.org_id.clone(),
            book: l.book,
            committed_seq: l.seq,
            occurred_on: l.day,
            entry_seq: l.seq,
            line_id: l.id,
            account: l.account,
            kind: l.kind,
            side: l.side,
            party: l.party,
            contract: l.contract,
            bu: money(l.base)?,
            nu: money(l.nu)?,
            pr: money(if code.starts_with("PERM_") {
                difference
            } else {
                0
            })?,
            vr: money(if code.starts_with("TEMP_") {
                difference
            } else {
                0
            })?,
            transaction: Money::new(l.amount, l.currency).map_err(invalid)?,
            quantity: None,
        });
    }
    let mut pairs = Vec::with_capacity(allocations.len());
    for row in allocations {
        let (committed_seq, occurred_on, debit, credit, n, internal): (
            u64,
            BusinessDate,
            AccountId,
            AccountId,
            i64,
            i32,
        ) = serde_json::from_str(&row).map_err(backend)?;
        pairs.push(Correspondence {
            org: ctx.org_id.clone(),
            book: snapshot.book,
            committed_seq,
            occurred_on,
            debit,
            credit,
            amount: money(n)?,
            internal_reclass: internal != 0,
        });
    }
    statement::page(ctx, p, &snapshot, &lines, &origins, &pairs)
}
/// Read in the transaction owned by the native or placed analytics dispatcher.
pub(crate) fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    p: &Report,
) -> Result<QueryPage, ProblemDetails> {
    if conn.is_autocommit() {
        return Err(backend("missing report snapshot"));
    }
    let org = ctx.org_id.as_str();
    let seq = p.horizon(
        conn.query_row(
            "SELECT coalesce(max(committed_seq),0) FROM fin_journal_sequence WHERE org_id=?1",
            [org],
            |r| r.get(0),
        )
        .map_err(backend)?,
    )?;
    let requested = p.projection_accounts();
    if !requested.is_empty() {
        let encoded = aifina_core::canonicalize_jcs_string(&requested).map_err(|e| {
            ProblemDetails::from_code("aifina.analytics.invalid_report", e.to_string())
        })?;
        let sql = format!(
            "SELECT COUNT(*) FROM ({}) AS eligible WHERE id IN (SELECT value FROM json_each($5))",
            copilot::ACCOUNTS
        );
        let found = conn
            .query_row(
                &sql,
                params![org, p.book(), p.currency(), p.end(), encoded],
                |r| r.get::<_, i64>(0),
            )
            .map_err(backend)?;
        copilot::check_accounts(p, found)?;
    }
    let mut lines = Vec::new();
    let mut pairs = Vec::new();
    for book in p.books() {
        let start = p.start();
        let end = p.end();
        if (!ctx.read_sensitive || ctx.visible_direction_ids != "*")
            && conn
                .query_row(
                    include_str!("../../sql/universal_journal/queries/turnover_contour.sql"),
                    params![
                        org,
                        book,
                        p.currency(),
                        start,
                        end,
                        seq,
                        ctx.read_sensitive,
                        ctx.visible_direction_ids
                    ],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(backend)?
        {
            return Err(denied());
        }
        let load = |sql| -> Result<Vec<String>, ProblemDetails> {
            conn.prepare(sql)
                .map_err(backend)?
                .query_map(params![org, book, p.currency(), start, end, seq], |r| {
                    r.get(0)
                })
                .map_err(backend)?
                .collect::<Result<_, _>>()
                .map_err(backend)
        };
        lines.extend(load(LINES)?);
        if p.needs_pairs() {
            pairs.extend(load(PAIRS)?);
        }
    }
    evaluate(ctx, p, seq, lines, pairs)
}
/// Returns a scoped page after checking the current sealed contour.
pub fn partial_error() -> ProblemDetails {
    denied()
}
