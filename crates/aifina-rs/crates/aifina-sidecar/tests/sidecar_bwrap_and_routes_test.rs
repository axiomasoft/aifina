//! End-to-end tests for Linux `bwrap` (`--unshare-net` + `--tmpfs /run`) isolation,
//! 3-OS Sandbox Matrix `/readyz`, `CatchPanicLayer` (`status 255`), and Axum 0.8 routes (P1.4 §4.3).

use std::ffi::OsString;
use std::path::Path;

use aifina_sidecar::{
    AIFINA_STATUS_HEADER, BWRAP_MANDATORY_ARGS, SandboxBindMount, SidecarState,
    assert_bwrap_argv_hardened, build_bwrap_argv, build_macos_sandbox_exec_profile, build_router,
    build_router_with_routes, run_in_bwrap,
};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use tower::ServiceExt;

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

    // Omitting `--tmpfs /run` MUST fail policy validation!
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

    // Omitting `--unshare-net` MUST fail policy validation!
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

    // Attempting to bind-mount into `/run` MUST fail closed!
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

    // macOS SBPL profile enforces `(deny default)` and `(deny network*)`.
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

    // 1. Create a real dummy Unix domain socket in a temp host `/run`-like dir AND check that
    //    inside `bwrap` (`--tmpfs /run`), `/run` is completely empty (even host `/run/*` sockets
    //    such as docker.sock / systemd / postgres are physically invisible).
    let host_fake_run =
        std::env::temp_dir().join(format!("aifina_host_run_{}", std::process::id()));
    let _ = fs::remove_dir_all(&host_fake_run);
    fs::create_dir_all(&host_fake_run).map_err(|e| e.to_string())?;
    let fake_sock_path = host_fake_run.join("docker.sock");
    let _listener = UnixListener::bind(&fake_sock_path).map_err(|e| e.to_string())?;
    assert!(fake_sock_path.exists());

    // Verify inside bwrap that `/run` is an empty tmpfs (host sockets completely hidden).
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

    // Also verify the host temp socket path is invisible inside bwrap (`--tmpfs /tmp` hides host /tmp too!).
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
    assert_eq!(
        stat_sock.exit_code,
        Some(0),
        "host Unix domain socket must be physically invisible inside bwrap"
    );

    // 2. Verify `--unshare-net` physically isolates the network namespace: a live host TCP
    //    listener on 127.0.0.1:<port> is unreachable from inside bwrap!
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
    assert_eq!(
        net_check.exit_code,
        Some(0),
        "bwrap --unshare-net must prevent connecting to host 127.0.0.1:{host_port}"
    );
    assert!(
        net_check
            .executed_argv
            .iter()
            .any(|a| a.to_string_lossy() == "--unshare-net")
    );
    assert!(
        net_check
            .executed_argv
            .windows(2)
            .any(|w| w[0].to_string_lossy() == "--tmpfs" && w[1].to_string_lossy() == "/run")
    );

    let _ = fs::remove_dir_all(&host_fake_run);
    Ok(())
}

#[tokio::test]
async fn sidecar_healthz_readyz_compute_routes_and_catch_panic_255() -> Result<(), String> {
    let state = SidecarState::new(None);
    let extra = axum::Router::new().route(
        "/__test_panic",
        get(|| async move {
            std::panic::resume_unwind(Box::new("simulated sidecar handler panic"));
            #[allow(unreachable_code)]
            StatusCode::OK
        }),
    );
    let app = build_router_with_routes(state, extra);

    // 1. GET /healthz
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. GET /readyz exposes canonical 3-OS Sandbox Matrix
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
    assert_eq!(ready_resp.status(), StatusCode::OK);
    let ready_bytes = axum::body::to_bytes(ready_resp.into_body(), 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let ready_json: serde_json::Value =
        serde_json::from_slice(&ready_bytes).map_err(|e| e.to_string())?;
    assert_eq!(ready_json["ready"], serde_json::Value::Bool(true));
    assert_eq!(ready_json["wasm_sandbox_ok"], serde_json::Value::Bool(true));
    assert!(
        ready_json["sandbox_matrix"]["windows_native_worker"]["job_object_limits"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty())
    );
    assert!(
        ready_json["sandbox_matrix"]["macos_native_worker"]["sbpl_policy"]
            .as_str()
            .is_some_and(|s| s.contains("(deny network*)"))
    );

    // 3. CatchPanicLayer intercepts panics -> HTTP 500 + x-aifina-status-code: 255 + RFC 9457 body!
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
    let panic_bytes = axum::body::to_bytes(panic_resp.into_body(), 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let panic_json: serde_json::Value =
        serde_json::from_slice(&panic_bytes).map_err(|e| e.to_string())?;
    assert_eq!(panic_json["status_code"], serde_json::json!(255));

    // 4. POST /v1/xml/validate-xsd rejects XXE DOCTYPE with status_code 31
    let xxe_hex = hex::encode(b"<?xml version=\"1.0\"?><!DOCTYPE a><root/>");
    let xml_req = serde_json::json!({
        "xml_bytes_hex": xxe_hex,
        "xsd_catalog_pack_hex": ""
    });
    let xml_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/xml/validate-xsd")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(xml_req.to_string()))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        xml_resp
            .headers()
            .get(AIFINA_STATUS_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("31")
    );

    // 5. Bearer auth enforcement on loopback mode
    let authed_app = build_router(SidecarState::new(Some("secret-token".to_owned())));
    let unauth_resp = authed_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/xml/validate-xsd")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(xml_req.to_string()))
                .map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}
