//! One authorized keyset at a time, with backpressure from the disk writer.
use super::{invalid, request};
use crate::{middleware::PipelineRequestContext, router::ApiState};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryRequest;
use aifina_render::skd_pivot_xlsx::{render_report, write_report_pages};
use serde_json::Value;
use std::{fs::File, io::Write};
use tokio::sync::mpsc;

const PDF_ROWS: usize = 1500;
const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
type Artifact = (File, &'static str);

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
) -> Result<(String, Vec<Value>, Option<String>), ProblemDetails> {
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
    Ok((pin, rows, page.next_cursor))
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
    let initial = scope(s, &c.tenant_ctx)?;
    let check = || {
        if scope(s, &c.tenant_ctx)? != initial {
            return Err(aifina_store_sqlite::adapters::reports::partial_error());
        }
        Ok(())
    };
    let (pin, first, mut next) = fetch(s, &initial, &query).await?;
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
        check()?;
        query.cursor = Some(cursor);
        let (_, rows, following) = fetch(s, &initial, &query).await?;
        if tx.send(rows).await.is_err() {
            break;
        }
        next = following;
    }
    drop(tx);
    let ((file, mime), pin) = writer.await.map_err(invalid)??;
    check()?;
    Ok((file, mime, pin))
}
