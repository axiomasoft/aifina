use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ws_v1_intents_ticket_subprotocol_isolation_ring_resume_and_staff_epoch()
-> Result<(), String> {
    let srv = spawn_test_server(ApiConfig {
        ws_ring_capacity: 2,
        ..ApiConfig::default()
    })
    .await?;
    let auth = format!("Bearer {}", srv.human_token);

    // 1. Query ?token / ?ticket MUST be rejected with 400 BEFORE upgrade!
    for bad_q in ["/ws/v1/intents?token=secret", "/ws/v1/intents?ticket=abc"] {
        let (st, _, _) = http_request(srv.addr, Method::GET, bad_q, &[], Vec::new()).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 2. Issue single-use 32-byte ticket via POST /api/v1/personas/ws-ticket
    let issue_ticket = |idem: String| {
        let addr = srv.addr;
        let auth_c = auth.clone();
        async move {
            let (st, _, body) = http_request(
                addr,
                Method::POST,
                "/api/v1/personas/ws-ticket",
                &[
                    ("Authorization", &auth_c),
                    ("Content-Type", "application/json"),
                    ("Idempotency-Key", &idem),
                ],
                b"{}".to_vec(),
            )
            .await?;
            assert_eq!(st, StatusCode::CREATED);
            let j: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            j["data"]["ticket"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "missing ticket".to_owned())
        }
    };

    let ticket1 = issue_ticket("idem-ws-t1".to_owned()).await?;

    // 3. Connect with Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<b64url>
    let mut ws_req = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket1}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws_stream, ws_resp) = tokio_tungstenite::connect_async(ws_req)
        .await
        .map_err(|e| e.to_string())?;

    // Verify response echoes STRICTLY `aifina.intents.v1` and ZERO `ticket.*`!
    let echoed_proto = ws_resp
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(echoed_proto, WS_INTENTS_SUBPROTOCOL);
    assert!(!echoed_proto.contains("ticket."));

    // 4. Reusing ticket1 a second time MUST fail (single-use ticket)!
    let mut reuse_req = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    reuse_req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket1}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    assert!(
        tokio_tungstenite::connect_async(reuse_req).await.is_err(),
        "single-use WS ticket must reject second connection"
    );

    // 5. RingBuffer resume & resync_required (ring capacity = 2)
    let ev1 = srv.state.ws_hub.publish_event(
        &srv.org_id,
        format!("org.{}.inbox", srv.org_id),
        "doc.ready",
        json!({"n": 1}),
    );
    let ev2 = srv.state.ws_hub.publish_event(
        &srv.org_id,
        format!("org.{}.inbox", srv.org_id),
        "doc.ready",
        json!({"n": 2}),
    );
    // Drain the 2 live broadcast frames first
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await;

    // Ask for resume after ev1 -> should receive replayed ev2 + resumed marker!
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "resume", "lastEventId": ev1.event_id})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    let msg_rep = tokio::time::timeout(Duration::from_secs(1), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for replayed intent".to_owned())?
        .ok_or_else(|| "ws closed".to_owned())?
        .map_err(|e| e.to_string())?;
    let j_rep: Value = serde_json::from_str(&msg_rep.into_text().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    assert_eq!(j_rep["replayed"], json!(true));
    assert_eq!(j_rep["event"]["eventId"], json!(ev2.event_id));
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await; // "resumed" ack

    // Publish ev3 -> evicts ev1 from ring (cap = 2); resuming from ev1 returns resync_required!
    let _ev3 = srv.state.ws_hub.publish_event(
        &srv.org_id,
        format!("org.{}.inbox", srv.org_id),
        "doc.ready",
        json!({"n": 3}),
    );
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await; // live ev3
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "resume", "lastEventId": ev1.event_id})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    let msg_resync = tokio::time::timeout(Duration::from_secs(1), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for resync_required".to_owned())?
        .ok_or_else(|| "ws closed".to_owned())?
        .map_err(|e| e.to_string())?;
    let j_resync: Value = serde_json::from_str(&msg_resync.into_text().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    assert_eq!(j_resync["type"], json!("resync_required"));

    // 6. Cross-org subscribe MUST immediately close connection with 1008 Policy Violation!
    ws_stream
        .send(WsMsg::Text(
            json!({"op": "subscribe", "channel": "org.org_01J00000000000000000000099.inbox"})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|e| e.to_string())?;
    let close_1008 = tokio::time::timeout(Duration::from_secs(1), ws_stream.next())
        .await
        .map_err(|_| "timeout waiting for 1008 close".to_owned())?
        .ok_or_else(|| "stream ended without close frame".to_owned())?
        .map_err(|e| e.to_string())?;
    match close_1008 {
        WsMsg::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), WS_CLOSE_POLICY_VIOLATION);
        }
        other => return Err(format!("expected Close(1008), got {other:?}")),
    }

    // 7. staff_epoch bump MUST immediately close active WS session with close code 4001!
    let ticket2 = issue_ticket("idem-ws-t2".to_owned()).await?;
    let mut ws_req2 = format!("ws://{}/ws/v1/intents", srv.addr)
        .into_client_request()
        .map_err(|e| e.to_string())?;
    ws_req2.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{WS_INTENTS_SUBPROTOCOL}, ticket.{ticket2}")
            .parse()
            .map_err(|e: hyper::header::InvalidHeaderValue| e.to_string())?,
    );
    let (mut ws2, _) = tokio_tungstenite::connect_async(ws_req2)
        .await
        .map_err(|e| e.to_string())?;

    let _new_epoch = srv.state.bump_staff_epoch(&srv.actor_id);
    let close_4001 = tokio::time::timeout(Duration::from_secs(1), ws2.next())
        .await
        .map_err(|_| "timeout waiting for 4001 close".to_owned())?
        .ok_or_else(|| "stream ended without 4001 close".to_owned())?
        .map_err(|e| e.to_string())?;
    match close_4001 {
        WsMsg::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), WS_CLOSE_STAFF_EPOCH_REVOKED);
        }
        other => return Err(format!("expected Close(4001), got {other:?}")),
    }
    Ok(())
}
