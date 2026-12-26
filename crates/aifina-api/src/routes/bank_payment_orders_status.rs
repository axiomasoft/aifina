//! Bank draft status journal, stale-response filtering, and manual reconciliation (B43b).
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{Money, OrgId, PaymentId};
use aifina_treasury::execution_limit_guard::HandoffOutcome;
use serde::{Deserialize, Serialize};

/// Canonical bank status classification for an unsigned draft handoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum BankResponseKind {
    /// No definitive bank response recorded yet.
    NoResult,
    /// Bank accepted the unsigned draft for human signing (not a payment fact).
    DraftAccepted,
    /// Bank issued a verified final rejection; execution reserve released once to owner.
    TerminalRejected,
    /// Status poll unavailable or ambiguous; manual reconciliation required without retry.
    ManualReconcileRequired,
}

/// Immutable bank response journal entry bound to a specific job, attempt key, and order version.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankResponseEvent {
    pub event_id: String,
    pub job_id: String,
    pub external_ref: Option<String>,
    pub attempt_key: String,
    pub order_id: String,
    pub order_version: i64,
    pub kind: BankResponseKind,
    pub reason: Option<String>,
    pub observed_at_ms: i64,
}

/// Outcome returned by an external bank status query (never triggers re-submission).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum BankStatusPollResult {
    /// Bank confirmed no final decision exists yet.
    #[serde(rename_all = "camelCase")]
    NoResult {
        event_id: String,
        observed_at_ms: i64,
    },
    /// Bank confirmed receipt of the unsigned draft under `external_ref`.
    #[serde(rename_all = "camelCase")]
    DraftAccepted {
        event_id: String,
        external_ref: String,
        observed_at_ms: i64,
    },
    /// Bank confirmed definitive rejection of the draft.
    #[serde(rename_all = "camelCase")]
    TerminalRejected {
        event_id: String,
        external_ref: Option<String>,
        reason: String,
        observed_at_ms: i64,
    },
    /// Source cannot be polled; caller must perform manual reconciliation without retrying push.
    #[serde(rename_all = "camelCase")]
    Unavailable { reason: String },
}

/// Read-only reconciliation outcome linking queue job, bank reference, and reserve-owner notice.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankStatusReconcileResult {
    pub kind: BankResponseKind,
    pub job_id: String,
    pub external_ref: Option<String>,
    pub attempt_key: String,
    pub order_version: i64,
    pub reconcile_required: bool,
    pub manual_reconcile_required: bool,
    pub replayed_event: bool,
    pub ignored_stale_event: bool,
    pub reserve_released_once: bool,
    pub reserve_owner_notified: bool,
    pub payment: String,
    pub paid: Money,
    pub reason: Option<String>,
    pub event_log: Vec<BankResponseEvent>,
}

/// Verified status response decoded from the connected bank source (`operation: "draft.status"`).
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SourceDraftStatusEnvelope {
    pub job_id: String,
    pub attempt_key: String,
    pub order_version: i64,
    pub poll: BankStatusPollResult,
}

/// Decode a bank source `draft.status` egress response into a bound poll envelope.
///
/// Transport errors, non-2xx responses, and unparseable/non-strict payloads fall back to
/// [`BankStatusPollResult::Unavailable`] without ever triggering draft re-upload.
pub(crate) fn decode_source_draft_status(
    org_id: &OrgId,
    active_job_id: &str,
    active_attempt_key: &str,
    active_order_version: i64,
    egress: Result<aifina_ports::EgressResponse, aifina_core::ProblemDetails>,
) -> SourceDraftStatusEnvelope {
    let unavailable = |reason: String| SourceDraftStatusEnvelope {
        job_id: active_job_id.to_owned(),
        attempt_key: active_attempt_key.to_owned(),
        order_version: active_order_version,
        poll: BankStatusPollResult::Unavailable { reason },
    };
    let resp = match egress {
        Ok(r) => r,
        Err(e) => return unavailable(format!("bank_status_poll_failed: {}", e.code)),
    };
    if !(200..300).contains(&resp.status_code) {
        return unavailable(format!("bank_status_http_{}", resp.status_code));
    }
    if aifina_core::scan_json_strict(&resp.body_bytes).is_err() {
        return unavailable("bank_status_invalid_json".to_owned());
    }
    let val: serde_json::Value = match serde_json::from_slice(&resp.body_bytes) {
        Ok(v) => v,
        Err(_) => return unavailable("bank_status_invalid_json".to_owned()),
    };
    if val.get("outcome").is_some() {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Evidence {
            org_id: OrgId,
            #[expect(dead_code, reason = "validated by Proxyma journal contract")]
            provider: String,
            #[expect(dead_code, reason = "validated by Proxyma journal contract")]
            connection_id: PaymentId,
            job_id: PaymentId,
            #[expect(dead_code, reason = "validated by Proxyma journal contract")]
            fence: i64,
            outcome: EvidenceOutcome,
        }
        #[derive(Deserialize)]
        #[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
        enum EvidenceOutcome {
            Draft {
                receipt: aifina_ports::BankDraftUploadReceipt,
            },
            Unknown,
            Unused {
                #[serde(rename = "fencedThrough")]
                #[expect(dead_code, reason = "present in Proxyma journal schema")]
                fenced_through: i64,
            },
        }
        let Ok(ev) = serde_json::from_value::<Evidence>(val) else {
            return unavailable("bank_status_invalid_evidence".to_owned());
        };
        if ev.org_id != *org_id {
            return unavailable("bank_status_org_mismatch".to_owned());
        }
        let poll = match ev.outcome {
            EvidenceOutcome::Draft { receipt } => BankStatusPollResult::DraftAccepted {
                event_id: format!("proxyma-draft-{}", ev.job_id),
                external_ref: receipt.bank_draft_id,
                observed_at_ms: receipt.uploaded_at_epoch_seconds.saturating_mul(1000),
            },
            EvidenceOutcome::Unknown => BankStatusPollResult::NoResult {
                event_id: format!("proxyma-unknown-{}", ev.job_id),
                observed_at_ms: 0,
            },
            EvidenceOutcome::Unused { .. } => BankStatusPollResult::Unavailable {
                reason: "fenced_unused_draft".to_owned(),
            },
        };
        return SourceDraftStatusEnvelope {
            job_id: ev.job_id.to_string(),
            attempt_key: active_attempt_key.to_owned(),
            order_version: active_order_version,
            poll,
        };
    }
    serde_json::from_value::<SourceDraftStatusEnvelope>(val)
        .unwrap_or_else(|_| unavailable("bank_status_invalid_envelope".to_owned()))
}

/// Context of the currently active handoff used to reject stale or foreign bank responses.
#[derive(Clone, Debug)]
pub(crate) struct ExpectedHandoffBinding<'a> {
    pub org_id: &'a OrgId,
    pub order_id: &'a PaymentId,
    pub job_id: &'a str,
    pub attempt_key: &'a str,
    pub order_version: i64,
    pub current_outcome: HandoffOutcome,
}

/// In-process journal of bank responses per `(org_id, order_id)` keyed by event ID.
#[derive(Debug, Default)]
pub(crate) struct BankStatusJournal {
    seen_events: BTreeSet<(String, String, String)>,
    logs_by_order: BTreeMap<(String, String), Vec<BankResponseEvent>>,
    external_ref_by_job: BTreeMap<(String, String), String>,
    last_kind_by_order: BTreeMap<(String, String), BankResponseKind>,
    reserve_owner_notified: BTreeSet<(String, String)>,
}

/// Verdict produced by [`BankStatusJournal::record_event`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EventDisposition {
    /// New matching event recorded; caller may transition reserve/view state.
    Applied,
    /// Exact duplicate event ID for the same order; idempotent no-op.
    Replayed,
    /// Event belonged to a different job, attempt key, or order version, or tried to regress terminal state.
    IgnoredStale,
}

impl BankStatusJournal {
    /// Validate and append a bank status event only when it matches the active handoff binding.
    pub(crate) fn record_event(
        &mut self,
        binding: &ExpectedHandoffBinding<'_>,
        event: BankResponseEvent,
    ) -> EventDisposition {
        let org = binding.org_id.as_str().to_owned();
        let ord = binding.order_id.as_str().to_owned();
        let order_key = (org.clone(), ord.clone());

        if event.order_id != ord
            || event.job_id != binding.job_id
            || event.attempt_key != binding.attempt_key
            || event.order_version != binding.order_version
        {
            return EventDisposition::IgnoredStale;
        }

        let seen_key = (org.clone(), ord, event.event_id.clone());
        if self.seen_events.contains(&seen_key) {
            return EventDisposition::Replayed;
        }

        if binding.current_outcome == HandoffOutcome::TerminalRejected {
            return EventDisposition::IgnoredStale;
        }

        let prev_kind = self.last_kind_by_order.get(&order_key).copied();
        if prev_kind == Some(BankResponseKind::DraftAccepted)
            && matches!(
                event.kind,
                BankResponseKind::NoResult | BankResponseKind::ManualReconcileRequired
            )
        {
            return EventDisposition::IgnoredStale;
        }

        self.seen_events.insert(seen_key);
        if let Some(ext_ref) = event.external_ref.as_deref().filter(|s| !s.is_empty()) {
            self.external_ref_by_job
                .insert((org, event.job_id.clone()), ext_ref.to_owned());
        }
        self.last_kind_by_order
            .insert(order_key.clone(), event.kind);
        self.logs_by_order.entry(order_key).or_default().push(event);
        EventDisposition::Applied
    }

    /// Record a poll-unavailability event that requires manual reconciliation without retry.
    pub(crate) fn record_manual_reconcile(
        &mut self,
        binding: &ExpectedHandoffBinding<'_>,
        reason: &str,
        observed_at_ms: i64,
    ) {
        let org = binding.org_id.as_str().to_owned();
        let ord = binding.order_id.as_str().to_owned();
        let key = (org.clone(), ord.clone());
        if self.last_kind_by_order.get(&key) == Some(&BankResponseKind::TerminalRejected) {
            return;
        }
        let seq = self.logs_by_order.get(&key).map_or(1, |v| v.len() + 1);
        let event = BankResponseEvent {
            event_id: format!("manual-{}-{seq}", binding.job_id),
            job_id: binding.job_id.to_owned(),
            external_ref: self
                .external_ref_by_job
                .get(&(org, binding.job_id.to_owned()))
                .cloned(),
            attempt_key: binding.attempt_key.to_owned(),
            order_id: ord,
            order_version: binding.order_version,
            kind: BankResponseKind::ManualReconcileRequired,
            reason: Some(reason.to_owned()),
            observed_at_ms,
        };
        self.last_kind_by_order
            .insert(key.clone(), BankResponseKind::ManualReconcileRequired);
        self.logs_by_order.entry(key).or_default().push(event);
    }

    /// Link an external bank reference observed in persistent storage to `job_id`
    /// without overwriting an already recorded bank response reference.
    pub(crate) fn link_external_ref(&mut self, org_id: &OrgId, job_id: &str, external_ref: &str) {
        if external_ref.trim().is_empty() {
            return;
        }
        self.external_ref_by_job
            .entry((org_id.as_str().to_owned(), job_id.to_owned()))
            .or_insert_with(|| external_ref.to_owned());
    }

    /// Mark that the reserve owner has been notified of a confirmed terminal rejection.
    pub(crate) fn mark_reserve_owner_notified(&mut self, org_id: &OrgId, order_id: &PaymentId) {
        self.reserve_owner_notified
            .insert((org_id.as_str().to_owned(), order_id.as_str().to_owned()));
    }

    /// Return whether the reserve owner has been notified for this order.
    pub(crate) fn is_reserve_owner_notified(&self, org_id: &OrgId, order_id: &PaymentId) -> bool {
        self.reserve_owner_notified
            .contains(&(org_id.as_str().to_owned(), order_id.as_str().to_owned()))
    }

    /// Return external reference linked to `job_id`, if known.
    pub(crate) fn external_ref(&self, org_id: &OrgId, job_id: &str) -> Option<String> {
        self.external_ref_by_job
            .get(&(org_id.as_str().to_owned(), job_id.to_owned()))
            .cloned()
    }

    /// Return last classified bank response kind for an order.
    pub(crate) fn last_kind(&self, org_id: &OrgId, order_id: &PaymentId) -> BankResponseKind {
        self.last_kind_by_order
            .get(&(org_id.as_str().to_owned(), order_id.as_str().to_owned()))
            .copied()
            .unwrap_or(BankResponseKind::NoResult)
    }

    /// Return chronological bank response events recorded for an order.
    pub(crate) fn events(&self, org_id: &OrgId, order_id: &PaymentId) -> Vec<BankResponseEvent> {
        self.logs_by_order
            .get(&(org_id.as_str().to_owned(), order_id.as_str().to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    /// Export durable status-journal entries scoped to `org_id`.
    pub(crate) fn export_org(&self, org_id: &OrgId) -> OrgStatusJournalSnapshot {
        let org = org_id.as_str();
        OrgStatusJournalSnapshot {
            seen_events: self
                .seen_events
                .iter()
                .filter(|(o, _, _)| o == org)
                .map(|(_, ord, ev)| (ord.clone(), ev.clone()))
                .collect(),
            logs_by_order: self
                .logs_by_order
                .iter()
                .filter(|((o, _), _)| o == org)
                .map(|((_, ord), logs)| (ord.clone(), logs.clone()))
                .collect(),
            external_ref_by_job: self
                .external_ref_by_job
                .iter()
                .filter(|((o, _), _)| o == org)
                .map(|((_, job), ext)| (job.clone(), ext.clone()))
                .collect(),
            last_kind_by_order: self
                .last_kind_by_order
                .iter()
                .filter(|((o, _), _)| o == org)
                .map(|((_, ord), kind)| (ord.clone(), *kind))
                .collect(),
            reserve_owner_notified: self
                .reserve_owner_notified
                .iter()
                .filter(|(o, _)| o == org)
                .map(|(_, ord)| ord.clone())
                .collect(),
        }
    }

    /// Import durable status-journal entries scoped to `org_id`.
    pub(crate) fn import_org(&mut self, org_id: &OrgId, snap: OrgStatusJournalSnapshot) {
        let org = org_id.as_str().to_owned();
        for (ord, ev) in snap.seen_events {
            self.seen_events.insert((org.clone(), ord, ev));
        }
        for (ord, logs) in snap.logs_by_order {
            self.logs_by_order.insert((org.clone(), ord), logs);
        }
        for (job, ext) in snap.external_ref_by_job {
            self.external_ref_by_job.insert((org.clone(), job), ext);
        }
        for (ord, kind) in snap.last_kind_by_order {
            self.last_kind_by_order.insert((org.clone(), ord), kind);
        }
        for ord in snap.reserve_owner_notified {
            self.reserve_owner_notified.insert((org.clone(), ord));
        }
    }
}

/// Serializable per-org snapshot of [`BankStatusJournal`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OrgStatusJournalSnapshot {
    pub seen_events: Vec<(String, String)>,
    pub logs_by_order: BTreeMap<String, Vec<BankResponseEvent>>,
    pub external_ref_by_job: BTreeMap<String, String>,
    pub last_kind_by_order: BTreeMap<String, BankResponseKind>,
    pub reserve_owner_notified: Vec<String>,
}
