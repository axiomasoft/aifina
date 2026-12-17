//! Exercise report delivery through the public HTTP router.
#![forbid(unsafe_code)]
#[path = "support/journal_command.rs"]
mod journal_host;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_core::{
    ActorId, ActorKind, ProblemDetails, SessionId, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_testkit::journal_compaction_scenario::Check;
use axum::{body::Body, http::Request, response::Response};
use http_body_util::BodyExt;
use jwt_harness::router as build_router;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;
#[path = "report_delivery/custody.rs"]
mod custody;
#[path = "report_delivery/live.rs"]
mod live;
#[path = "report_delivery/placed.rs"]
mod placed;

use aifina_testkit::TestPg19;
use std::sync::OnceLock;
const DB: &str = "report_delivery";
static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();

#[tokio::test]
async fn durable_report_delivery() -> Check {
    if let Some(input) = std::env::var_os(live::CHILD) {
        return live::interrupt(input).await;
    }
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("report-delivery", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    live::verify_delivery(pg).await
}

#[derive(Default)]
struct Pages {
    count: AtomicUsize,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
    puts: AtomicUsize,
    retained: tokio::sync::Notify,
}

impl SemanticQuery for Pages {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(ctx.active_role_id, "chief_accountant");
            let mode = q.filters["mode"].as_str().ok_or_else(|| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", "fixture mode")
            })?;
            let call = self.count.fetch_add(1, Ordering::SeqCst);
            if mode == "pause" && call == 0 {
                self.entered.notify_one();
                self.resume.notified().await;
            }
            let start = q
                .cursor
                .as_ref()
                .map(|v| v.parse::<usize>())
                .transpose()
                .map_err(|_| {
                    ProblemDetails::from_code("aifina.validation.invalid_payload", "offset")
                })?
                .unwrap_or_default();
            if start > 0 {
                assert_eq!(q.filters["pinnedWatermark"], "250000");
                if mode == "denied" {
                    return Err(aifina_store_sqlite::adapters::reports::partial_error());
                }
            }
            let size = match mode {
                "large" => 250000,
                "segments" => 1501,
                _ => 4,
            };
            let end = (start + q.limit as usize).min(size);
            let rows = (start..end).map(|i| {
                let minor=match i{
                    0=>"-125",
                    255=>"999999999999999",
                    256=>"-999999999999999",
                    _=>"17",
                };
                let mut row=json!({"name":format!("=line-{i}"),"amount":{"minor":minor,"currency":"EUR"},"debitToken":"hidden"});
                if mode=="overflow"{row["amount"]["minor"]="1000000000000000".into();}
                if mode=="columns" && start>0{row["amount"]["currency"]="USD".into();}
                row
            }).collect::<Vec<_>>();
            Ok(QueryPage {
                data: json!({"pinnedWatermark":if mode=="drift" && start>0{"250001"}else{"250000"},"rows":rows}),
                next_cursor: if mode == "repeat" {
                    Some("000002".into())
                } else {
                    (end < size).then(|| format!("{end:06}"))
                },
            })
        })
    }
}

fn host(pages: Arc<Pages>) -> Check<(Arc<ApiState>, axum::Router)> {
    let mut state = state_for(aifina_core::OrgId::generate())?;
    state.custody = Arc::new(custody::Counted(state.custody.clone(), pages.clone()));
    state.semantic_query = pages;
    let state = Arc::new(state);
    Ok((state.clone(), crate::jwt_harness::router(state)))
}

fn state_for(org: aifina_core::OrgId) -> Check<ApiState> {
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    state.default_org_id = org;
    authorize(&state, ActorId::generate(), SessionId::generate())?;
    Ok(state)
}

fn authorize(state: &ApiState, actor_id: ActorId, session_id: SessionId) -> Check {
    state.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: "asn_report".into(),
            org_id: state.default_org_id.clone(),
            user_id: actor_id.to_string(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "report fixture".into(),
        },
        aifina_authz::SodGovernanceMode::SoloFasttrack,
    )?;
    crate::jwt_harness::on(state).reg(
        "reader",
        BearerSession {
            org_id: state.default_org_id.clone(),
            tenant_id: state.default_tenant_id.clone(),
            actor_id,
            actor_kind: ActorKind::Human,
            session_id,
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    Ok(())
}

async fn post(app: &axum::Router, mode: &str, range: Option<&str>) -> Result<Response, String> {
    let ext = if matches!(mode, "segments" | "single") {
        "pdf"
    } else {
        "xlsx"
    };
    let mut req = Request::post(format!("/api/v1/reports/export/{ext}"))
        .header("Authorization", "Bearer reader")
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", format!("report-delivery-{mode}"));
    if let Some(r) = range {
        req = req.header("Range", r);
    }
    let body = json!({"viewKey":"reports.card","limit":if matches!(mode,"large"|"segments"){256}else{2},"filters":{"mode":mode}});
    let bytes = canonicalize_jcs_bytes(&body).map_err(|e| e.to_string())?;
    let request = req.body(Body::from(bytes)).map_err(|e| e.to_string())?;
    app.clone()
        .oneshot(request)
        .await
        .map_err(|e| e.to_string())
}

async fn problem(r: Response, status: u16, code: &str) -> Check {
    assert_eq!(r.status(), status);
    let bytes = r.into_body().collect().await?.to_bytes();
    let v: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(v["code"], code, "{v}");
    assert_eq!(v["status"], status);
    let kind = match code {
        "aifina.analytics.invalid_report" => {
            "urn:axioma:problem:unknown:aifina:analytics:invalid_report"
        }
        "aifina.analytics.scope_partial_restricted" => {
            "urn:axioma:problem:unknown:aifina:analytics:scope_partial_restricted"
        }
        "aifina.idempotency.command_in_progress" => {
            "urn:axioma:problem:idempotency:command-in-progress"
        }
        "aifina.conflict.revision_mismatch" => "urn:axioma:problem:conflict:revision-mismatch",
        "aifina.auth.policy_epoch_stale" => "urn:axioma:problem:auth:policy-epoch-stale",
        _ => return Err("unexpected problem".into()),
    };
    assert_eq!(v["type"], kind);
    assert_eq!(canonicalize_jcs_bytes(&v)?, bytes);
    Ok(())
}

#[tokio::test]
async fn reject_broken_pages_before_delivery() -> Check {
    let (_, app) = host(Default::default())?;
    for mode in ["drift", "repeat", "columns", "overflow"] {
        problem(
            post(&app, mode, None).await?,
            422,
            "aifina.analytics.invalid_report",
        )
        .await?;
    }
    problem(
        post(&app, "denied", None).await?,
        403,
        "aifina.analytics.scope_partial_restricted",
    )
    .await
}

#[tokio::test]
async fn takeover_before_commit_and_lost_response_after_commit() -> Check {
    let pages = Arc::new(Pages::default());
    let (state, app) = host(pages.clone())?;
    state.set_clock_override_epoch_secs(Some(1_800_000_000));
    let stale = tokio::spawn({
        let app = app.clone();
        async move { post(&app, "pause", None).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), pages.entered.notified()).await?;
    problem(
        post(&app, "pause", None).await?,
        409,
        "aifina.idempotency.command_in_progress",
    )
    .await?;
    state.set_clock_override_epoch_secs(Some(1_800_000_031));
    let winner = post(&app, "pause", None).await?;
    assert_eq!(winner.status(), 200);
    let digest = winner.headers()["x-artifact-sha256"].clone();
    drop(winner);
    pages.resume.notify_one();
    problem(stale.await??, 409, "aifina.conflict.revision_mismatch").await?;
    let replay = post(&app, "pause", None).await?;
    assert_eq!(replay.headers()["x-idempotency-replayed"], "true");
    let full = replay.into_body().collect().await?.to_bytes();
    use sha2::Digest;
    assert_eq!(hex::encode(sha2::Sha256::digest(&full)), digest.to_str()?);
    let mut joined = Vec::new();
    for r in ["bytes=0-63", "bytes=64-"] {
        let part = post(&app, "pause", Some(r)).await?;
        assert_eq!(part.status(), 206);
        assert_eq!(part.headers()["x-pinned-watermark"], "250000");
        joined.extend_from_slice(&part.into_body().collect().await?.to_bytes());
    }
    assert_eq!(joined, full);
    assert_eq!(post(&app, "pause", Some("bytes=99-1")).await?.status(), 416);
    assert_eq!(pages.count.load(Ordering::SeqCst), 4);
    assert_eq!(pages.puts.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn cancelled_reader_can_retry() -> Check {
    let pages = Arc::new(Pages::default());
    let (state, app) = host(pages.clone())?;
    state.set_clock_override_epoch_secs(Some(1_800_000_000));
    let worker = tokio::spawn({
        let app = app.clone();
        async move { post(&app, "pause", None).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), pages.entered.notified()).await?;
    worker.abort();
    assert!(matches!(worker.await, Err(e) if e.is_cancelled()));
    state.set_clock_override_epoch_secs(Some(1_800_000_031));
    let retry = post(&app, "pause", None).await?;
    assert_eq!(retry.status(), 200);
    assert_eq!(retry.headers()["x-idempotency-replayed"], "false");
    Ok(())
}

fn validate_pdf(data: &[u8], expected: std::ops::Range<usize>) -> Check {
    assert!(data.starts_with(b"%PDF-"));
    if let Some(exe) = std::env::var_os("AIFINA_VERAPDF") {
        let file = tempfile::Builder::new().suffix(".pdf").tempfile()?;
        std::fs::write(file.path(), data)?;
        let text = std::process::Command::new("pdftotext")
            .arg(file.path())
            .arg("-")
            .output()?;
        assert!(text.status.success());
        let text = String::from_utf8(text.stdout)?;
        assert!(
            text.contains("Journal watermark: 250000"),
            "{}",
            &text[..text.len().min(160)]
        );
        let actual = text
            .split("=line-")
            .skip(1)
            .map(|s| {
                s.split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .parse::<usize>()
            })
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(actual, expected.collect::<Vec<_>>());
        let result = std::process::Command::new(exe)
            .args(["--flavour", "2u", "--format", "text"])
            .arg(file.path())
            .output()?;
        let out = String::from_utf8(result.stdout)?;
        assert!(
            result.status.success() && out.starts_with("PASS"),
            "{out} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        eprintln!("veraPDF 2u PASS {} bytes", data.len());
    }
    Ok(())
}
#[tokio::test]
async fn archival_documents() -> Check {
    use std::io::{Cursor, Read};
    let (_, app) = host(Default::default())?;
    for (mode, mime) in [
        ("single", "application/pdf"),
        ("segments", "application/zip"),
    ] {
        let r = post(&app, mode, None).await?;
        let (head, body) = r.into_parts();
        let data = body.collect().await?.to_bytes();
        assert_eq!(
            head.status,
            200,
            "{}",
            String::from_utf8_lossy(&data[..data.len().min(512)])
        );
        assert_eq!(head.headers["content-type"], mime);
        assert_eq!(head.headers["x-pinned-watermark"], "250000");
        if mode == "single" {
            validate_pdf(&data, 0..4)?;
            continue;
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(data))?;
        assert_eq!(archive.len(), 2);
        for (name, expected) in [
            ("report-00001.pdf", 0..1500),
            ("report-00002.pdf", 1500..1501),
        ] {
            let mut part = Vec::new();
            archive.by_name(name)?.read_to_end(&mut part)?;
            validate_pdf(&part, expected)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn producer_memory_and_chunk_replay() -> Check {
    use std::{io::Write, process::Command};
    const DEST: &str = "AIFINA_REPORT_PRODUCER_OUTPUT";
    let Some(path) = std::env::var_os(DEST) else {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("producer.xlsx");
        let status = Command::new(std::env::current_exe()?)
            .args(["--exact", "producer_memory_and_chunk_replay", "--nocapture"])
            .env(DEST, &path)
            .status()?;
        assert!(status.success());
        if let Some(output) = std::env::var_os("AIFINA_REPORT_READER_INPUT") {
            std::fs::copy(path, output)?;
        }
        return Ok(());
    };
    let rss = |field: &str| -> Check<u64> {
        Ok(std::fs::read_to_string("/proc/self/status")?
            .lines()
            .find_map(|s| s.strip_prefix(field))
            .ok_or("RSS")?
            .split_whitespace()
            .next()
            .ok_or("kB")?
            .parse()?)
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let pages = Arc::new(Pages::default());
            let (_, app) = host(pages.clone())?;
            let mut file = std::fs::File::create(&path)?;
            let baseline = rss("VmRSS:")?;
            let r = post(&app, "large", None).await?;
            if r.status() != 200 {
                return Err(
                    String::from_utf8_lossy(&r.into_body().collect().await?.to_bytes())
                        .into_owned()
                        .into(),
                );
            }
            let digest = r.headers()["x-artifact-sha256"].clone();
            let mut body = r.into_body();
            while let Some(frame) = body.frame().await {
                if let Ok(bytes) = frame?.into_data() {
                    file.write_all(&bytes)?;
                }
            }
            let peak = rss("VmHWM:")?;
            eprintln!(
                "250000 rows baseline={baseline} peak={peak} KiB growth={} KiB",
                peak.saturating_sub(baseline)
            );
            assert!(peak <= baseline + 32768);
            assert_eq!(pages.count.load(Ordering::SeqCst), 977);
            let full = std::fs::read(&path)?;
            assert!(full.len() > 1_048_600);
            use sha2::Digest;
            assert_eq!(hex::encode(sha2::Sha256::digest(&full)), digest.to_str()?);
            let mut joined = Vec::new();
            for range in ["bytes=0-1048569", "bytes=1048570-1048599", "bytes=1048600-"] {
                let r = post(&app, "large", Some(range)).await?;
                assert_eq!(r.status(), 206);
                assert_eq!(r.headers()["x-idempotency-replayed"], "true");
                joined.extend_from_slice(&r.into_body().collect().await?.to_bytes());
            }
            assert_eq!(joined.as_slice(), full);
            assert_eq!(
                pages.puts.load(Ordering::SeqCst),
                full.len().div_ceil(1_048_576)
            );
            let replay = post(&app, "large", None).await?;
            assert_eq!(replay.status(), 200);
            assert_eq!(replay.into_body().collect().await?.to_bytes(), full);
            assert_eq!(pages.count.load(Ordering::SeqCst), 977);
            Ok(())
        })
}

#[tokio::test]
async fn policy_change_during_fetch_stops_before_custody() -> Check {
    let pages = Arc::new(Pages::default());
    let (state, app) = host(pages.clone())?;
    let worker = tokio::spawn(async move { post(&app, "pause", None).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), pages.entered.notified()).await?;
    state.set_policy_epoch(&state.default_org_id, 2);
    pages.resume.notify_one();
    problem(worker.await??, 409, "aifina.auth.policy_epoch_stale").await?;
    assert_eq!(pages.puts.load(Ordering::SeqCst), 0);
    Ok(())
}
