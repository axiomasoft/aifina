use super::*;

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WsClientMessage {
    Subscribe {
        channel: String,
    },
    Resume {
        #[serde(rename = "lastEventId")]
        last_event_id: String,
    },
    Ping,
}

enum WsSendOutcome {
    Sent,
    Closed,
}

async fn send_close_frame(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    code: u16,
    reason: &'static str,
) {
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(WS_MAX_CLOSE_BUDGET_MS),
        sink.send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn send_text_checking_revocation(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    rctx: &WsRevocationContext,
    rec: &WsTicketRecord,
    epoch_rev_rx: &mut watch::Receiver<u64>,
    partner_rev_rx: &mut Option<watch::Receiver<u64>>,
    shutdown: &CancellationToken,
    replay_index: Option<usize>,
    text: String,
) -> WsSendOutcome {
    if shutdown.is_cancelled() {
        send_close_frame(sink, WS_CLOSE_GOING_AWAY, "server graceful shutdown").await;
        return WsSendOutcome::Closed;
    }
    if is_session_revoked_live(rctx, rec).await {
        send_close_frame(sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
        return WsSendOutcome::Closed;
    }
    let stall_hook = replay_index.and_then(|idx| {
        let b = rctx.hub.race_barriers()?;
        if b.replay_send_block_at_index == Some(idx) {
            Some((
                b.replay_send_reached.clone()?,
                b.replay_send_release.clone()?,
            ))
        } else {
            None
        }
    });
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {
            send_close_frame(sink, WS_CLOSE_GOING_AWAY, "server graceful shutdown").await;
            WsSendOutcome::Closed
        }
        _ = wait_until_session_revoked(rctx, rec, epoch_rev_rx, partner_rev_rx) => {
            send_close_frame(sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
            WsSendOutcome::Closed
        }
        res = async {
            if let Some((reached, release)) = stall_hook {
                reached.notify_one();
                release.notified().await;
            }
            sink.send(Message::Text(text.into())).await
        } => {
            if res.is_err() {
                WsSendOutcome::Closed
            } else {
                WsSendOutcome::Sent
            }
        }
    }
}

pub(super) async fn drive_ws_session(
    socket: WebSocket,
    rctx: WsRevocationContext,
    rec: WsTicketRecord,
    mut epoch_rev_rx: watch::Receiver<u64>,
    mut partner_rev_rx: Option<watch::Receiver<u64>>,
) {
    let hub = Arc::clone(&rctx.hub);
    hub.active_connections.fetch_add(1, Ordering::AcqRel);
    let (mut sink, mut stream) = socket.split();
    // Subscribe to live event channel BEFORE any backlog read (deduped via `ev.seq <= last_sent_seq`).
    let mut event_rx = hub.event_tx.subscribe();
    let mut studio = aifina_studio::application::overlay_sandbox::schema_reloaded();
    let shutdown = hub.shutdown_token.clone();

    let allowed_org_prefix = format!("org.{}.", rec.org_id);
    let my_org_id = rec.org_id.to_string();
    let mut last_sent_seq: u64 = 0;

    // Immediately verify revocation on session entry to catch any bump during HTTP 101 handoff.
    if is_session_revoked_live(&rctx, &rec).await {
        send_close_frame(
            &mut sink,
            WS_CLOSE_STAFF_EPOCH_REVOKED,
            "staff_epoch revoked",
        )
        .await;
        hub.active_connections.fetch_sub(1, Ordering::AcqRel);
        return;
    }

    'session: loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                send_close_frame(&mut sink, WS_CLOSE_GOING_AWAY, "server graceful shutdown").await;
                break 'session;
            }
            _ = wait_until_session_revoked(&rctx, &rec, &mut epoch_rev_rx, &mut partner_rev_rx) => {
                send_close_frame(&mut sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
                break 'session;
            }
            reload=studio.recv(), if rec.studio_scope.is_some()=>{
                let message=match reload{
                    Ok((tenant,org,sandbox,module)) if org==my_org_id && rec.studio_scope.as_ref().is_some_and(|(t,b)|t==&tenant && *b==sandbox) => serde_json::json!({"type":"SchemaReloaded","moduleKey":module}),
                    Err(broadcast::error::RecvError::Lagged(_))=>serde_json::json!({"type":"resync_required"}),
                    _=>continue,
                };
                if let Ok(text)=canonicalize_jcs_string(&message) && matches!(send_text_checking_revocation(&mut sink,&rctx,&rec,&mut epoch_rev_rx,&mut partner_rev_rx,&shutdown,None,text).await,WsSendOutcome::Closed){break 'session;}
            }
            ev_res = event_rx.recv() => {
                if is_session_revoked_live(&rctx, &rec).await {
                    send_close_frame(&mut sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
                    break 'session;
                }
                match ev_res {
                    Ok(ev) => {
                        if ev.org_id == my_org_id && ev.seq > last_sent_seq {
                            last_sent_seq = ev.seq;
                            if let Ok(txt) = canonicalize_jcs_string(&serde_json::json!({
                                "type": "intent",
                                "event": ev,
                            })) && matches!(
                                send_text_checking_revocation(
                                    &mut sink,
                                    &rctx,
                                    &rec,
                                    &mut epoch_rev_rx,
                                    &mut partner_rev_rx,
                                    &shutdown,
                                    None,
                                    txt,
                                )
                                .await,
                                WsSendOutcome::Closed
                            ) {
                                break 'session;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Ok(resync) = canonicalize_jcs_string(&serde_json::json!({
                            "type": "resync_required",
                            "reason": "live intent stream lagged",
                        })) && matches!(
                            send_text_checking_revocation(
                                &mut sink,
                                &rctx,
                                &rec,
                                &mut epoch_rev_rx,
                                &mut partner_rev_rx,
                                &shutdown,
                                None,
                                resync,
                            )
                            .await,
                            WsSendOutcome::Closed
                        ) {
                            break 'session;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break 'session,
                }
            }
            maybe_msg = stream.next() => {
                if is_session_revoked_live(&rctx, &rec).await {
                    send_close_frame(&mut sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
                    break 'session;
                }
                let Some(Ok(msg)) = maybe_msg else {
                    break 'session;
                };
                match msg {
                    Message::Text(txt) => {
                        let Ok(cmd) = serde_json::from_str::<WsClientMessage>(&txt) else {
                            continue;
                        };
                        match cmd {
                            WsClientMessage::Subscribe { channel } => {
                                // Enforce strict orgId isolation on channel subscriptions!
                                if !channel.starts_with(&allowed_org_prefix) {
                                    send_close_frame(
                                        &mut sink,
                                        WS_CLOSE_POLICY_VIOLATION,
                                        "cross-org channel subscription forbidden",
                                    )
                                    .await;
                                    break 'session;
                                }
                                if let Ok(ack) = canonicalize_jcs_string(&serde_json::json!({
                                    "type": "subscribed",
                                    "channel": channel,
                                })) && matches!(
                                    send_text_checking_revocation(
                                        &mut sink,
                                        &rctx,
                                        &rec,
                                        &mut epoch_rev_rx,
                                        &mut partner_rev_rx,
                                        &shutdown,
                                        None,
                                        ack,
                                    )
                                    .await,
                                    WsSendOutcome::Closed
                                ) {
                                    break 'session;
                                }
                            }
                            WsClientMessage::Resume { last_event_id } => {
                                match hub.resume_for_org(&my_org_id, &last_event_id) {
                                    RingBufferResume::Resumed(events) => {
                                        for (replay_idx, ev) in events.into_iter().enumerate() {
                                            last_sent_seq = last_sent_seq.max(ev.seq);
                                            if let Ok(frame) = canonicalize_jcs_string(&serde_json::json!({
                                                "type": "intent",
                                                "replayed": true,
                                                "event": ev,
                                            })) && matches!(
                                                send_text_checking_revocation(
                                                    &mut sink,
                                                    &rctx,
                                                    &rec,
                                                    &mut epoch_rev_rx,
                                                    &mut partner_rev_rx,
                                                    &shutdown,
                                                    Some(replay_idx),
                                                    frame,
                                                )
                                                .await,
                                                WsSendOutcome::Closed
                                            ) {
                                                break 'session;
                                            }
                                        }
                                        if let Ok(done) = canonicalize_jcs_string(&serde_json::json!({
                                            "type": "resumed",
                                            "lastEventId": last_event_id,
                                        })) && matches!(
                                            send_text_checking_revocation(
                                                &mut sink,
                                                &rctx,
                                                &rec,
                                                &mut epoch_rev_rx,
                                                &mut partner_rev_rx,
                                                &shutdown,
                                                None,
                                                done,
                                            )
                                            .await,
                                            WsSendOutcome::Closed
                                        ) {
                                            break 'session;
                                        }
                                    }
                                    RingBufferResume::ResyncRequired => {
                                        if let Ok(resync) = canonicalize_jcs_string(&serde_json::json!({
                                            "type": "resync_required",
                                            "reason": "lastEventId evicted from RingBuffer",
                                        })) && matches!(
                                            send_text_checking_revocation(
                                                &mut sink,
                                                &rctx,
                                                &rec,
                                                &mut epoch_rev_rx,
                                                &mut partner_rev_rx,
                                                &shutdown,
                                                None,
                                                resync,
                                            )
                                            .await,
                                            WsSendOutcome::Closed
                                        ) {
                                            break 'session;
                                        }
                                    }
                                }
                            }
                            WsClientMessage::Ping => {
                                if let Ok(pong) = canonicalize_jcs_string(&serde_json::json!({"type": "pong"}))
                                    && matches!(
                                        send_text_checking_revocation(
                                            &mut sink,
                                            &rctx,
                                            &rec,
                                            &mut epoch_rev_rx,
                                            &mut partner_rev_rx,
                                            &shutdown,
                                            None,
                                            pong,
                                        )
                                        .await,
                                        WsSendOutcome::Closed
                                    )
                                {
                                    break 'session;
                                }
                            }
                        }
                    }
                    Message::Close(_) => break 'session,
                    _ => {}
                }
            }
        }
    }

    hub.active_connections.fetch_sub(1, Ordering::AcqRel);
}
