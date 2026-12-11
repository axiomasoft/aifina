use super::*;

/// Validates that no `?token=` or `?ticket=` query parameters exist, extracts `ticket.<b64url>`
/// from `Sec-WebSocket-Protocol`, redeems it, subscribes to invalidation watches BEFORE final
/// epoch validation, and upgrades responding strictly with `Sec-WebSocket-Protocol: aifina.intents.v1`.
pub async fn handle_ws_intents_upgrade(
    uri: &Uri,
    headers: &HeaderMap,
    ws: WebSocketUpgrade,
    rctx: WsRevocationContext,
    now_epoch_secs: i64,
) -> Response<axum::body::Body> {
    // 1. Reject ?token or ?ticket in query string BEFORE upgrade (HTTP 400).
    if let Some(q) = uri.query() {
        for pair in q.split('&') {
            let k = pair.split('=').next().unwrap_or("");
            if k.eq_ignore_ascii_case("token")
                || k.eq_ignore_ascii_case("ticket")
                || k.eq_ignore_ascii_case("access_token")
            {
                return jcs_problem_response(&ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "Bearer tokens and WebSocket tickets are strictly forbidden in URL query string",
                ));
            }
        }
    }

    // 2. Parse Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<b64url>.
    let mut has_v1 = false;
    let mut ticket_val: Option<String> = None;
    for hv in headers.get_all(SEC_WEBSOCKET_PROTOCOL) {
        if let Ok(s) = hv.to_str() {
            for proto in s.split(',').map(str::trim) {
                if proto == WS_INTENTS_SUBPROTOCOL {
                    has_v1 = true;
                } else if let Some(tok) = proto.strip_prefix("ticket.")
                    && !tok.is_empty()
                {
                    ticket_val = Some(tok.to_owned());
                }
            }
        }
    }
    if !has_v1 {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Sec-WebSocket-Protocol must include `aifina.intents.v1`",
        ));
    }
    let Some(ticket) = ticket_val else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "Sec-WebSocket-Protocol missing `ticket.<b64url>` subprotocol",
        ));
    };

    // 3. Consume one-time ticket, subscribe to lossless revocation watches BEFORE final epoch
    //    verification (closes upgrade-to-loop race window!), and verify live epochs across CP.
    let rec = match rctx.hub.consume_ticket(&ticket, now_epoch_secs) {
        Ok(r) => r,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let barriers = rctx.hub.race_barriers();
    if let Some(ref b) = barriers
        && let (Some(reached), Some(release)) =
            (&b.before_subscribe_reached, &b.before_subscribe_release)
    {
        reached.notify_one();
        release.notified().await;
    }

    let epoch_rev_rx = rctx.hub.epoch_rev_tx.subscribe();
    let partner_rev_rx = rctx
        .partner_epoch_cache
        .as_ref()
        .map(|c| c.subscribe_revocations());

    if let Some(ref b) = barriers
        && let (Some(reached), Some(release)) = (
            &b.between_subscribe_and_check_reached,
            &b.between_subscribe_and_check_release,
        )
    {
        reached.notify_one();
        release.notified().await;
    }

    if is_session_revoked_live(&rctx, &rec).await {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.auth.partner_staff_revoked",
            "staff_epoch or partner mandate revoked; WebSocket upgrade rejected",
        ));
    }

    // 4. Upgrade with ONLY `aifina.intents.v1` selected (NEVER echoes `ticket.*`!).
    let mut resp = ws
        .protocols([WS_INTENTS_SUBPROTOCOL])
        .on_upgrade(move |socket| {
            drive_ws_session(socket, rctx, rec, epoch_rev_rx, partner_rev_rx)
        });
    // Double-guarantee response header contains strictly `aifina.intents.v1`.
    resp.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(WS_INTENTS_SUBPROTOCOL),
    );
    resp
}
