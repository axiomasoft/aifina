//! Read-only TKS exchange history projection linking command key (`Q2`), submission (`S2`),
//! docflow, receipt stages, discrepancies, PDO receipt, and return snapshot (`R2`) (`J26a`).
//!
//! Strictly Dual-DB compatible over [`TaxStorePort`]: zero dialect-specific JSON SQL operators,
//! zero writes, zero outbound triggers, and zero re-signing requirements.

#[cfg(test)]
#[path = "tests/history_lookup.rs"]
mod tests;

use super::invalid;
use aifina_core::{ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use aifina_tax::ports::TaxStorePort;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Semantic query view key resolving the `Q -> S -> docflow -> stages -> R` chain.
pub const VIEW: &str = "ru.tks.history";

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoryFilter {
    #[serde(default)]
    attempt_key: Option<String>,
    #[serde(default)]
    submission_id: Option<TaxId>,
    #[serde(default)]
    return_id: Option<TaxId>,
}

fn binding_mismatch(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tks.binding_mismatch", detail).with_status(409)
}

fn not_found() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.tks.submission_not_found",
        "no submission history found for the requested key in this organization",
    )
    .with_status(404)
}

fn extract_attempt_key(payload_jcs: Option<&str>) -> Option<String> {
    let raw = payload_jcs.filter(|s| !s.trim().is_empty())?;
    let val: Value = serde_json::from_str(raw).ok()?;
    val.get("attemptKey")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

fn opt_field<'a>(row: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    row.get(key).map(String::as_str).filter(|s| !s.is_empty())
}

fn opt_i64(row: &BTreeMap<String, String>, key: &str) -> Option<i64> {
    opt_field(row, key).and_then(|s| s.parse::<i64>().ok())
}

/// Resolve `Q -> S -> docflow -> stages -> R` inside `ctx.org_id` without any write or egress.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let filter: HistoryFilter = if filters.trim().is_empty() {
        return Err(invalid(
            "history lookup requires attemptKey, submissionId, or returnId",
        ));
    } else {
        serde_json::from_str(filters).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        })?
    };

    if let Some(ref key) = filter.attempt_key
        && key.trim().is_empty()
    {
        return Err(invalid("attemptKey must not be empty"));
    }
    if filter.attempt_key.is_none() && filter.submission_id.is_none() && filter.return_id.is_none()
    {
        return Err(invalid(
            "history lookup requires attemptKey, submissionId, or returnId",
        ));
    }

    let org = ctx.org_id.as_str();
    let (sql, args) = if let Some(ref sub_id) = filter.submission_id {
        (
            "SELECT o.id AS submission_id, o.snapshot_id AS return_id, \
                    o.fns_authority_code, o.form_knd, o.artifact_sha256, \
                    d.id AS docflow_id, d.operator_name, d.operator_docflow_id, \
                    d.state AS raw_state, CAST(d.updated_at_ms AS TEXT) AS updated_at_ms, \
                    e.status AS outbox_status, e.payload_jcs AS outbox_payload_jcs \
               FROM ru_tax_submission_outbox o \
               JOIN ru_tks_docflow d ON d.org_id = o.org_id AND d.submission_id = o.id \
               LEFT JOIN sys_outbox e ON e.org_id = o.org_id AND e.event_id = o.id AND e.topic = 'ru.tks.signed_container' \
              WHERE o.org_id = $1 AND o.id = $2 \
              ORDER BY o.id ASC",
            vec![org.into(), sub_id.as_str().into()],
        )
    } else if filter.attempt_key.is_none() {
        let ret_id = filter
            .return_id
            .as_ref()
            .ok_or_else(|| invalid("missing selector"))?;
        (
            "SELECT o.id AS submission_id, o.snapshot_id AS return_id, \
                    o.fns_authority_code, o.form_knd, o.artifact_sha256, \
                    d.id AS docflow_id, d.operator_name, d.operator_docflow_id, \
                    d.state AS raw_state, CAST(d.updated_at_ms AS TEXT) AS updated_at_ms, \
                    e.status AS outbox_status, e.payload_jcs AS outbox_payload_jcs \
               FROM ru_tax_submission_outbox o \
               JOIN ru_tks_docflow d ON d.org_id = o.org_id AND d.submission_id = o.id \
               LEFT JOIN sys_outbox e ON e.org_id = o.org_id AND e.event_id = o.id AND e.topic = 'ru.tks.signed_container' \
              WHERE o.org_id = $1 AND o.snapshot_id = $2 \
              ORDER BY o.id ASC",
            vec![org.into(), ret_id.as_str().into()],
        )
    } else {
        (
            "SELECT o.id AS submission_id, o.snapshot_id AS return_id, \
                    o.fns_authority_code, o.form_knd, o.artifact_sha256, \
                    d.id AS docflow_id, d.operator_name, d.operator_docflow_id, \
                    d.state AS raw_state, CAST(d.updated_at_ms AS TEXT) AS updated_at_ms, \
                    e.status AS outbox_status, e.payload_jcs AS outbox_payload_jcs \
               FROM ru_tax_submission_outbox o \
               JOIN ru_tks_docflow d ON d.org_id = o.org_id AND d.submission_id = o.id \
               LEFT JOIN sys_outbox e ON e.org_id = o.org_id AND e.event_id = o.id AND e.topic = 'ru.tks.signed_container' \
              WHERE o.org_id = $1 \
              ORDER BY o.id ASC",
            vec![org.into()],
        )
    };

    let candidates = db.rows(sql, args).await?;
    let mut matched = Vec::new();
    for row in candidates {
        let attempt_key = extract_attempt_key(opt_field(&row, "outbox_payload_jcs"));
        let row_return_id = row.get("return_id").map(String::as_str).unwrap_or_default();

        if filter.submission_id.is_some() {
            if let Some(ref want_ret) = filter.return_id
                && row_return_id != want_ret.as_str()
            {
                return Err(binding_mismatch(
                    "submissionId belongs to a different returnId",
                ));
            }
            if let Some(ref want_key) = filter.attempt_key
                && attempt_key.as_deref() != Some(want_key.as_str())
            {
                return Err(binding_mismatch(
                    "submissionId does not match the requested attemptKey",
                ));
            }
            matched.push((row, attempt_key));
        } else if let Some(ref want_key) = filter.attempt_key {
            if attempt_key.as_deref() == Some(want_key.as_str()) {
                if let Some(ref want_ret) = filter.return_id
                    && row_return_id != want_ret.as_str()
                {
                    return Err(binding_mismatch(
                        "attemptKey belongs to a different returnId",
                    ));
                }
                matched.push((row, attempt_key));
            }
        } else {
            matched.push((row, attempt_key));
        }
    }

    if matched.is_empty() {
        return Err(not_found());
    }

    // Load PDO envelopes once per org so matching is exact JSON key equality (no LIKE/substring).
    let pdo_rows = db
        .rows(
            "SELECT payload_jcs FROM sys_outbox WHERE org_id = $1 AND topic = 'ru.tks.pdo'",
            vec![org.into()],
        )
        .await?;
    let mut pdo_by_sub: BTreeMap<String, Value> = BTreeMap::new();
    for p in pdo_rows {
        if let Some(raw) = opt_field(&p, "payload_jcs")
            && let Ok(val) = serde_json::from_str::<Value>(raw)
            && let Some(sub) = val.pointer("/pdo/submissionId").and_then(Value::as_str)
        {
            pdo_by_sub.insert(sub.to_owned(), val["pdo"].clone());
        }
    }

    let mut items = Vec::with_capacity(matched.len());
    for (row, attempt_key) in matched {
        let sub_id = row
            .get("submission_id")
            .ok_or_else(|| invalid("missing submission_id"))?;
        let docflow_id = row
            .get("docflow_id")
            .ok_or_else(|| invalid("missing docflow_id"))?;
        let raw_state = row
            .get("raw_state")
            .ok_or_else(|| invalid("missing state"))?;

        let event_rows = db
            .rows(
                "SELECT id, message_id, stage, evidence_status, \
                        CAST(schema_version AS TEXT) AS schema_version, \
                        evidence_sha256, evidence_ref, source_kind, reason_code, \
                        CAST(occurred_at_ms AS TEXT) AS occurred_at_ms, \
                        CAST(recorded_at_ms AS TEXT) AS recorded_at_ms \
                   FROM ru_tks_receipt_event \
                  WHERE org_id = $1 AND docflow_id = $2 \
                  ORDER BY occurred_at_ms ASC, recorded_at_ms ASC, id ASC",
                vec![org.into(), docflow_id.as_str().into()],
            )
            .await?;

        let mut confirmed_terminal: Option<String> = None;
        let mut confirmed_event_count: i64 = 0;
        let mut legacy_event_count: i64 = 0;
        let mut events = Vec::with_capacity(event_rows.len());
        for ev in &event_rows {
            let status = ev
                .get("evidence_status")
                .map(String::as_str)
                .unwrap_or_default();
            let stage = ev.get("stage").map(String::as_str).unwrap_or_default();
            let sha = opt_field(ev, "evidence_sha256");
            let eref = opt_field(ev, "evidence_ref");
            if status == "CONFIRMED_EVIDENCE" {
                confirmed_event_count += 1;
                if confirmed_terminal.is_none()
                    && matches!(stage, "ACCEPTED" | "REJECTED")
                    && sha.is_some()
                    && eref.is_some()
                {
                    confirmed_terminal = Some(stage.to_owned());
                }
            } else if status == "UNVERIFIED_LEGACY" {
                legacy_event_count += 1;
            }
            events.push(json!({
                "id": ev.get("id"),
                "messageId": ev.get("message_id"),
                "stage": stage,
                "evidenceStatus": status,
                "schemaVersion": opt_i64(ev, "schema_version"),
                "evidenceSha256": sha,
                "evidenceRef": eref,
                "sourceKind": opt_field(ev, "source_kind"),
                "reasonCode": opt_field(ev, "reason_code"),
                "occurredAtMs": opt_i64(ev, "occurred_at_ms"),
                "recordedAtMs": opt_i64(ev, "recorded_at_ms"),
            }));
        }

        let disc_rows = db
            .rows(
                "SELECT id, discrepancy_kind, original_attempt_key, existing_terminal_stage, \
                        incoming_stage, message_id, detail, \
                        CAST(recorded_at_ms AS TEXT) AS recorded_at_ms \
                   FROM ru_tks_receipt_discrepancy \
                  WHERE org_id = $1 AND (docflow_id = $2 OR submission_id = $3) \
                  ORDER BY recorded_at_ms ASC, id ASC",
                vec![
                    org.into(),
                    docflow_id.as_str().into(),
                    sub_id.as_str().into(),
                ],
            )
            .await?;
        let discrepancy_count = i64::try_from(disc_rows.len()).map_err(invalid)?;
        let discrepancies: Vec<Value> = disc_rows
            .iter()
            .map(|d| {
                json!({
                    "id": d.get("id"),
                    "discrepancyKind": d.get("discrepancy_kind"),
                    "originalAttemptKey": opt_field(d, "original_attempt_key"),
                    "existingTerminalStage": opt_field(d, "existing_terminal_stage"),
                    "incomingStage": d.get("incoming_stage"),
                    "messageId": d.get("message_id"),
                    "detail": d.get("detail"),
                    "recordedAtMs": opt_i64(d, "recorded_at_ms"),
                })
            })
            .collect();

        let evidence_status = if confirmed_terminal.is_some() {
            "CONFIRMED_EVIDENCE"
        } else if discrepancy_count > 0 {
            "CONFLICT_HOLD"
        } else {
            "UNVERIFIED_LEGACY"
        };
        let needs_reconciliation = raw_state == "SENT" && confirmed_terminal.is_none();

        items.push(json!({
            "attemptKey": attempt_key,
            "submissionId": sub_id,
            "returnId": row.get("return_id"),
            "fnsAuthorityCode": row.get("fns_authority_code"),
            "formKnd": row.get("form_knd"),
            "artifactSha256": row.get("artifact_sha256"),
            "docflowId": docflow_id,
            "operatorName": row.get("operator_name"),
            "operatorDocflowId": row.get("operator_docflow_id"),
            "rawState": raw_state,
            "confirmedTerminalStage": confirmed_terminal,
            "evidenceStatus": evidence_status,
            "needsReconciliation": needs_reconciliation,
            "outboxStatus": opt_field(&row, "outbox_status"),
            "updatedAtMs": opt_i64(&row, "updated_at_ms"),
            "confirmedEventCount": confirmed_event_count,
            "legacyEventCount": legacy_event_count,
            "discrepancyCount": discrepancy_count,
            "events": events,
            "discrepancies": discrepancies,
            "pdo": pdo_by_sub.get(sub_id.as_str()).cloned(),
        }));
    }

    canonicalize_jcs_string(&json!({
        "items": items,
        "checkedAtMs": now,
        "outboundTriggered": false,
        "signingRequired": false
    }))
    .map_err(invalid)
}
