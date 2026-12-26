//! Shared K15 fixture and same-snapshot PDF/XLSX/legacy parity tests.
use super::parsers::{ParsedOsvRow, parse_pdf_osv_rows, parse_xlsx_osv_rows, read_all};
use super::*;
use crate::ApiConfig;
use aifina_analytics::adapters::reports::{Report, evaluate};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
use aifina_ports::{BoxFuture, SemanticQuery};
use serde_json::json;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

pub(super) fn account_id(n: u64) -> String {
    format!("acc_01J{n:023}")
}

fn raw_leg(seq: u64, lid: u64, account: &str, kind: &str, side: &str, minor: i64) -> String {
    json!([
        seq,
        "2026-03-10",
        format!("jln_{lid:026}"),
        account,
        kind,
        side,
        null,
        null,
        minor,
        minor,
        minor,
        "RUB",
        format!("jrn_{seq:026}"),
        null,
        "RSBU",
        format!("grp_{seq:026}"),
        "IDENTICAL",
        null,
        null
    ])
    .to_string()
}

pub(super) fn lines_balanced_pairs(pairs: usize, include_off_balance: bool) -> Vec<String> {
    let mut out = Vec::new();
    let (mut seq, mut lid) = (1u64, 1u64);
    let mut i = 0usize;
    while i < pairs * 2 {
        let amt = if pairs >= 41 && (i == 80 || i + 1 == 80) {
            34_050
        } else {
            100
        };
        let (dr, cr) = if pairs >= 41 && i + 1 == 80 {
            (account_id((i + 2) as u64), account_id((i + 1) as u64))
        } else {
            (account_id((i + 1) as u64), account_id((i + 2) as u64))
        };
        out.push(raw_leg(seq, lid, &dr, "active", "debit", amt));
        lid += 1;
        out.push(raw_leg(seq, lid, &cr, "passive", "credit", amt));
        lid += 1;
        seq += 1;
        i += 2;
    }
    if include_off_balance {
        out.push(raw_leg(
            seq,
            lid,
            &account_id(161),
            "off_balance",
            "debit",
            50,
        ));
        out.push(raw_leg(
            seq,
            lid + 1,
            &account_id(999_000),
            "off_balance_bridge",
            "credit",
            50,
        ));
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Fault {
    None,
    RevokeOnSecondPage,
    DropRowOnSecondPage,
    DuplicateRowOnSecondPage,
    DriftTotalsOnSecondPage,
    SwapAccountIdKeepSortKey,
    ReorderRowsOnSecondPage,
    SpoofRowCurrencyKeepMinor,
    SpoofTotalsCurrencyKeepMinor,
    TamperScopeTagKeepAccount,
    TamperLayerOnSecondPage,
    TamperNextCursor,
}

pub(super) struct OsvHost {
    state: Arc<OnceLock<Arc<ApiState>>>,
    raw: Vec<String>,
    pub(super) calls: AtomicUsize,
    pub(super) fault: Mutex<Fault>,
}

impl OsvHost {
    pub(super) fn set_fault(&self, fault: Fault) {
        if let Ok(mut guard) = self.fault.lock() {
            *guard = fault;
        }
    }

    pub(super) fn reset_calls(&self) {
        self.calls.store(0, Ordering::SeqCst);
    }
}

fn flip_first_hex(s: &str) -> String {
    let mut chars = s.chars();
    let first = match chars.next() {
        Some('0') => '1',
        Some(_) => '0',
        None => '0',
    };
    std::iter::once(first).chain(chars).collect()
}

fn apply_fault(fault: Fault, n: usize, page: &mut aifina_ports::QueryPage) {
    if n == 0 && matches!(fault, Fault::TamperNextCursor) {
        if let Some(tok) = page.next_cursor.as_deref() {
            page.next_cursor = Some(format!("{tok}x"));
        }
        return;
    }
    if n != 1 {
        return;
    }
    match fault {
        Fault::DropRowOnSecondPage => {
            if let Some(rows) = page.data["rows"].as_array_mut() {
                rows.pop();
            }
        }
        Fault::DuplicateRowOnSecondPage => {
            if let Some(rows) = page.data["rows"].as_array_mut()
                && let Some(first) = rows.first().cloned()
            {
                rows[1] = first;
            }
        }
        Fault::DriftTotalsOnSecondPage => {
            page.data["totals"]["turnoverDr"]["minor"] = json!("999999");
        }
        Fault::SwapAccountIdKeepSortKey => {
            if let Some(rows) = page.data["rows"].as_array_mut() {
                rows[0]["accountId"] = json!(account_id(999_999));
            }
        }
        Fault::ReorderRowsOnSecondPage => {
            if let Some(rows) = page.data["rows"].as_array_mut() {
                rows.swap(0, 1);
            }
        }
        Fault::SpoofRowCurrencyKeepMinor => {
            if let Some(rows) = page.data["rows"].as_array_mut() {
                rows[0]["turnoverDr"]["currency"] = json!("USD");
            }
        }
        Fault::SpoofTotalsCurrencyKeepMinor => {
            page.data["totals"]["turnoverDr"]["currency"] = json!("USD");
        }
        Fault::TamperScopeTagKeepAccount => {
            if let Some(rows) = page.data["rows"].as_array_mut()
                && let Some(sk) = rows[0]["sortKey"].as_str()
            {
                let mut parts: Vec<String> = sk.split('/').map(str::to_owned).collect();
                parts[7] = flip_first_hex(&parts[7]);
                rows[0]["sortKey"] = json!(parts.join("/"));
            }
        }
        Fault::TamperLayerOnSecondPage => {
            page.data["layer"] = json!("NU");
            if let Some(rows) = page.data["rows"].as_array_mut() {
                for row in rows {
                    if let Some(sk) = row["sortKey"].as_str() {
                        let mut parts: Vec<String> = sk.split('/').map(str::to_owned).collect();
                        parts[6] = "NU".to_owned();
                        row["sortKey"] = json!(parts.join("/"));
                    }
                }
            }
        }
        Fault::None | Fault::RevokeOnSecondPage | Fault::TamperNextCursor => {}
    }
}

impl SemanticQuery for OsvHost {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<aifina_ports::QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let fault = self.fault.lock().map(|g| *g).unwrap_or(Fault::None);
            if n == 1 && matches!(fault, Fault::RevokeOnSecondPage) {
                if let Some(s) = self.state.get() {
                    s.set_policy_epoch(&ctx.org_id, ctx.policy_epoch + 1);
                }
                return Err(aifina_analytics::adapters::reports::partial_error());
            }
            let report = Report::compile(ctx, q)?;
            let mut page = evaluate(ctx, &report, 200, self.raw.clone(), Vec::new())?;
            apply_fault(fault, n, &mut page);
            Ok(page)
        })
    }
}

pub(super) fn setup_with_lines(
    raw: Vec<String>,
    fault: Fault,
) -> Result<(Arc<ApiState>, PipelineRequestContext, Arc<OsvHost>), ProblemDetails> {
    let org = OrgId::generate();
    let actor = ActorId::generate();
    let ctx = TenantCtx {
        org_id: org.clone(),
        tenant_id: TenantId::from_parts(0, 0, 1),
        actor_id: actor.clone(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(0, 0, 1),
        correlation_id: CommandReceiptId::from_parts(0, 0, 1),
        policy_epoch: 1,
        staff_epoch: 1,
        active_role_id: "chief_accountant".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let state_slot = Arc::new(OnceLock::new());
    let host = Arc::new(OsvHost {
        state: state_slot.clone(),
        raw,
        calls: AtomicUsize::new(0),
        fault: Mutex::new(fault),
    });
    let mut final_state = ApiState::new(ApiConfig::default(), Default::default());
    final_state.default_org_id = org;
    final_state
        .authz
        .grant_role(
            aifina_authz::UserRoleAssignment {
                id: "asn_osv_export".into(),
                org_id: ctx.org_id.clone(),
                user_id: actor.to_string(),
                role_id: "builtin.chief_accountant".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "osv export test".into(),
            },
            aifina_authz::SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| invalid(e.to_string()))?;
    final_state.semantic_query = host.clone();
    let final_arc = Arc::new(final_state);
    let _ = state_slot.set(final_arc.clone());
    let pctx = PipelineRequestContext {
        rls_prologue: crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue(
            &ctx, false, 1,
        )?,
        tenant_ctx: ctx,
        parsed_body: json!({
            "viewKey": "reports.osv",
            "limit": 80,
            "sheetTitle": "OSV",
            "filters": {
                "bookCode": "RSBU",
                "currency": "RUB",
                "period": {"start": "2026-03-01", "end": "2026-03-31"},
                "pageVersion": "v2"
            }
        }),
        traceparent: String::new(),
        idempotency_claim: None,
        human_actor_proof: None,
        held_shared_pod_permit: false,
        partner_binding: None,
        partner_context: None,
        distributed_epochs: None,
    };
    Ok((final_arc, pctx, host))
}

pub(super) fn setup(
    fault: Fault,
) -> Result<(Arc<ApiState>, PipelineRequestContext, Arc<OsvHost>), ProblemDetails> {
    setup_with_lines(lines_balanced_pairs(80, true), fault)
}

pub(super) fn assert_rows_match_f12_161(
    pdf_rows: &[ParsedOsvRow],
    xlsx_rows: &[ParsedOsvRow],
    f12_rows: &[Value],
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(f12_rows.len(), 161);
    assert_eq!(pdf_rows.len(), 161);
    assert_eq!(xlsx_rows.len(), 161);
    let (mut on_dr, mut on_cr, mut off_dr, mut off_cr) = (0i128, 0i128, 0i128, 0i128);
    for idx in 0..161 {
        assert_eq!(
            pdf_rows[idx], xlsx_rows[idx],
            "PDF/XLSX mismatch at row {idx}"
        );
        let r = &pdf_rows[idx];
        let src = &f12_rows[idx];
        assert_eq!(r.account_id, account_id((idx + 1) as u64));
        assert_eq!(r.account_id, src["accountId"].as_str().ok_or("accountId")?);
        assert_eq!(r.sort_key.as_deref(), src["sortKey"].as_str());
        assert_eq!(
            r.off_balance,
            src["offBalance"].as_bool().ok_or("offBalance")?
        );
        assert_eq!(r.currency, "RUB");
        let minor = |k: &str| -> Result<i128, Box<dyn std::error::Error>> {
            Ok(src[k]["minor"].as_str().ok_or(k)?.parse::<i128>()?)
        };
        assert_eq!(r.opening_dr, minor("openingDr")?);
        assert_eq!(r.opening_cr, minor("openingCr")?);
        assert_eq!(r.turnover_dr, minor("turnoverDr")?);
        assert_eq!(r.turnover_cr, minor("turnoverCr")?);
        assert_eq!(r.closing_dr, minor("closingDr")?);
        assert_eq!(r.closing_cr, minor("closingCr")?);
        if r.off_balance {
            off_dr += r.turnover_dr;
            off_cr += r.turnover_cr;
        } else {
            on_dr += r.turnover_dr;
            on_cr += r.turnover_cr;
        }
        if idx == 80 {
            assert_eq!(
                (
                    r.opening_dr,
                    r.opening_cr,
                    r.turnover_dr,
                    r.turnover_cr,
                    r.closing_dr,
                    r.closing_cr,
                    r.off_balance
                ),
                (0, 0, 34_050, 0, 34_050, 0, false)
            );
        }
        if idx == 160 {
            assert_eq!(
                (
                    r.opening_dr,
                    r.opening_cr,
                    r.turnover_dr,
                    r.turnover_cr,
                    r.closing_dr,
                    r.closing_cr,
                    r.off_balance
                ),
                (0, 0, 50, 0, 50, 0, true)
            );
        }
    }
    assert_eq!(on_dr, 79 * 100 + 34_050);
    assert_eq!(on_cr, on_dr);
    assert_eq!((off_dr, off_cr), (50, 0));
    Ok(())
}

async fn fetch_f12_baseline(
    state: &ApiState,
    pctx: &PipelineRequestContext,
) -> Result<(Vec<Value>, Value, Value), ProblemDetails> {
    let mut query = request(&pctx.parsed_body)?;
    let mut all = Vec::new();
    let mut totals;
    let mut off_totals;
    loop {
        let page = state
            .semantic_query
            .execute(&pctx.tenant_ctx, query.clone())
            .await?;
        totals = page.data["totals"].clone();
        off_totals = page.data["offBalanceTotals"].clone();
        if let Value::Array(rows) = page.data["rows"].clone() {
            all.extend(rows);
        }
        match page.next_cursor {
            Some(c) => query.cursor = Some(c),
            None => break,
        }
    }
    Ok((all, totals, off_totals))
}

#[tokio::test]
async fn osv_pdf_and_xlsx_exports_match_same_snapshot_161_rows()
-> Result<(), Box<dyn std::error::Error>> {
    let (state, pctx, host) = setup(Fault::None)?;
    let (f12_rows, f12_totals, f12_off_totals) = fetch_f12_baseline(&state, &pctx).await?;
    assert_eq!(f12_totals["turnoverDr"]["minor"], json!("41950"));
    assert_eq!(f12_totals["turnoverCr"]["minor"], json!("41950"));
    assert_eq!(f12_off_totals["turnoverDr"]["minor"], json!("50"));
    assert_eq!(f12_totals["turnoverDr"]["currency"], json!("RUB"));
    assert_eq!(f12_off_totals["turnoverDr"]["currency"], json!("RUB"));

    host.reset_calls();
    let (pdf_file, pdf_mime, pdf_pin) = produce(&state, &pctx, true).await?;
    assert_eq!((pdf_mime, pdf_pin.as_str()), ("application/pdf", "200"));
    assert_eq!(host.calls.load(Ordering::SeqCst), 3);
    let pdf_rows = parse_pdf_osv_rows(&read_all(pdf_file)?, "200", true)?;

    // Exact same org, role, ApiState, and pinned snapshot for XLSX.
    host.reset_calls();
    let (xlsx_file, xlsx_mime, xlsx_pin) = produce(&state, &pctx, false).await?;
    assert_eq!((xlsx_mime, xlsx_pin.as_str()), (XLSX, "200"));
    assert_eq!(host.calls.load(Ordering::SeqCst), 3);
    let xlsx_rows = parse_xlsx_osv_rows(&read_all(xlsx_file)?, true)?;

    assert_rows_match_f12_161(&pdf_rows, &xlsx_rows, &f12_rows)?;
    Ok(())
}

#[tokio::test]
async fn osv_legacy_v1_and_v2_parity_on_80_rows() -> Result<(), Box<dyn std::error::Error>> {
    let (state, v2_ctx, host) = setup_with_lines(lines_balanced_pairs(40, false), Fault::None)?;
    let mut v1_ctx = v2_ctx.clone();
    v1_ctx.parsed_body["filters"]
        .as_object_mut()
        .ok_or("filters")?
        .remove("pageVersion");

    for pdf in [true, false] {
        host.reset_calls();
        let (v1_file, _, v1_pin) = produce(&state, &v1_ctx, pdf).await?;
        assert_eq!(v1_pin, "200");
        assert_eq!(host.calls.load(Ordering::SeqCst), 1);

        host.reset_calls();
        let (v2_file, _, v2_pin) = produce(&state, &v2_ctx, pdf).await?;
        assert_eq!(v2_pin, "200");
        assert_eq!(host.calls.load(Ordering::SeqCst), 1);

        let v1_rows = if pdf {
            parse_pdf_osv_rows(&read_all(v1_file)?, "200", false)?
        } else {
            parse_xlsx_osv_rows(&read_all(v1_file)?, false)?
        };
        let v2_rows = if pdf {
            parse_pdf_osv_rows(&read_all(v2_file)?, "200", true)?
        } else {
            parse_xlsx_osv_rows(&read_all(v2_file)?, true)?
        };
        assert_eq!(v1_rows.len(), 80);
        assert_eq!(v2_rows.len(), 80);
        for (a, b) in v1_rows.iter().zip(v2_rows.iter()) {
            assert_eq!(a.account_id, b.account_id);
            assert_eq!(a.off_balance, b.off_balance);
            assert_eq!(a.currency, b.currency);
            assert_eq!(a.period, b.period);
            assert_eq!(
                (
                    a.opening_dr,
                    a.opening_cr,
                    a.turnover_dr,
                    a.turnover_cr,
                    a.closing_dr,
                    a.closing_cr
                ),
                (
                    b.opening_dr,
                    b.opening_cr,
                    b.turnover_dr,
                    b.turnover_cr,
                    b.closing_dr,
                    b.closing_cr
                )
            );
        }
    }
    Ok(())
}
