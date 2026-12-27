//! Monotonic operator event progression and history reconstruction without schema changes.
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use aifina_tax::ports::TaxStorePort;
use serde_json::{Value, json};

/// Organization operator event history projection.
pub const HISTORY: &str = "edo.history";

/// Lifecycle rank used to prevent late replays from overwriting terminal or discrepancy outcomes.
///
/// Equal-rank distinct outcomes on the same entity require explicit reconciliation (`409`).
#[must_use]
pub(crate) fn state_rank(state: &str) -> Option<(u8, &'static str)> {
    match state {
        "IN_RECEIVED_RAW" | "QUEUED" => Some((0, "received")),
        "OPERATOR_ACCEPTED" | "DELIVERED" | "DELIVERY_CONFIRMED" | "OUT_DELIVERED" => {
            Some((1, "accepted"))
        }
        "QUARANTINED_BY_OPERATOR" | "IN_HOLD_MCHD_2007" => Some((2, "quarantined")),
        "DISCREPANCY" | "CLARIFY_REQUESTED" | "US2999" => Some((2, "discrepancy")),
        "FINAL_REJECTED" | "REJECTED" => Some((3, "rejected")),
        "ANNULLED" | "CANCELLED" => Some((3, "annulled")),
        _ => None,
    }
}

/// Resolves the next persisted `edo_state` for a single envelope entity.
///
/// - Identical state is idempotent.
/// - Higher rank advances the entity lifecycle.
/// - Lower rank (late delivery confirmation replay) preserves the existing terminal/discrepancy state.
/// - Equal rank with different state, or an unknown state, fails closed with `409 aifina.edo.ambiguous_order`.
pub(crate) fn resolve_next_state(
    previous: Option<&str>,
    incoming: &str,
) -> Result<String, ProblemDetails> {
    let Some(prev) = previous.filter(|s| !s.is_empty()) else {
        return if state_rank(incoming).is_some() {
            Ok(incoming.to_owned())
        } else {
            Err(ProblemDetails::from_code(
                "aifina.edo.ambiguous_order",
                format!("unknown operator event state '{incoming}'; reconcile with source"),
            )
            .with_status(409))
        };
    };
    if prev == incoming {
        return Ok(prev.to_owned());
    }
    let (Some((prev_rank, _)), Some((inc_rank, _))) = (state_rank(prev), state_rank(incoming))
    else {
        return Err(ProblemDetails::from_code(
            "aifina.edo.ambiguous_order",
            format!("ambiguous operator event order between '{prev}' and '{incoming}'"),
        )
        .with_status(409));
    };
    if inc_rank > prev_rank {
        Ok(incoming.to_owned())
    } else if inc_rank < prev_rank {
        // Late replay never overwrites a rejection, discrepancy, or annulment.
        Ok(prev.to_owned())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.edo.ambiguous_order",
            format!(
                "conflicting equal-rank operator outcomes '{prev}' and '{incoming}'; reconcile with source"
            ),
        )
        .with_status(409))
    }
}

fn parse_refs(raw: Option<&str>) -> Result<Vec<String>, ProblemDetails> {
    serde_json::from_str(raw.unwrap_or("[]")).map_err(super::edo_commands::invalid)
}

/// Reconstruct ordered operator event history, titles, receipts, and delivery jobs.
///
/// Operator notifications never mutate ledger entries or enqueue outbound deliveries.
pub async fn reconstruct(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    super::edo_commands::mailbox_scope(db, ctx, || {
        ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "history requires organization-wide visibility",
        )
        .with_status(403)
    })
    .await?;
    let org = ctx.org_id.as_str();
    let doc_filter = filters
        .get("documentId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let rows = if let Some(doc_id) = doc_filter {
        db.rows(
            "SELECT e.id,e.operator_code,e.box_id,e.document_id,e.counterparty_participant_id,e.message_id,e.entity_id,a.edo_state,a.custody_refs_jcs \
             FROM doc_edo_envelope e \
             LEFT JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id \
             WHERE e.org_id=$1 AND e.document_id=$2 \
             ORDER BY e.id ASC LIMIT 200",
            vec![org.into(), doc_id.into()],
        )
        .await?
    } else {
        db.rows(
            "SELECT e.id,e.operator_code,e.box_id,e.document_id,e.counterparty_participant_id,e.message_id,e.entity_id,a.edo_state,a.custody_refs_jcs \
             FROM doc_edo_envelope e \
             LEFT JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id \
             WHERE e.org_id=$1 \
             ORDER BY e.id ASC LIMIT 200",
            vec![org.into()],
        )
        .await?
    };

    // Load recorded operator event timestamps from durable delivery records (no schema change).
    let effect_rows = db
        .rows(
            "SELECT effect_jcs FROM doc_edo_delivery WHERE org_id=$1 ORDER BY id ASC LIMIT 200",
            vec![org.into()],
        )
        .await?;
    let mut timeline_by_env: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    for erow in effect_rows {
        let Ok(eff) = serde_json::from_str::<super::edo_commands::Effect>(
            erow.get("effect_jcs").map_or("", String::as_str),
        ) else {
            continue;
        };
        for ev in eff.history_events.unwrap_or_default() {
            timeline_by_env
                .entry(ev.envelope_id)
                .or_default()
                .push(json!({
                    "state": ev.state,
                    "occurredAt": ev.occurred_at,
                }));
        }
    }

    let mut events = Vec::with_capacity(rows.len());
    let mut titles = Vec::new();
    let mut max_rank: Option<(u8, String)> = None;
    let mut ambiguous = false;
    let mut has_unknown = false;
    let mut recipient: Option<String> = None;
    let mut raw_original_ref: Option<String> = None;
    let mut fallback_original_ref: Option<String> = None;
    let mut distinct_doc_id: Option<String> = None;
    let mut multiple_docs = false;
    let row_count = rows.len();

    for row in rows {
        let state = row.get("edo_state").map_or("", String::as_str);
        let refs = parse_refs(row.get("custody_refs_jcs").map(String::as_str))?;
        if let Some(first_ref) = refs.iter().find(|r| !r.is_empty()) {
            if state == "IN_RECEIVED_RAW" && raw_original_ref.is_none() {
                raw_original_ref = Some(first_ref.clone());
            } else if fallback_original_ref.is_none() {
                fallback_original_ref = Some(first_ref.clone());
            }
        }
        if let Some(row_doc) = row.get("document_id").filter(|s| !s.is_empty()) {
            match &distinct_doc_id {
                None => distinct_doc_id = Some(row_doc.clone()),
                Some(existing) if existing != row_doc => multiple_docs = true,
                _ => {}
            }
        }
        let info = state_rank(state);
        if info.is_none() && !state.is_empty() {
            has_unknown = true;
            ambiguous = true;
        }
        if let Some((rank, _)) = info {
            match &max_rank {
                None => max_rank = Some((rank, state.to_owned())),
                Some((best_rank, _)) if rank > *best_rank => {
                    max_rank = Some((rank, state.to_owned()));
                    // Never clear ambiguity caused by an unknown status row on the same document.
                    ambiguous = has_unknown;
                }
                Some((best_rank, best_state)) if rank == *best_rank && best_state != state => {
                    // Two distinct states at the same highest rank (e.g. FINAL_REJECTED and ANNULLED)
                    // across events on one document require reconciliation rather than guessing.
                    ambiguous = true;
                }
                _ => {}
            }
        }
        let participant = row
            .get("counterparty_participant_id")
            .cloned()
            .unwrap_or_default();
        if recipient.is_none() && !participant.is_empty() {
            recipient = Some(participant.clone());
        }
        let env_history = timeline_by_env.get(&row["id"]).cloned().unwrap_or_default();
        let occurred_at = env_history
            .last()
            .and_then(|v| v.get("occurredAt"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if !refs.is_empty() {
            titles.push(json!({
                "envelopeId": row["id"],
                "entityId": row["entity_id"],
                "participant": participant,
                "custodyRefs": refs,
                "state": state,
                "occurredAt": occurred_at,
            }));
        }
        events.push((
            info.map_or(u8::MAX, |(r, _)| r),
            row["id"].clone(),
            json!({
                "envelopeId": row["id"],
                "operatorCode": row["operator_code"],
                "boxId": row["box_id"],
                "documentId": row.get("document_id").filter(|s| !s.is_empty()),
                "participant": participant,
                "messageId": row["message_id"],
                "entityId": row["entity_id"],
                "state": state,
                "kind": info.map_or("unknown", |(_, k)| k),
                "rank": info.map(|(r, _)| r),
                "custodyRefs": refs,
                "occurredAt": occurred_at,
                "eventHistory": env_history,
            }),
        ));
    }
    events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let receipts: Vec<Value> = events.into_iter().map(|(_, _, v)| v).collect();

    let delivery_page = super::edo_commands::deliveries(db, ctx, &json!({})).await?;
    let deliveries = if let Some(doc_id) = doc_filter {
        let filtered: Vec<Value> = delivery_page
            .data
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d.get("documentId").and_then(Value::as_str) == Some(doc_id))
            .cloned()
            .collect();
        json!(filtered)
    } else {
        delivery_page.data
    };

    let target_doc_id = doc_filter
        .map(str::to_owned)
        .or_else(|| if multiple_docs { None } else { distinct_doc_id });
    let scan_ref = if let Some(doc_id) = target_doc_id.as_deref() {
        db.rows(
            "SELECT s3_key FROM doc_attachment WHERE org_id=$1 AND document_id=$2 \
             ORDER BY created_at ASC, id ASC LIMIT 1",
            vec![org.into(), doc_id.into()],
        )
        .await?
        .into_iter()
        .next()
        .and_then(|r| r.get("s3_key").cloned())
        .filter(|s| !s.is_empty())
    } else {
        None
    };
    let original_ref = raw_original_ref.or(fallback_original_ref);
    let printed_view_ref = target_doc_id
        .as_deref()
        .filter(|_| row_count > 0)
        .map(|doc_id| format!("/api/v1/docs/primary/{doc_id}/render-pdf"));

    let requires_reconciliation = ambiguous || has_unknown;
    let effective_state = if requires_reconciliation {
        None
    } else {
        max_rank.map(|(_, s)| s)
    };
    Ok(QueryPage {
        data: json!({
            "documentId": doc_filter,
            "recipient": recipient,
            "effectiveState": effective_state,
            "requiresReconciliation": requires_reconciliation,
            "titles": titles,
            "receipts": receipts,
            "deliveries": deliveries,
            "originalRef": original_ref,
            "scanRef": scan_ref,
            "printedViewRef": printed_view_ref,
            "ledgerEffectsFromNotifications": 0,
            "postingRequiresSeparateCommand": true,
        }),
        next_cursor: None,
    })
}

#[cfg(test)]
#[path = "edo_history_tests.rs"]
mod tests;
