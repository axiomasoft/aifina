//! Bound report inputs and portable sealed journal projections shared by both stores.
mod balances;
pub mod copilot;
mod management;
mod scan;
mod statement;
pub use scan::JournalScan;

use crate::{
    drilldown::uri_codec::{DrilldownCell, DrilldownScope, DrilldownToken},
    planner::semantic_query_v2::{
        AccountingLayer, KeysetCursor, Metric, PeriodAccess, SemanticQueryPlan,
    },
    reports::{
        ReportLine, Snapshot,
        account_analysis_and_chess::{ChessOptions, Correspondence, JournalChess},
        trial_balance_osv::TrialBalanceFold,
    },
};
use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, DateRange, Money, PartyId, PrefixedUlid, ProblemDetails,
    TenantCtx,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope, LegSide};
use aifina_ports::{QueryPage, QueryRequest};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

/// Report families accepted at both semantic boundaries.
pub fn registered(key: &str) -> bool {
    key == "analytics.month_close_findings"
        || copilot::ability(key).is_some()
        || management::supports(key)
        || matches!(
            key,
            "reports.osv"
                | "reports.account_osv"
                | "reports.card"
                | "reports.chess"
                | "reports.analysis"
                | "reports.ledger"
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
fn backend(_: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.analytics.report_read_failed",
        "Unable to read the report snapshot",
    )
    .with_status(503)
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
    page_version: Option<String>,
    #[serde(rename = "minWalLsn")]
    _lsn: Option<String>,
}
/// Compiled and authenticated before reading any journal rows.
pub struct Report {
    request: QueryRequest,
    f: Filters,
    pin: Option<i64>,
    token: Option<DrilldownToken>,
    after: Option<KeysetCursor>,
}
fn session_key(ctx: &TenantCtx) -> Result<[u8; 32], ProblemDetails> {
    use aifina_core::{SecretToken, SecretTokenError};
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    static SECRET: OnceLock<Result<SecretToken, SecretTokenError>> = OnceLock::new();
    let secret = SECRET
        .get_or_init(SecretToken::generate)
        .as_ref()
        .map_err(backend)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.expose_bytes()).map_err(backend)?;
    // A session may outlive a role assignment or a narrowing of its grants.
    mac.update(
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
    Ok(mac.finalize().into_bytes().into())
}
impl Report {
    /// Validate scope, pagination and signed membership against the current principal.
    pub fn compile(ctx: &TenantCtx, q: QueryRequest) -> Result<Self, ProblemDetails> {
        let drill = q.view_key == "reports.drilldown";
        let f: Filters = Filters::deserialize(&q.filters)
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
        match f.page_version.as_deref() {
            None | Some("v1") => {}
            Some("v2") if q.view_key == "reports.osv" => {}
            Some("v2") => return Err(invalid("pageVersion v2 is supported for reports.osv")),
            Some(_) => {
                return Err(invalid(
                    "unsupported pageVersion; expected \"v1\" or \"v2\"",
                ));
            }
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
        let report = Self {
            after: plan.after,
            request: q,
            f,
            pin,
            token,
        };
        statement::validate_osv_v2_compile(&report)?;
        Ok(report)
    }
    /// Whether `reports.osv` uses cursor-paged snapshot reads (`pageVersion: "v2"`).
    pub(super) fn osv_paged(&self) -> bool {
        self.request.view_key == "reports.osv" && self.f.page_version.as_deref() == Some("v2")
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
 e.id,e.document_id,e.book_code,e.posting_group_id,e.recon_bridge_code,l.tax_diff_code,e.close_run_id) AS TEXT) AS payload,e.sequence AS seq,l.id AS row_id
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
 WHERE e.org_id=$1 AND e.book_code=$2 AND e.functional_currency=$3 AND e.occurred_on BETWEEN $4 AND $5 AND e.sequence<=$6";
/// Explicit allocations, including signed storno. Never infer pairs from leg combinations.
pub const PAIRS:&str="SELECT CAST(json_array(e.sequence,e.occurred_on,d.account_id,c.account_id,p.base_amount_minor,
 CASE WHEN d.account_id=c.account_id OR e.entry_kind='internal_reclass' THEN 1 ELSE 0 END) AS TEXT) AS payload,e.sequence AS seq,p.id AS row_id
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_corr_pair p ON p.org_id=e.org_id AND p.entry_id=e.id
 JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
 JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
 WHERE e.org_id=$1 AND e.book_code=$2 AND e.functional_currency=$3 AND e.occurred_on BETWEEN $4 AND $5 AND e.sequence<=$6";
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
    let mut projection = Projection::new(ctx, p, seq)?;
    for row in raw {
        projection.line(ctx, p, &row)?;
    }
    for row in allocations {
        projection.pair(p, &row)?;
    }
    projection.finish(ctx, p)
}

struct Projection {
    snapshot: Snapshot,
    origins: BTreeMap<PrefixedUlid, Origin>,
    lines: Vec<ReportLine>,
    pairs: JournalChess,
    totals: Option<management::Totals>,
    balances: balances::Balances,
}

impl Projection {
    fn new(ctx: &TenantCtx, p: &Report, seq: i64) -> Result<Self, ProblemDetails> {
        let snapshot = Snapshot {
            org: ctx.org_id.clone(),
            book: p.f.book_code,
            pinned_watermark: u64::try_from(seq).map_err(invalid)?,
        };
        if p.request.view_key == "reports.reconciliation" {
            statement::validate_reconciliation(p, &snapshot)?;
        }
        statement::validate_osv_cursor_if_paged(ctx, p, &snapshot)?;
        let totals = management::supports(&p.request.view_key)
            .then(|| management::Totals::new(p))
            .transpose()?;
        Ok(Self {
            balances: balances::Balances::new(p, &snapshot)?,
            snapshot,
            origins: BTreeMap::new(),
            lines: Vec::new(),
            pairs: JournalChess::default(),
            totals,
        })
    }

    fn line(&mut self, ctx: &TenantCtx, p: &Report, row: &str) -> Result<(), ProblemDetails> {
        let money = |n| Money::new(n, p.f.currency).map_err(invalid);
        let l: StoredLine = serde_json::from_str(row).map_err(backend)?;
        let difference = l
            .base
            .checked_sub(l.nu)
            .ok_or_else(|| invalid("measure overflow"))?;
        let code = l.difference.as_deref().unwrap_or("");
        let line = ReportLine {
            org: self.snapshot.org.clone(),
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
        };
        if self
            .balances
            .consume(ctx, p, &self.snapshot, &line, l.close_run.is_some())?
        {
            return Ok(());
        }
        let origin = Origin {
            entry: l.entry,
            doc: l.doc,
            group: l.group,
            bridge: l.bridge,
        };
        if let Some(totals) = &mut self.totals {
            return totals.line(p, &line, origin);
        }
        let key = p.request.view_key.as_str();
        if key == "reports.drilldown" && !p.token.as_ref().ok_or_else(denied)?.admits(&line) {
            return Ok(());
        }
        if key == "reports.reconciliation"
            && (line.party != p.f.party_id
                || line.contract != p.f.contract_id
                || !p.f.roles.contains_key(&line.account))
        {
            return Ok(());
        }
        if matches!(key, "reports.drilldown" | "reports.reconciliation")
            && self.lines.len() >= p.request.limit as usize
        {
            return Err(invalid("report exceeds requested limit"));
        }
        if matches!(
            key,
            "reports.card" | "reports.drilldown" | "reports.reconciliation"
        ) {
            self.origins.insert(line.line_id.clone(), origin);
        }
        self.lines.push(line);
        Ok(())
    }

    fn pair(&mut self, p: &Report, row: &str) -> Result<(), ProblemDetails> {
        let money = |n| Money::new(n, p.f.currency).map_err(invalid);
        let (committed_seq, occurred_on, debit, credit, n, internal): (
            u64,
            BusinessDate,
            AccountId,
            AccountId,
            i64,
            i32,
        ) = serde_json::from_str(row).map_err(backend)?;
        let pair = Correspondence {
            org: self.snapshot.org.clone(),
            book: self.snapshot.book,
            committed_seq,
            occurred_on,
            debit,
            credit,
            amount: money(n)?,
            internal_reclass: internal != 0,
        };
        if let Some(totals) = &mut self.totals {
            return totals.pair(p, &pair);
        }
        let options = ChessOptions {
            include_internal_reclass: p.f.include_internal_reclass,
        };
        self.pairs
            .push(&self.snapshot, p.f.period, options, pair)
            .map_err(invalid)
    }

    fn finish(self, ctx: &TenantCtx, p: &Report) -> Result<QueryPage, ProblemDetails> {
        statement::page(ctx, p, self)
    }
}
/// Returns a scoped page after checking the current sealed contour.
pub fn partial_error() -> ProblemDetails {
    denied()
}
