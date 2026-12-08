use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_r3_m2_ws_replay_immediately_aborts_on_staff_epoch_revocation() -> Result<(), String> {
    let srv = spawn_test_server(ApiConfig {
        ws_ring_capacity: 512,
        ..ApiConfig::default()
    })
    .await?;
    let now = 1_775_310_000i64;
    srv.state.set_clock_override_epoch_secs(Some(now));

    // Pre-populate 320 large (~32 KiB) buffered events (~10 MiB total) so replay cannot finish
    // synchronously inside kernel TCP buffers and must yield mid-replay.
    let total_events: usize = 320;
    let blob = "X".repeat(32 * 1024);
    let mut first_event_id = String::new();
    for i in 0..total_events {
        let ev = srv.state.ws_hub.publish_event(
            &srv.org_id,
            format!("org.{}.inbox", srv.org_id),
            "doc.bulk_replay",
            json!({ "seq": i, "pad": blob }),
        );
        if i == 0 {
            first_event_id = ev.event_id;
        }
    }

    let (ticket, _) = srv
        .state
        .ws_hub
        .issue_ticket(
            srv.org_id.clone(),
            srv.actor_id.clone(),
            srv.session_id.clone(),
            1,
            now,
        )
        .map_err(|e| e.detail)?;
    let mut ws_req = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .map_err(|e| e.to_string())?;

    // Request replay of 319 buffered events.
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "resume", "lastEventId": first_event_id})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;

    // Read the first replayed frame to confirm replay is underway, then immediately revoke!
    let first_msg = tokio::time::timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for first replayed frame".to_owned())?
        .ok_or_else(|| "ws closed before first replayed frame".to_owned())?
        .map_err(|e| e.to_string())?;
    let first_json: Value =
        serde_json::from_str(&first_msg.into_text().map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    assert_eq!(first_json["replayed"], json!(true));

    let _ = srv.state.bump_staff_epoch(&srv.actor_id);

    let mut replayed_count: usize = 1;
    let mut saw_resumed = false;
    let mut close_code: Option<u16> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, ws_stream.next()).await {
            Ok(Some(Ok(WsMsg::Text(txt)))) => {
                let j: Value = serde_json::from_str(&txt).map_err(|e| e.to_string())?;
                if j["type"] == json!("resumed") {
                    saw_resumed = true;
                } else if j["replayed"] == json!(true) {
                    replayed_count += 1;
                }
            }
            Ok(Some(Ok(WsMsg::Close(Some(frame))))) => {
                close_code = Some(u16::from(frame.code));
                break;
            }
            Ok(Some(Ok(WsMsg::Close(None))) | None) => break,
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(format!("ws read error: {e}")),
            Err(_) => return Err("timed out waiting for Close(4001) during replay".to_owned()),
        }
    }

    assert_eq!(
        close_code,
        Some(WS_CLOSE_STAFF_EPOCH_REVOKED),
        "staff_epoch bump during replay must close with 4001"
    );
    assert!(
        !saw_resumed,
        "revoked replay must NEVER send final `resumed` marker"
    );
    assert!(
        replayed_count < total_events - 1,
        "replay loop must abort before draining all {} buffered events (received {replayed_count})",
        total_events - 1
    );
    Ok(())
}
