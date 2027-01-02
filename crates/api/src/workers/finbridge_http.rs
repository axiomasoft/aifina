//! Pinned outbound transport and idempotent ACK recovery.
use super::*;
use aifina_bridges::finbridge::{AckReceiptOutcome, RequestProof, verify_ack_lookup};

pub(super) struct Exchange {
    pub(super) body: String,
    pub(super) signature: String,
    pub(super) request_signature: String,
    pub(super) request_proof: Option<RequestProof>,
}

impl Subscription {
    pub(super) async fn exchange(
        &self,
        state: &ApiState,
        method: EgressHttpMethod,
        target: &str,
        wire: std::collections::BTreeMap<&str, &str>,
    ) -> Result<Exchange, ProblemDetails> {
        self.authorize(state)?;
        let bytes = canonicalize_jcs_bytes(&wire).map_err(invalid)?;
        let t = &self.transport;
        let mut headers = std::collections::BTreeMap::new();
        let mut request_proof = None;
        let to_sign = if self.service.source.profile.owned_ack() {
            let mut nonce = [0; 16];
            getrandom::fill(&mut nonce).map_err(invalid)?;
            let expiry = jiff::Timestamp::now()
                .checked_add(Duration::from_secs(30))
                .map_err(invalid)?;
            let proof = RequestProof::new(hex::encode(nonce), format!("{expiry:.6}"));
            headers.extend(proof.headers());
            if let Some(attempt) = wire.get("attemptRef") {
                headers.insert("idempotency-key".into(), (*attempt).to_owned());
            }
            let verb = if method == EgressHttpMethod::Get {
                "GET"
            } else {
                "POST"
            };
            let frame = proof
                .frame(&self.service.source, verb, target, &wire)
                .map_err(invalid)?;
            request_proof = Some(proof);
            frame
        } else {
            bytes.clone()
        };
        let sig = URL_SAFE_NO_PAD.encode(t.key.sign(&to_sign).to_bytes());
        let request_signature = format!("ed25519;kid={};sig={sig}", t.kid);
        headers.insert(SIGNATURE.into(), request_signature.clone());
        headers.insert("content-type".into(), "application/json".into());
        let reply = t
            .egress
            .send_signed_or_pinned_request(&EgressRequest {
                org_id: self.ctx.org_id.clone(),
                connector_key: self.service.source.connector_key().into(),
                method,
                target_uri: format!("{}{target}", t.origin),
                tls_pin_sha256: Some(t.pin.clone()),
                headers,
                body_bytes: (method == EgressHttpMethod::Post).then_some(bytes),
                enforce_draft_only_payload_guard: false,
            })
            .await?;
        if reply.status_code != 200 {
            return Err(match reply.status_code {
                403 => denied(),
                502..=504 => ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "FinBridge producer unavailable",
                )
                .with_status(503),
                _ => invalid("FinBridge producer rejected delivery request"),
            });
        }
        let mut signatures = reply
            .headers
            .into_iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(SIGNATURE));
        let (_, signature) = signatures
            .next()
            .ok_or_else(|| invalid("missing response signature"))?;
        if signatures.next().is_some() {
            return Err(invalid("ambiguous response signature"));
        }
        Ok(Exchange {
            body: String::from_utf8(reply.body_bytes).map_err(invalid)?,
            signature,
            request_signature,
            request_proof,
        })
    }

    pub(super) async fn send_ack(
        &self,
        state: &ApiState,
        pending: i64,
        expected_owner: Option<&(String, u64)>,
    ) -> Result<Exchange, ProblemDetails> {
        let source = &self.service.source;
        let cursor = pending.to_string();
        let attempt = source
            .profile
            .owned_ack()
            .then(|| source.ack_attempt(pending))
            .transpose()
            .map_err(invalid)?;
        let target = self
            .route_profile
            .ack_target(&source.source.seller_ref)
            .map_err(invalid)?;
        let post = || {
            source
                .ack_request(&cursor, attempt.as_deref())
                .map_err(invalid)
        };
        let ack = self
            .exchange(state, EgressHttpMethod::Post, &target, post()?)
            .await;
        let attempt = match (&ack, attempt.as_deref()) {
            (Err(error), Some(attempt)) if error.status == 503 => attempt,
            _ => return ack,
        };
        self.verify_owner_lease(state, expected_owner).await?;
        let lookup = format!("{target}/outcome?attemptRef={attempt}");
        let mut wire = source.request_envelope();
        wire.insert("method", "GET");
        wire.insert("target", &lookup);
        let reply = self
            .exchange(state, EgressHttpMethod::Get, &lookup, wire)
            .await?;
        let outcome = verify_ack_lookup(source, pending, reply.body.as_bytes(), &reply.signature)
            .map_err(invalid)?;
        if outcome == AckReceiptOutcome::NotRecorded {
            // At most one replay per tick. The attempt and body stay fixed, transport credentials change.
            self.verify_owner_lease(state, expected_owner).await?;
            return self
                .exchange(state, EgressHttpMethod::Post, &target, post()?)
                .await;
        }
        Ok(reply)
    }
}
