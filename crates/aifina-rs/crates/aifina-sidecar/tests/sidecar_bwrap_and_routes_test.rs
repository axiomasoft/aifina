//! End-to-end tests for Linux `bwrap` (`--unshare-net` + `--tmpfs /run`) isolation,
//! real isolated worker parsing for `.xlsx`/`.afmig`/XML (B1), fail-closed preflight gate,
//! TCP loopback + mandatory Bearer auth (M1), safe UDS socket startup (M17), HTTP/2 over UDS
//! + streaming XLSX + raw binary upload (M12), KillSwitch wiring (M3), and `CatchPanicLayer` (255).

use std::ffi::OsString;
use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use aifina_sidecar::{
    AIFINA_FRAMED_BINARY_CONTENT_TYPE, AIFINA_SANDBOX_MODE_HEADER, AIFINA_STATUS_HEADER,
    AIFINA_XLSX_FRAMED_STREAM_CONTENT_TYPE, BWRAP_MANDATORY_ARGS, SandboxBindMount, SandboxOsKind,
    SidecarState, StartupPreflightReport, assert_bwrap_argv_hardened, build_bwrap_argv,
    build_macos_sandbox_exec_profile, build_router, build_router_with_routes, build_sandbox_matrix,
    run_in_bwrap, serve_tcp, stage_worker_input_file_in, verify_preflight_probe_output,
    write_exclusive_private_file,
};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use sha2::{Digest, Sha256};
use tower::ServiceExt;

fn sidecar_worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_aifina-sidecar"))
}

fn build_valid_test_afmig() -> Vec<u8> {
    let jsonl = b"{\"account\":\"51\",\"debit_minor\":500000}\n{\"account\":\"60.01\",\"credit_minor\":500000}\n";
    let sha_hex = hex::encode(Sha256::digest(jsonl));
    let manifest = serde_json::json!({
        "package_format": "afmig/1",
        "schema_version": "1.0.0",
        "files": [
            {
                "archive_path": "data/01_osv.jsonl",
                "row_count": 2,
                "sha256": sha_hex,
                "uncompressed_bytes": jsonl.len()
            }
        ]
    });
    let mut zip_buf = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut zip_buf);
        let opts = zip::write::SimpleFileOptions::default();
        let _ = zw.start_file("manifest.json", opts);
        let _ = zw.write_all(manifest.to_string().as_bytes());
        let _ = zw.start_file("data/01_osv.jsonl", opts);
        let _ = zw.write_all(jsonl);
        let _ = zw.finish();
    }
    zip_buf.into_inner()
}

#[test]
fn bwrap_argv_enforces_unshare_net_and_tmpfs_run_and_rejects_omissions() -> Result<(), String> {
    let argv = build_bwrap_argv(&[], Path::new("/usr/bin/true"), &[]).map_err(|e| e.to_string())?;
    let strs: Vec<String> = argv
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

    for required in BWRAP_MANDATORY_ARGS {
        assert!(
            strs.iter().any(|a| a == required),
            "missing required arg {required}"
        );
    }
    assert!(strs.iter().any(|a| a == "--unshare-net"));
    assert!(strs.windows(2).any(|w| w[0] == "--tmpfs" && w[1] == "/run"));

    let without_tmpfs_run: Vec<OsString> = vec![
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-all".into(),
        "--unshare-net".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--tmpfs".into(),
        "/tmp".into(),
    ];
    assert!(assert_bwrap_argv_hardened(&without_tmpfs_run).is_err());

    let without_unshare_net: Vec<OsString> = vec![
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-all".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--tmpfs".into(),
        "/run".into(),
    ];
    assert!(assert_bwrap_argv_hardened(&without_unshare_net).is_err());

    let bad_bind = build_bwrap_argv(
        &[SandboxBindMount {
            host_path: std::env::temp_dir(),
            sandbox_path: "/run/host-leak".to_owned(),
            read_only: true,
        }],
        Path::new("/usr/bin/true"),
        &[],
    );
    assert!(bad_bind.is_err());

    let sbpl = build_macos_sandbox_exec_profile("/tmp/aifina-input");
    assert!(sbpl.contains("(deny default)"));
    assert!(sbpl.contains("(deny network*)"));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn real_bwrap_hides_host_run_sockets_and_unshares_network() -> Result<(), String> {
    use std::fs;
    use std::os::unix::net::UnixListener;

    let host_fake_run =
        std::env::temp_dir().join(format!("aifina_host_run_{}", std::process::id()));
    let _ = fs::remove_dir_all(&host_fake_run);
    fs::create_dir_all(&host_fake_run).map_err(|e| e.to_string())?;
    let fake_sock_path = host_fake_run.join("docker.sock");
    let _listener = UnixListener::bind(&fake_sock_path).map_err(|e| e.to_string())?;
    assert!(fake_sock_path.exists());

    let ls_run = run_in_bwrap(
        &[],
        Path::new("/usr/bin/ls"),
        &[OsString::from("-A"), OsString::from("/run")],
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(ls_run.exit_code, Some(0));
    assert!(
        String::from_utf8_lossy(&ls_run.stdout).trim().is_empty(),
        "expected empty /run tmpfs inside bwrap, got: {}",
        String::from_utf8_lossy(&ls_run.stdout)
    );

    let stat_sock = run_in_bwrap(
        &[],
        Path::new("/usr/bin/test"),
        &[
            OsString::from("!"),
            OsString::from("-e"),
            fake_sock_path.as_os_str().to_os_string(),
        ],
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(stat_sock.exit_code, Some(0));

    let host_tcp = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let host_port = host_tcp.local_addr().map_err(|e| e.to_string())?.port();
    let probe_cmd = format!(
        "test ! -e /run/docker.sock && if (exec 3<>/dev/tcp/127.0.0.1/{host_port}); then exit 1; else exit 0; fi"
    );
    let net_check = run_in_bwrap(
        &[],
        Path::new("/usr/bin/bash"),
        &[OsString::from("-c"), OsString::from(probe_cmd)],
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(net_check.exit_code, Some(0));

    let _ = fs::remove_dir_all(&host_fake_run);
    Ok(())
}

#[tokio::test]
async fn tcp_bind_rejects_non_loopback_and_missing_auth_token_m1() -> Result<(), String> {
    let wb = Some(sidecar_worker_bin());
    // 1. Non-loopback IP (0.0.0.0) MUST be rejected even with a token!
    let non_loopback: SocketAddr = "0.0.0.0:0"
        .parse()
        .map_err(|e: std::net::AddrParseError| e.to_string())?;
    let state_with_tok =
        SidecarState::new_with_worker_bin(Some("strong-secret".to_owned()), wb.clone());
    let err1 = serve_tcp(non_loopback, state_with_tok)
        .await
        .err()
        .ok_or_else(|| "non-loopback TCP bind MUST fail".to_owned())?;
    assert_eq!(err1.kind(), std::io::ErrorKind::PermissionDenied);

    // 2. Loopback TCP without Bearer token MUST be rejected!
    let loopback: SocketAddr = "127.0.0.1:0"
        .parse()
        .map_err(|e: std::net::AddrParseError| e.to_string())?;
    let state_no_tok = SidecarState::new_with_worker_bin(None, wb.clone());
    let err2 = serve_tcp(loopback, state_no_tok)
        .await
        .err()
        .ok_or_else(|| "TCP bind without auth token MUST fail".to_owned())?;
    assert_eq!(err2.kind(), std::io::ErrorKind::PermissionDenied);

    // 3. Blank whitespace Bearer token MUST be rejected!
    let state_blank_tok = SidecarState::new_with_worker_bin(Some("   ".to_owned()), wb);
    let err3 = serve_tcp(loopback, state_blank_tok)
        .await
        .err()
        .ok_or_else(|| "TCP bind with blank auth token MUST fail".to_owned())?;
    assert_eq!(err3.kind(), std::io::ErrorKind::PermissionDenied);
    Ok(())
}

#[cfg(unix)]
#[test]
fn uds_prepare_refuses_regular_files_and_active_sockets_but_cleans_stale_sockets_m17()
-> Result<(), String> {
    use std::fs;
    use std::os::unix::net::UnixListener;

    let dir = std::env::temp_dir().join(format!("aifina_uds_m17_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // 1. Negative: existing regular file MUST NOT be deleted!
    let regular_file = dir.join("important.dat");
    fs::write(&regular_file, b"do-not-delete").map_err(|e| e.to_string())?;
    let reg_err = aifina_sidecar::prepare_uds_socket_path(&regular_file)
        .err()
        .ok_or_else(|| "regular file MUST NOT be removed by serve_uds".to_owned())?;
    assert_eq!(reg_err.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read(&regular_file).map_err(|e| e.to_string())?,
        b"do-not-delete"
    );

    // 2. Negative: live active UnixListener socket MUST NOT be unlinked!
    let live_sock = dir.join("live.sock");
    let _active = UnixListener::bind(&live_sock).map_err(|e| e.to_string())?;
    let active_err = aifina_sidecar::prepare_uds_socket_path(&live_sock)
        .err()
        .ok_or_else(|| "active listening socket MUST NOT be unlinked".to_owned())?;
    assert_eq!(active_err.kind(), std::io::ErrorKind::AddrInUse);
    assert!(live_sock.exists());

    // 3. Positive: stale socket (listener dropped) IS safely removed!
    let stale_sock = dir.join("stale.sock");
    {
        let _tmp_listener = UnixListener::bind(&stale_sock).map_err(|e| e.to_string())?;
    }
    assert!(stale_sock.exists());
    aifina_sidecar::prepare_uds_socket_path(&stale_sock).map_err(|e| e.to_string())?;
    assert!(!stale_sock.exists());

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn failed_preflight_blocks_all_compute_routes_fail_closed_b1() -> Result<(), String> {
    let failed_preflight = StartupPreflightReport {
        ready: false,
        wasm_sandbox_ok: true,
        bwrap_probe_ok: false,
        native_worker_probe_ok: false,
        active_parser_sandbox_mode: "unavailable".to_owned(),
        diagnostic: "simulated bwrap failure".to_owned(),
        sandbox_matrix: build_sandbox_matrix(false),
    };
    let state = SidecarState::with_preflight(None, failed_preflight, Some(sidecar_worker_bin()));
    let app = build_router(state);

    // /readyz reports 503
    let ready_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/readyz")
                .body(Body::empty())
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ready_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Compute routes (/v1/xml/unpack-1c, /v1/xml/parse-calamine, /v1/xml/validate-xsd) MUST fail closed with 503!
    for uri in [
        "/v1/xml/unpack-1c",
        "/v1/xml/parse-calamine",
        "/v1/xml/validate-xsd",
        "/v1/wasm/run-hook",
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .map_err(|e| e.to_string())?,
            )
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "route {uri} MUST fail closed with 503 when preflight.ready == false"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sidecar_bwrap_worker_isolation_streaming_xlsx_kill_switch_and_catch_panic()
-> Result<(), String> {
    let state = SidecarState::new_with_worker_bin(None, Some(sidecar_worker_bin()));
    assert!(
        state.preflight.ready,
        "preflight must pass on Linux with bwrap: {}",
        state.preflight.diagnostic
    );
    let ks = state.kill_switch();

    let extra = axum::Router::new().route(
        "/__test_panic",
        get(|| async move {
            std::panic::resume_unwind(Box::new("simulated sidecar handler panic"));
            #[allow(unreachable_code)]
            StatusCode::OK
        }),
    );
    let app = build_router_with_routes(state, extra);

    // 1. B1 + M11 + M12: Raw binary `.afmig` upload to `/v1/xml/unpack-1c` executes inside bwrap worker
    //    and returns normalized JSON ARRAY of records!
    let afmig = build_valid_test_afmig();
    let meta_b64 = BASE64_STANDARD.encode(br#"{"format":"afmig","max_expansion_ratio":50}"#);
    let unpack_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/xml/unpack-1c")
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header("x-aifina-meta-jcs-b64", meta_b64)
                .body(Body::from(afmig))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(unpack_resp.status(), StatusCode::OK);
    #[cfg(target_os = "linux")]
    assert_eq!(
        unpack_resp
            .headers()
            .get(AIFINA_SANDBOX_MODE_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("linux-bwrap")
    );
    let unpack_bytes = axum::body::to_bytes(unpack_resp.into_body(), 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let unpack_json: serde_json::Value =
        serde_json::from_slice(&unpack_bytes).map_err(|e| e.to_string())?;
    assert_eq!(unpack_json["record_count"], serde_json::json!(2));
    let recs: serde_json::Value =
        serde_json::from_str(unpack_json["records_jcs"].as_str().unwrap_or(""))
            .map_err(|e| e.to_string())?;
    assert!(recs.as_array().is_some_and(|a| a.len() == 2));

    // 2. M12: True streaming NDJSON -> ZIP64 XLSX via `POST /v1/render/xlsx-stream`
    //    followed by isolated bwrap `POST /v1/xml/parse-calamine`!
    let spec_b64 = BASE64_STANDARD
        .encode(br#"{"headers":["Account","Debit"],"sheet_name":"OSV","with_subtotal_row":true}"#);
    let ndjson = "{\"cells\":[{\"type\":\"text\",\"value\":\"51\"},{\"type\":\"money_minor\",\"minor\":100050}]}\n";
    let xlsx_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/render/xlsx-stream")
                .header(header::CONTENT_TYPE, "application/x-ndjson")
                .header("x-aifina-meta-jcs-b64", spec_b64)
                .body(Body::from(ndjson))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(xlsx_resp.status(), StatusCode::OK);
    let xlsx_bytes = axum::body::to_bytes(xlsx_resp.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    assert!(xlsx_bytes.starts_with(b"PK\x03\x04"));

    let cal_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/xml/parse-calamine")
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(xlsx_bytes))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(cal_resp.status(), StatusCode::OK);
    #[cfg(target_os = "linux")]
    assert_eq!(
        cal_resp
            .headers()
            .get(AIFINA_SANDBOX_MODE_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("linux-bwrap")
    );
    let cal_body = axum::body::to_bytes(cal_resp.into_body(), 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let cal_json: serde_json::Value =
        serde_json::from_slice(&cal_body).map_err(|e| e.to_string())?;
    assert!(
        cal_json["rows_ndjson"]
            .as_str()
            .is_some_and(|s| s.contains("51"))
    );

    // 3. M3: Sidecar KillSwitch interrupts `/v1/wasm/run-hook` -> HTTP 503 + status 52 + INFRA_RETRYABLE!
    ks.trigger();
    let wasm_req = serde_json::json!({
        "entrypoint_name": "contribute_posting",
        "input_jcs": "{}",
        "wasm_bytes_hex": "0061736d010000000105016000017f0302010007160112636f6e747269627574655f706f7374696e6700000a06010400412a0b"
    });
    let ks_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/wasm/run-hook")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(wasm_req.to_string()))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    ks.reset();
    assert_eq!(ks_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        ks_resp
            .headers()
            .get(AIFINA_STATUS_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("52")
    );

    // 4. CatchPanicLayer intercepts panics -> HTTP 500 + status 255!
    let panic_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/__test_panic")
                .body(Body::empty())
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(panic_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        panic_resp
            .headers()
            .get(AIFINA_STATUS_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("255")
    );

    // 5. Bearer auth enforcement (M1)
    let authed_app = build_router(SidecarState::new_with_worker_bin(
        Some("secret-token".to_owned()),
        Some(sidecar_worker_bin()),
    ));
    let unauth_resp = authed_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/xml/validate-xsd")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    let wrong_tok_resp = authed_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/xml/validate-xsd")
                .header(header::AUTHORIZATION, "Bearer wrong-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(wrong_tok_resp.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn real_http2_h2c_over_unix_domain_socket_m12() -> Result<(), String> {
    use http_body_util::{BodyExt, Empty};
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use tokio::net::{UnixListener, UnixStream};

    let sock_dir = std::env::temp_dir().join(format!("aifina_h2_uds_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sock_dir);
    std::fs::create_dir_all(&sock_dir).map_err(|e| e.to_string())?;
    let sock_path = sock_dir.join("h2_sidecar.sock");

    let state = SidecarState::new_with_worker_bin(None, Some(sidecar_worker_bin()));
    let listener = UnixListener::bind(&sock_path).map_err(|e| e.to_string())?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(state)).await;
    });

    // Connect using HTTP/2 (h2c prior knowledge) directly over Unix Domain Socket!
    let stream = UnixStream::connect(&sock_path)
        .await
        .map_err(|e| e.to_string())?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), io)
        .await
        .map_err(|e| e.to_string())?;
    let conn_task = tokio::spawn(async move {
        let _ = conn.await;
    });

    let req = hyper::Request::builder()
        .uri("http://localhost/readyz")
        .version(hyper::Version::HTTP_2)
        .body(Empty::<axum::body::Bytes>::new())
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    assert_eq!(resp.version(), hyper::Version::HTTP_2);
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).map_err(|e| e.to_string())?;
    assert_eq!(json["ready"], serde_json::Value::Bool(true));

    drop(sender);
    conn_task.abort();
    server.abort();
    let _ = std::fs::remove_dir_all(&sock_dir);
    Ok(())
}

#[test]
fn windows_sandbox_fails_closed_and_probe_verification_rejects_unparsed_exit_zero_b1()
-> Result<(), String> {
    // 1. Sandbox matrix honestly reports Windows native worker as fail-closed unimplemented.
    let matrix = build_sandbox_matrix(true);
    assert!(!matrix.windows_native_worker.implemented);
    assert_eq!(
        matrix.windows_native_worker.enforcement_status,
        "fail_closed_unimplemented"
    );

    // 2. Windows probe ALWAYS fails closed even with exit_code=0 and valid JSON envelope.
    let ok_linux_json =
        br#"{"body_json":{"ok":true,"run_empty":true},"error":null,"status_code":0}"#;
    assert!(verify_preflight_probe_output(SandboxOsKind::Windows, Some(0), ok_linux_json).is_err());

    // 3. Linux and macOS probes MUST parse and verify the JSON envelope (exit_code=0 alone fails!).
    assert!(verify_preflight_probe_output(SandboxOsKind::Linux, Some(0), b"").is_err());
    assert!(verify_preflight_probe_output(SandboxOsKind::Macos, Some(0), b"").is_err());
    assert!(verify_preflight_probe_output(SandboxOsKind::Macos, Some(0), b"not-json").is_err());
    let run_not_empty =
        br#"{"body_json":{"ok":true,"run_empty":false},"error":null,"status_code":0}"#;
    assert!(verify_preflight_probe_output(SandboxOsKind::Linux, Some(0), run_not_empty).is_err());
    let nonzero_status =
        br#"{"body_json":{"ok":true,"run_empty":true},"error":"fail","status_code":13}"#;
    assert!(verify_preflight_probe_output(SandboxOsKind::Linux, Some(0), nonzero_status).is_err());
    assert!(verify_preflight_probe_output(SandboxOsKind::Macos, Some(0), nonzero_status).is_err());

    // 4. Positive: verified JSON envelopes pass on Linux and macOS.
    assert!(verify_preflight_probe_output(SandboxOsKind::Linux, Some(0), ok_linux_json).is_ok());
    assert!(verify_preflight_probe_output(SandboxOsKind::Macos, Some(0), ok_linux_json).is_ok());
    Ok(())
}

#[cfg(unix)]
#[test]
fn worker_staging_uses_private_0700_dir_0600_file_and_refuses_symlinks_issue4() -> Result<(), String>
{
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let base = std::env::temp_dir().join(format!("aifina_stage_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;

    // 1. Staged file lives inside private 0o700 dir with 0o600 file perms and random unguessable name.
    let s1 =
        stage_worker_input_file_in(&base, b"secret-migration-doc").map_err(|e| e.to_string())?;
    let s2 = stage_worker_input_file_in(&base, b"second-doc").map_err(|e| e.to_string())?;
    assert_ne!(s1.dir_path(), s2.dir_path());

    let dir_mode = fs::symlink_metadata(s1.dir_path())
        .map_err(|e| e.to_string())?
        .permissions()
        .mode()
        & 0o777;
    let file_mode = fs::symlink_metadata(s1.file_path())
        .map_err(|e| e.to_string())?
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "staging dir must be strictly 0700");
    assert_eq!(file_mode, 0o600, "staging file must be strictly 0600");
    assert_eq!(
        fs::read(s1.file_path()).map_err(|e| e.to_string())?,
        b"secret-migration-doc"
    );

    let saved_file = s1.file_path().to_path_buf();
    let saved_dir = s1.dir_path().to_path_buf();
    drop(s1);
    drop(s2);
    assert!(!saved_file.exists(), "Drop must remove staged file");
    assert!(!saved_dir.exists(), "Drop must remove staged dir");

    // 2. Exclusive private writer MUST refuse pre-existing symlinks AND pre-existing files!
    let victim = base.join("victim.txt");
    fs::write(&victim, b"UNTOUCHED").map_err(|e| e.to_string())?;
    let evil_link = base.join("evil_link.bin");
    symlink(&victim, &evil_link).map_err(|e| e.to_string())?;

    assert!(
        write_exclusive_private_file(&evil_link, b"OVERWRITTEN").is_err(),
        "staging write MUST refuse symlink"
    );
    assert_eq!(
        fs::read(&victim).map_err(|e| e.to_string())?,
        b"UNTOUCHED",
        "symlink target MUST remain untouched"
    );
    assert!(
        write_exclusive_private_file(&victim, b"OVERWRITTEN").is_err(),
        "staging write MUST refuse pre-existing regular file"
    );
    assert_eq!(fs::read(&victim).map_err(|e| e.to_string())?, b"UNTOUCHED");

    let _ = fs::remove_dir_all(&base);
    Ok(())
}

#[tokio::test]
async fn sidecar_preserves_enterprisedata_cdata_handles_large_framed_typst_and_bounds_xlsx_line_carry()
-> Result<(), String> {
    let state = SidecarState::new_with_worker_bin(None, Some(sidecar_worker_bin()));
    assert!(
        state.preflight.ready,
        "preflight must pass: {}",
        state.preflight.diagnostic
    );
    let app = build_router(state);

    // 1. #5 (M11): EnterpriseData XML with CDATA fields and mixed Text + CDATA preserves exact text!
    let ed_cdata_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<Message>
  <Header><Format>http://v8.1c.ru/edi/edi_stnd/EnterpriseData/1.16</Format></Header>
  <Body>
    <Document>
      <Comment><![CDATA[OOO "Alpha" & Co <2026>]]></Comment>
      <Mixed>Prefix <![CDATA[& <Middle>]]> Suffix</Mixed>
      <Spaced><![CDATA[  exact spaces  ]]></Spaced>
    </Document>
  </Body>
</Message>"#;
    let unpack_frame = aifina_sidecar::worker::encode_worker_frame(
        br#"{"format":"enterprise_data_xml","max_expansion_ratio":50}"#,
        ed_cdata_xml,
    );
    let unpack_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/xml/unpack-1c")
                .header(header::CONTENT_TYPE, AIFINA_FRAMED_BINARY_CONTENT_TYPE)
                .body(Body::from(unpack_frame))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(unpack_resp.status(), StatusCode::OK);
    let unpack_body = axum::body::to_bytes(unpack_resp.into_body(), 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let unpack_json: serde_json::Value =
        serde_json::from_slice(&unpack_body).map_err(|e| e.to_string())?;
    assert_eq!(unpack_json["record_count"], serde_json::json!(1));
    let recs: serde_json::Value =
        serde_json::from_str(unpack_json["records_jcs"].as_str().unwrap_or(""))
            .map_err(|e| e.to_string())?;
    assert_eq!(recs[0]["fields"]["Comment"], "OOO \"Alpha\" & Co <2026>");
    assert_eq!(recs[0]["fields"]["Mixed"], "Prefix & <Middle> Suffix");
    assert_eq!(recs[0]["fields"]["Spaced"], "  exact spaces  ");

    // 2. #6 (M12): Typst render with large virtual file (> 128 KiB) + large inputs_jcs (> 64 KiB)
    //    sent via framed body (`application/vnd.aifina.frame`) succeeds with zero huge headers!
    let large_vfile = vec![b'X'; 128 * 1024];
    let large_input_str = "A".repeat(64 * 1024);
    let typst_meta = serde_json::json!({
        "doc_id": "large-typst-doc",
        "inputs_jcs": serde_json::json!({"note": large_input_str}).to_string(),
        "main_typ": "#set page(paper: \"a4\")\n= Framed Large Typst\n",
        "pdfa_profile": 2,
        "revision": 1,
        "template_id": "large_framed_v1",
        "virtual_files_hex": {
            "assets/large.bin": hex::encode(&large_vfile),
        }
    });
    let typst_frame =
        aifina_sidecar::worker::encode_worker_frame(typst_meta.to_string().as_bytes(), b"");
    assert!(typst_frame.len() > 256 * 1024);
    let typst_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/render/typst-pdfa")
                .header(header::CONTENT_TYPE, AIFINA_FRAMED_BINARY_CONTENT_TYPE)
                .body(Body::from(typst_frame))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(typst_resp.status(), StatusCode::OK);

    // 3. #7 (M12): Streaming XLSX MUST reject an unterminated line exceeding MAX_BATCH_BYTES
    //    BEFORE any newline arrives (preventing unbounded `line_carry` memory growth)!
    let spec_json =
        br#"{"headers":["Account","Debit"],"sheet_name":"BOUNDED","with_subtotal_row":false}"#;
    let mut framed_chunks: Vec<Result<axum::body::Bytes, std::io::Error>> = Vec::new();
    let mut prefix = Vec::with_capacity(4 + spec_json.len());
    prefix.extend_from_slice(&(spec_json.len() as u32).to_le_bytes());
    prefix.extend_from_slice(spec_json);
    framed_chunks.push(Ok(axum::body::Bytes::from(prefix)));
    // Push 16 chunks of 32 KiB = 512 KiB (> 256 KiB MAX_BATCH_BYTES) with ZERO newlines!
    for _ in 0..16 {
        framed_chunks.push(Ok(axum::body::Bytes::from(vec![b'a'; 32 * 1024])));
    }
    let hostile_stream = futures_util::stream::iter(framed_chunks);
    let hostile_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/render/xlsx-stream")
                .header(header::CONTENT_TYPE, AIFINA_XLSX_FRAMED_STREAM_CONTENT_TYPE)
                .body(Body::from_stream(hostile_stream))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    // Streaming response begins with 200 and MUST abort with a stream read error once line_carry > 256 KiB.
    let collect_res = axum::body::to_bytes(hostile_resp.into_body(), 4 * 1024 * 1024).await;
    assert!(
        collect_res.is_err(),
        "unterminated NDJSON line > MAX_BATCH_BYTES MUST abort streaming XLSX before newline"
    );

    // Also test legacy `application/x-ndjson` mode for the same unterminated line > MAX_BATCH_BYTES!
    let spec_b64 = BASE64_STANDARD.encode(spec_json);
    let legacy_chunks: Vec<Result<axum::body::Bytes, std::io::Error>> = (0..16)
        .map(|_| Ok(axum::body::Bytes::from(vec![b'b'; 32 * 1024])))
        .collect();
    let hostile_legacy_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/render/xlsx-stream")
                .header(header::CONTENT_TYPE, "application/x-ndjson")
                .header("x-aifina-meta-jcs-b64", spec_b64)
                .body(Body::from_stream(futures_util::stream::iter(legacy_chunks)))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    let collect_legacy_res =
        axum::body::to_bytes(hostile_legacy_resp.into_body(), 4 * 1024 * 1024).await;
    assert!(
        collect_legacy_res.is_err(),
        "legacy application/x-ndjson MUST also abort unterminated line > MAX_BATCH_BYTES before newline"
    );
    Ok(())
}
