//! One authorized keyset at a time, with backpressure from the disk writer.
use super::{invalid, request};
use crate::{middleware::PipelineRequestContext, router::ApiState};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryRequest;
use aifina_render::skd_pivot_xlsx::{render_report, write_report_pages};
use serde_json::Value;
use std::{collections::HashSet, fs::File, io::Write};
use tokio::sync::mpsc;

const PDF_ROWS: usize = 1500;
const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const OSV_BALANCE_FIELDS: [&str; 6] = [
    "openingDr",
    "openingCr",
    "turnoverDr",
    "turnoverCr",
    "closingDr",
    "closingCr",
];
type Artifact = (File, &'static str);

struct FetchedPage {
    pin: String,
    rows: Vec<Value>,
    next_cursor: Option<String>,
    total_rows: Option<u64>,
    totals: Option<Value>,
    off_balance_totals: Option<Value>,
}

#[derive(Default)]
struct OsvSums([i128; 6]);

impl OsvSums {
    fn add_row(&mut self, row: &Value) -> Result<(), ProblemDetails> {
        for (slot, field) in self.0.iter_mut().zip(OSV_BALANCE_FIELDS) {
            let minor = row[field]["minor"]
                .as_str()
                .ok_or_else(|| invalid(format!("missing {field}.minor in OSV row")))?
                .parse::<i128>()
                .map_err(|_| invalid(format!("invalid {field}.minor in OSV row")))?;
            *slot = slot
                .checked_add(minor)
                .ok_or_else(|| invalid("OSV export total overflow"))?;
        }
        Ok(())
    }

    fn matches(&self, expected: &Value, label: &str) -> Result<(), ProblemDetails> {
        for (sum, field) in self.0.iter().zip(OSV_BALANCE_FIELDS) {
            let got = expected[field]["minor"]
                .as_str()
                .ok_or_else(|| invalid(format!("missing {label}.{field}.minor")))?
                .parse::<i128>()
                .map_err(|_| invalid(format!("invalid {label}.{field}.minor")))?;
            if *sum != got {
                return Err(invalid(format!(
                    "{label}.{field} mismatch: summed {sum} != snapshot {got}"
                )));
            }
        }
        Ok(())
    }
}

struct OsvExportGuard {
    expected_total_rows: u64,
    expected_totals: Value,
    expected_off_totals: Value,
    seen_keys: HashSet<String>,
    on_balance: OsvSums,
    off_balance: OsvSums,
}

impl OsvExportGuard {
    fn start(page: &FetchedPage) -> Result<Self, ProblemDetails> {
        let total_rows = page
            .total_rows
            .ok_or_else(|| invalid("missing totalRows for paged OSV export"))?;
        let totals = page
            .totals
            .clone()
            .ok_or_else(|| invalid("missing totals for paged OSV export"))?;
        let off_totals = page
            .off_balance_totals
            .clone()
            .ok_or_else(|| invalid("missing offBalanceTotals for paged OSV export"))?;
        let mut guard = Self {
            expected_total_rows: total_rows,
            expected_totals: totals,
            expected_off_totals: off_totals,
            seen_keys: HashSet::new(),
            on_balance: OsvSums::default(),
            off_balance: OsvSums::default(),
        };
        guard.observe(page)?;
        Ok(guard)
    }

    fn observe(&mut self, page: &FetchedPage) -> Result<(), ProblemDetails> {
        if page.total_rows != Some(self.expected_total_rows) {
            return Err(invalid("OSV export totalRows changed across pages"));
        }
        if page.totals.as_ref() != Some(&self.expected_totals)
            || page.off_balance_totals.as_ref() != Some(&self.expected_off_totals)
        {
            return Err(invalid("OSV export snapshot totals changed across pages"));
        }
        for row in &page.rows {
            let key = row["sortKey"]
                .as_str()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| invalid("missing sortKey in paged OSV export"))?;
            if !self.seen_keys.insert(key.to_owned()) {
                return Err(invalid("duplicate row key in paged OSV export"));
            }
            if row["offBalance"].as_bool().unwrap_or(false) {
                self.off_balance.add_row(row)?;
            } else {
                self.on_balance.add_row(row)?;
            }
        }
        if (self.seen_keys.len() as u64) > self.expected_total_rows {
            return Err(invalid("OSV export row count exceeds snapshot totalRows"));
        }
        Ok(())
    }

    fn finish(&self) -> Result<(), ProblemDetails> {
        if self.seen_keys.len() as u64 != self.expected_total_rows {
            return Err(invalid(format!(
                "OSV export incomplete: got {} rows, expected {}",
                self.seen_keys.len(),
                self.expected_total_rows
            )));
        }
        self.on_balance.matches(&self.expected_totals, "totals")?;
        self.off_balance
            .matches(&self.expected_off_totals, "offBalanceTotals")
    }
}

fn render(
    title: &str,
    pin: &str,
    pdf: bool,
    first: Vec<Value>,
    mut rx: mpsc::Receiver<Vec<Value>>,
) -> Result<Artifact, ProblemDetails> {
    aifina_render::xlsx_writer::assert_disk_backed_tmpdir(&std::env::temp_dir())
        .map_err(invalid)?;
    let mut file = tempfile::tempfile().map_err(invalid)?;
    let pages = std::iter::from_fn(|| rx.blocking_recv());
    if !pdf {
        write_report_pages(title, first, pages, &mut file).map_err(invalid)?;
        return Ok((file, XLSX));
    }
    let mut rows = std::iter::once(first).chain(pages).flatten().peekable();
    let mut part = rows.by_ref().take(PDF_ROWS).collect::<Vec<_>>();
    if rows.peek().is_none() {
        let data = render_report(title, pin, &part, true).map_err(invalid)?;
        file.write_all(&data).map_err(invalid)?;
        return Ok((file, "application/pdf"));
    }
    let mut zip = zip::ZipWriter::new(&mut file);
    for index in 1usize.. {
        let data = render_report(title, pin, &part, true).map_err(invalid)?;
        zip.start_file(
            format!("report-{index:05}.pdf"),
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .map_err(invalid)?;
        zip.write_all(&data).map_err(invalid)?;
        part.clear();
        part.extend(rows.by_ref().take(PDF_ROWS));
        if part.is_empty() {
            break;
        }
    }
    zip.finish().map_err(invalid)?;
    Ok((file, "application/zip"))
}

fn scope(state: &ApiState, ctx: &TenantCtx) -> Result<TenantCtx, ProblemDetails> {
    if ctx.policy_epoch != state.current_policy_epoch(&ctx.org_id) {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            "Report policy changed",
        ));
    }
    if ctx.staff_epoch < state.current_staff_epoch(&ctx.actor_id) {
        return Err(ProblemDetails::from_code(
            "aifina.auth.partner_staff_revoked",
            "Report access revoked",
        ));
    }
    crate::authz_queries::report_context(
        &state.authz,
        ctx,
        crate::middleware::current_epoch_secs(state),
    )
}

async fn fetch(
    state: &ApiState,
    ctx: &TenantCtx,
    q: &QueryRequest,
) -> Result<FetchedPage, ProblemDetails> {
    let mut page = state.semantic_query.execute(ctx, q.clone()).await?;
    let pin = page.data["pinnedWatermark"]
        .as_str()
        .ok_or_else(|| invalid("missing watermark"))?
        .to_owned();
    if q.filters["pinnedWatermark"]
        .as_str()
        .is_some_and(|expected| expected != pin)
    {
        return Err(invalid("report watermark changed"));
    }
    let total_rows = page.data.get("totalRows").and_then(Value::as_u64);
    let totals = page.data.get("totals").cloned();
    let off_balance_totals = page.data.get("offBalanceTotals").cloned();
    let Value::Array(rows) = page.data["rows"].take() else {
        return Err(invalid("missing rows"));
    };
    if rows.len() > q.limit as usize
        || page.next_cursor.as_ref().is_some_and(|next| {
            rows.is_empty() || next.is_empty() || q.cursor.as_ref().is_some_and(|old| next <= old)
        })
    {
        return Err(invalid("invalid report continuation"));
    }
    Ok(FetchedPage {
        pin,
        rows,
        next_cursor: page.next_cursor,
        total_rows,
        totals,
        off_balance_totals,
    })
}

async fn abort_writer(
    tx: mpsc::Sender<Vec<Value>>,
    writer: tokio::task::JoinHandle<Result<(Artifact, String), ProblemDetails>>,
    err: ProblemDetails,
) -> ProblemDetails {
    drop(tx);
    let _ = writer.await;
    err
}

pub(super) async fn produce(
    s: &ApiState,
    c: &PipelineRequestContext,
    pdf: bool,
) -> Result<(File, &'static str, String), ProblemDetails> {
    let title = c.parsed_body["sheetTitle"]
        .as_str()
        .unwrap_or("Report")
        .to_owned();
    let (tx, rx) = mpsc::channel(1);
    if c.parsed_body.get("viewKey").is_none() && !pdf {
        drop(tx);
        let (file, mime) =
            tokio::task::spawn_blocking(move || render(&title, "0", false, Vec::new(), rx))
                .await
                .map_err(invalid)??;
        return Ok((file, mime, "0".into()));
    }
    let mut query = request(&c.parsed_body)?;
    if query.view_key == "reports.card" && query.limit <= 5000 {
        query.limit = query.limit.min(256);
    }
    let osv_v2 = query.view_key == "reports.osv"
        && query.filters.get("pageVersion").and_then(Value::as_str) == Some("v2");
    let initial = scope(s, &c.tenant_ctx)?;
    let check = || {
        if scope(s, &c.tenant_ctx)? != initial {
            return Err(aifina_analytics::adapters::reports::partial_error());
        }
        Ok(())
    };
    let first_page = fetch(s, &initial, &query).await?;
    let mut osv_guard = if osv_v2 {
        Some(OsvExportGuard::start(&first_page)?)
    } else {
        None
    };
    let pin = first_page.pin;
    let first = first_page.rows;
    let mut next = first_page.next_cursor;
    if next.is_some() {
        query
            .filters
            .as_object_mut()
            .ok_or_else(|| invalid("missing filters"))?
            .insert("pinnedWatermark".into(), Value::String(pin.clone()));
    }
    let writer = tokio::task::spawn_blocking(move || {
        render(&title, &pin, pdf, first, rx).map(|artifact| (artifact, pin))
    });
    while let Some(cursor) = next {
        if let Err(err) = check() {
            return Err(abort_writer(tx, writer, err).await);
        }
        query.cursor = Some(cursor);
        let page = match fetch(s, &initial, &query).await {
            Ok(p) => p,
            Err(err) => return Err(abort_writer(tx, writer, err).await),
        };
        if let Some(guard) = osv_guard.as_mut()
            && let Err(err) = guard.observe(&page)
        {
            return Err(abort_writer(tx, writer, err).await);
        }
        if tx.send(page.rows).await.is_err() {
            break;
        }
        next = page.next_cursor;
    }
    if let Some(guard) = osv_guard.as_ref()
        && let Err(err) = guard.finish()
    {
        return Err(abort_writer(tx, writer, err).await);
    }
    drop(tx);
    let ((file, mime), pin) = writer.await.map_err(invalid)??;
    check()?;
    Ok((file, mime, pin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApiConfig;
    use aifina_analytics::adapters::reports::{Report, evaluate};
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
    use aifina_ports::{BoxFuture, QueryPage, SemanticQuery};
    use calamine::{Reader, Xlsx};
    use serde_json::json;
    use std::{
        io::{Cursor, Read, Seek, SeekFrom},
        process::Command,
        sync::{
            Arc, OnceLock,
            atomic::{AtomicUsize, Ordering},
        },
    };

    fn account_id(n: u64) -> String {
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

    fn lines_161() -> Vec<String> {
        let mut out = Vec::new();
        let (mut seq, mut lid) = (1u64, 1u64);
        let mut i = 0usize;
        while i < 160 {
            let amt = if i == 80 || i + 1 == 80 { 34_050 } else { 100 };
            let (dr, cr) = if i + 1 == 80 {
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
        out
    }

    #[derive(Clone, Copy)]
    enum Fault {
        None,
        RevokeOnSecondPage,
        DropRowOnSecondPage,
        DuplicateRowOnSecondPage,
        DriftTotalsOnSecondPage,
    }

    struct OsvHost {
        state: Arc<OnceLock<Arc<ApiState>>>,
        raw: Vec<String>,
        calls: AtomicUsize,
        fault: Fault,
    }

    impl SemanticQuery for OsvHost {
        fn execute<'a>(
            &'a self,
            ctx: &'a TenantCtx,
            q: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                if n == 1 && matches!(self.fault, Fault::RevokeOnSecondPage) {
                    if let Some(s) = self.state.get() {
                        s.set_policy_epoch(&ctx.org_id, ctx.policy_epoch + 1);
                    }
                    return Err(aifina_analytics::adapters::reports::partial_error());
                }
                let report = Report::compile(ctx, q)?;
                let mut page = evaluate(ctx, &report, 200, self.raw.clone(), Vec::new())?;
                if n == 1 {
                    match self.fault {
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
                        _ => {}
                    }
                }
                Ok(page)
            })
        }
    }

    fn setup(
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
            raw: lines_161(),
            calls: AtomicUsize::new(0),
            fault,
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

    fn read_all(mut file: File) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    #[tokio::test]
    async fn osv_pdf_and_xlsx_exports_match_across_161_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let (state, pctx, host) = setup(Fault::None)?;
        let (pdf_file, pdf_mime, pdf_pin) = produce(&state, &pctx, true).await?;
        assert_eq!(pdf_mime, "application/pdf");
        assert_eq!(pdf_pin, "200");
        assert_eq!(host.calls.load(Ordering::SeqCst), 3);
        let pdf_bytes = read_all(pdf_file)?;
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        // Extract text from real PDF artifact via pdftotext.
        let tmp_pdf = tempfile::NamedTempFile::new()?;
        std::fs::write(tmp_pdf.path(), &pdf_bytes)?;
        let output = Command::new("pdftotext")
            .args([tmp_pdf.path().to_str().ok_or("path")?, "-"])
            .output()?;
        assert!(output.status.success(), "pdftotext failed");
        let pdf_text = String::from_utf8(output.stdout)?;
        // Strip whitespace newlines inside wrapped sortKeys/values only for substring checks.
        let pdf_compact: String = pdf_text.chars().filter(|c| !c.is_whitespace()).collect();

        // Generate XLSX from the exact same snapshot.
        let (state_x, pctx_x, host_x) = setup(Fault::None)?;
        let (xlsx_file, xlsx_mime, xlsx_pin) = produce(&state_x, &pctx_x, false).await?;
        assert_eq!(xlsx_mime, XLSX);
        assert_eq!(xlsx_pin, "200");
        assert_eq!(host_x.calls.load(Ordering::SeqCst), 3);
        let xlsx_bytes = read_all(xlsx_file)?;
        assert!(xlsx_bytes.starts_with(b"PK"));

        // Independently parse XLSX via calamine and compare all 161 rows against PDF text.
        let mut book = Xlsx::new(Cursor::new(xlsx_bytes))?;
        let sheet = book.worksheet_range("OSV")?;
        let headers: Vec<String> = sheet
            .rows()
            .next()
            .ok_or("missing header row")?
            .iter()
            .map(ToString::to_string)
            .collect();
        let col = |name: &str| {
            headers
                .iter()
                .position(|h| h == name)
                .ok_or_else(|| format!("missing column {name}"))
        };
        let acc_col = col("accountId")?;
        let sort_col = col("sortKey")?;
        let t_dr_col = col("turnoverDr (RUB)")?;
        let t_cr_col = col("turnoverCr (RUB)")?;
        let c_dr_col = col("closingDr (RUB)")?;
        let off_col = col("offBalance")?;

        let data_rows: Vec<_> = sheet.rows().skip(1).collect();
        assert_eq!(data_rows.len(), 161);
        let mut on_dr_minor = 0i128;
        let mut on_cr_minor = 0i128;
        let mut off_dr_minor = 0i128;
        for (idx, row) in data_rows.iter().enumerate() {
            let acc = row[acc_col].to_string();
            let sort = row[sort_col].to_string();
            assert_eq!(acc, account_id((idx + 1) as u64));
            assert!(pdf_compact.contains(&acc), "PDF missing account {acc}");
            assert!(pdf_compact.contains(&sort), "PDF missing sortKey {sort}");
            let parse_minor = |cell: &calamine::Data| -> Result<i128, Box<dyn std::error::Error>> {
                let s = cell.to_string();
                let (whole, frac) = s.split_once('.').unwrap_or((&s, "0"));
                let sign = if whole.starts_with('-') {
                    -1i128
                } else {
                    1i128
                };
                let w: i128 = whole.trim_start_matches('-').parse()?;
                let f_str = format!("{frac:0<2}");
                let f: i128 = f_str[..2].parse()?;
                Ok(sign * (w * 100 + f))
            };
            let t_dr = parse_minor(&row[t_dr_col])?;
            let t_cr = parse_minor(&row[t_cr_col])?;
            if row[off_col] == "true" {
                off_dr_minor += t_dr;
            } else {
                on_dr_minor += t_dr;
                on_cr_minor += t_cr;
            }
            if idx == 80 {
                assert_eq!(t_dr, 34_050);
                assert_eq!(parse_minor(&row[c_dr_col])?, 34_050);
                assert!(pdf_compact.contains("340.50"));
            }
            if idx == 160 {
                assert_eq!(t_dr, 50);
                assert_eq!(row[off_col].to_string(), "true");
                assert!(pdf_compact.contains("0.50"));
            }
        }
        assert_eq!(on_dr_minor, on_cr_minor);
        assert_eq!(on_dr_minor, 79 * 100 + 34_050);
        assert_eq!(off_dr_minor, 50);
        Ok(())
    }

    #[tokio::test]
    async fn osv_export_aborts_on_revocation_tamper_and_legacy_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        // Legacy v1 with limit 80 for 161 rows fails without producing a truncated file.
        let (state, mut legacy_ctx, _) = setup(Fault::None)?;
        legacy_ctx.parsed_body["filters"]
            .as_object_mut()
            .ok_or("filters")?
            .remove("pageVersion");
        for pdf in [true, false] {
            let err = produce(&state, &legacy_ctx, pdf)
                .await
                .expect_err("legacy v1 must reject 161 rows at limit 80");
            assert_eq!(err.status, 422);
            assert!(err.detail.contains("pageVersion \"v2\""));
        }

        // Revocation, dropped row, duplicate row, and totals drift on page 2 all abort both PDF & XLSX.
        for fault in [
            Fault::RevokeOnSecondPage,
            Fault::DropRowOnSecondPage,
            Fault::DuplicateRowOnSecondPage,
            Fault::DriftTotalsOnSecondPage,
        ] {
            for pdf in [true, false] {
                let (state, pctx, _) = setup(fault)?;
                let err = produce(&state, &pctx, pdf)
                    .await
                    .expect_err("expected export abort");
                if matches!(fault, Fault::RevokeOnSecondPage) {
                    assert_eq!(err.code, "aifina.analytics.scope_partial_restricted");
                } else {
                    assert_eq!(err.status, 422);
                }
            }
        }
        // Retry with policy epoch bumped between page 1 and page 2 caught by `check()`,
        // then succeed in full when re-run with the refreshed epoch.
        let (state, mut pctx, _) = setup(Fault::None)?;
        let before_epoch = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
        state.set_policy_epoch(&pctx.tenant_ctx.org_id, before_epoch + 1);
        let stale = produce(&state, &pctx, true)
            .await
            .expect_err("stale policy epoch must abort");
        assert_eq!(stale.code, "aifina.auth.policy_epoch_stale");
        pctx.tenant_ctx.policy_epoch = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
        assert!(pctx.tenant_ctx.policy_epoch > before_epoch);
        let (_, mime, pin) = produce(&state, &pctx, true).await?;
        assert_eq!((mime, pin.as_str()), ("application/pdf", "200"));
        Ok(())
    }
}
