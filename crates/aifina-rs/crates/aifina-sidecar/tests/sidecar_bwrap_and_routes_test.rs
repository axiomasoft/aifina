//! End-to-end tests for Linux `bwrap` (`--unshare-net` + `--tmpfs /run`) isolation,
//! real isolated worker parsing for `.xlsx`/`.afmig`/XML (B1), fail-closed preflight gate,
//! TCP loopback + mandatory Bearer auth (M1), safe UDS socket startup (M17), HTTP/2 over UDS
//! + streaming XLSX + raw binary upload (M12), KillSwitch wiring (M3), and `CatchPanicLayer` (255).

use std::ffi::OsString;
use std::io::{Cursor, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use aifina_sidecar::{
    AIFINA_SANDBOX_MODE_HEADER, AIFINA_STATUS_HEADER, BWRAP_MANDATORY_ARGS, SandboxBindMount,
    SidecarState, StartupPreflightReport, assert_bwrap_argv_hardened, build_bwrap_argv,
    build_macos_sandbox_exec_profile, build_router, build_router_with_routes, build_sandbox_matrix,
    run_in_bwrap, serve_tcp,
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
