//! End-to-end 5-phase `GracefulShutdown` test over a live `aifina-server` TCP + WS stack (`P1.5 §3.5`):
//! Verifies strict phase ordering:
//! 1. `ReadyzSet503` (`/readyz` returns 200 before shutdown, 503 after Phase 1)
//! 2. `HttpAcceptStoppedAndDrained`
//! 3. `ActiveTxDrained` (waits until `active_tx_count == 0`)
//! 4. `WsClosedGoingAway` (live WebSocket client receives RFC 6455 `1001 Going Away`!)
//! 5. `PoolsClosed` (`close_pools` callback runs strictly last).

#[path = "../../aifina-api/tests/support/jwt_harness.rs"]
mod jwt_harness;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aifina_api::{ApiConfig, ApiState, BearerSession, WS_CLOSE_GOING_AWAY, WS_INTENTS_SUBPROTOCOL};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId};
use aifina_server::shutdown::{GracefulShutdown, ShutdownPhase};
use futures_util::StreamExt;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_util::sync::CancellationToken;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graceful_shutdown_executes_exact_5_phases_drains_tx_and_closes_ws_1001()
-> Result<(), String> {
    let ws_shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::new(
        ApiConfig {
            enable_migrations: false,
            ..ApiConfig::default()
        },
        ws_shutdown,
    ));
    assert!(!state.config.enable_migrations);

    let tenant_id = TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let actor_id = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session_id =
        SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&state).reg(
        "tok_shutdown_test",
        BearerSession {
            tenant_id,
            org_id: org_id.clone(),
            actor_id: actor_id.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_id.clone(),
            active_role_id: "role_admin".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );

    let app = crate::jwt_harness::router(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;

    let shutdown = GracefulShutdown::with_timeouts(
        Duration::from_millis(500),
        Duration::from_millis(500),
        Duration::from_millis(500),
    );
    let http_stop = shutdown.http_shutdown_token();

    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                http_stop.cancelled().await;
            })
            .await;
    });

    // 1. Verify /readyz returns 200 OK prior to shutdown.
    {
        let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("http://{addr}/readyz"))
            .header("Host", addr.to_string())
            .body(Full::new(Bytes::new()))
            .map_err(|e| e.to_string())?;
        let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = resp.into_body().collect().await;
    }

    // 2. Connect a live WebSocket client to /ws/v1/intents.
    let (ticket, _exp) = state
        .ws_hub
        .issue_ticket(org_id, actor_id, session_id, 1, 1_775_000_000)
        .map_err(|e| e.detail)?;
    state.set_clock_override_epoch_secs(Some(1_775_000_000));
    let mut ws_req = format!("ws://{addr}/ws/v1/intents")
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws_client, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .map_err(|e| e.to_string())?;

    // 3. Simulate an active in-flight DB transaction that completes after 60ms.
    state.active_tx_count.store(1, Ordering::SeqCst);
    let state_tx = Arc::clone(&state);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        state_tx.active_tx_count.store(0, Ordering::SeqCst);
    });

    // 4. Execute ordered 5-phase GracefulShutdown.
    let pools_closed = Arc::new(AtomicBool::new(false));
    let pools_flag = Arc::clone(&pools_closed);
    let phases = shutdown
        .execute_ordered_shutdown(
            &state,
            async move {
                let _ = server_handle.await;
            },
            move || {
                pools_flag.store(true, Ordering::SeqCst);
            },
        )
        .await;

    assert!(!state.is_ready(), "/readyz must be flipped to false (503)");
    assert_eq!(state.active_tx_count.load(Ordering::SeqCst), 0);
    assert!(pools_closed.load(Ordering::SeqCst));
    assert_eq!(
        phases,
        vec![
            ShutdownPhase::ReadyzSet503,
            ShutdownPhase::HttpAcceptStoppedAndDrained,
            ShutdownPhase::ActiveTxDrained,
            ShutdownPhase::WsClosedGoingAway,
            ShutdownPhase::PoolsClosed,
        ]
    );

    // 5. Verify live WS client received 1001 Going Away close frame!
    let close_msg = tokio::time::timeout(Duration::from_secs(1), ws_client.next())
        .await
        .map_err(|_| "timeout waiting for 1001 Going Away".to_owned())?
        .ok_or_else(|| "WS stream closed without frame".to_owned())?
        .map_err(|e| e.to_string())?;
    match close_msg {
        WsMsg::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), WS_CLOSE_GOING_AWAY);
        }
        other => return Err(format!("expected Close(1001), got {other:?}")),
    }
    Ok(())
}
