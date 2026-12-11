//! Asynchronous post-commit AUSN bank-markup outbox dispatcher (`protocol 1.3.3` via [`EgressPort`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, scan_json_strict};
use aifina_ports::{EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, OutboxEvent};
use serde_json::Value;

use crate::invalid;

/// Post-commit transactional outbox relay store for AUSN bank-markup events.
pub trait AusnOutboxRelayStore {
    /// Loads pending committed outbox events for `(org_id, topic)` in FIFO order.
    fn load_pending_events(
        &mut self,
        org_id: &OrgId,
        topic: &str,
    ) -> impl std::future::Future<Output = Result<Vec<OutboxEvent>, ProblemDetails>> + Send;

    /// Marks an already delivered outbox event as `SENT`.
    fn mark_event_sent(
        &mut self,
        org_id: &OrgId,
        event_id: &PrefixedUlid,
    ) -> impl std::future::Future<Output = Result<(), ProblemDetails>> + Send;
}

/// Canonical transactional outbox topic for confirmed AUSN bank markup (`protocol 1.3.3`).
pub const AUSN_MARKUP_OUTBOX_TOPIC: &str = "ru.ausn.bank_markup.v1_3_3";

/// Asynchronous post-commit AUSN bank-markup outbox dispatcher (`protocol 1.3.3` via [`EgressPort`]).
pub struct AusnBankMarkupOutboxDispatcher {
    egress: Arc<dyn EgressPort>,
    connector_key: String,
    target_uri: String,
    tls_pin_sha256: Option<String>,
}

impl AusnBankMarkupOutboxDispatcher {
    /// Creates a dispatcher targeting an authorized AUSN bank endpoint over [`EgressPort`].
    #[must_use]
    pub fn new(
        egress: Arc<dyn EgressPort>,
        key: impl Into<String>,
        uri: impl Into<String>,
        pin: Option<String>,
    ) -> Self {
        Self {
            egress,
            connector_key: key.into(),
            target_uri: uri.into(),
            tls_pin_sha256: pin,
        }
    }

    /// Delivers a single committed [`OutboxEvent`] over [`EgressPort`] strictly outside any DB TX.
    pub async fn deliver_outbox_event(
        &self,
        ev: &OutboxEvent,
    ) -> Result<EgressResponse, ProblemDetails> {
        if ev.topic != AUSN_MARKUP_OUTBOX_TOPIC {
            return Err(invalid("unexpected outbox topic"));
        }
        scan_json_strict(ev.payload_jcs.as_bytes()).map_err(invalid)?;
        let parsed: Value = serde_json::from_str(&ev.payload_jcs).map_err(invalid)?;
        let proto = parsed["protocolVersion"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("missing protocolVersion"))?
            .to_owned();
        let headers = BTreeMap::from([
            ("Content-Type".into(), "application/json".into()),
            ("X-Ausn-Protocol".into(), proto),
            ("Idempotency-Key".into(), ev.event_id.to_string()),
        ]);
        let req = EgressRequest {
            org_id: ev.org_id.clone(),
            connector_key: self.connector_key.clone(),
            method: EgressHttpMethod::Post,
            target_uri: self.target_uri.clone(),
            headers,
            body_bytes: Some(ev.payload_jcs.as_bytes().to_vec()),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: self.tls_pin_sha256.clone(),
        };
        let resp = self.egress.send_signed_or_pinned_request(&req).await?;
        if !(200..300).contains(&resp.status_code) {
            return Err(ProblemDetails::from_code(
                "aifina.tax.ausn_egress_rejected",
                format!("HTTP {}", resp.status_code),
            )
            .with_status(502));
        }
        Ok(resp)
    }

    /// Relays committed `PENDING` AUSN markup outbox events for `org_id` and marks them `SENT`.
    pub async fn relay_pending<S: AusnOutboxRelayStore>(
        &self,
        store: &mut S,
        org_id: &OrgId,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
        let mut sent = Vec::new();
        for ev in store
            .load_pending_events(org_id, AUSN_MARKUP_OUTBOX_TOPIC)
            .await?
        {
            self.deliver_outbox_event(&ev).await?;
            store.mark_event_sent(org_id, &ev.event_id).await?;
            sent.push(ev.event_id);
        }
        Ok(sent)
    }
}
