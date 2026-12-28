//! Receipt v2 verification and replay-flag synchronization for sibling deal drafts (`C49a`).
//!
//! Aligns with C48b's `build_receipt_v2_jcs` schema (`additionalProperties: false`) while
//! keeping legacy v1 responses (`receipt.data = { invoiceId }`) intact for N-1 clients.

use crate::wire::{ResponseMeta, SuccessEnvelope};
use aifina_bridges::sibling::uuid_v7;
use aifina_core::{CommandReceiptId, DocumentId, ProblemDetails, TenantCtx};
use aifina_ports::CommandReceipt;
use serde_json::{Value, json};

/// Canonical C42b/C48b sibling draft receipt contract version.
pub(crate) const RECEIPT_SCHEMA_V2: &str = "2.0";

/// Closed field set matching `build_receipt_v2_jcs` (`additionalProperties: false`).
pub(crate) const RECEIPT_V2_FIELDS: &[&str] = &[
    "schemaVersion",
    "basisKeySha256",
    "dealId",
    "attemptKey",
    "bodyDigestSha256",
    "state",
    "documentVersion",
    "invoiceId",
    "cmdReceiptId",
    "idempotencyReplayed",
];

pub(crate) fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn receipt_mismatch(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.sibling.receipt_mismatch", detail.into()).with_status(409)
}

/// Validates a v2 sibling draft receipt against the closed C42b/C48b schema and ensures
/// `data.cmdReceiptId` agrees with `receipt.cmd_receipt_id` and `data.idempotencyReplayed`
/// agrees with `receipt.idempotency_replayed` (which matches `meta.idempotencyReplayed` and
/// the `X-Idempotency-Replayed` HTTP header).
pub(crate) fn validate_and_sync_receipt_v2(
    receipt: &mut CommandReceipt,
) -> Result<(), ProblemDetails> {
    if !(200..300).contains(&receipt.status_code) {
        return Err(receipt_mismatch(format!(
            "unexpected non-success status code {} for receiptV2",
            receipt.status_code
        )));
    }
    let obj = receipt
        .data
        .as_object_mut()
        .ok_or_else(|| receipt_mismatch("receiptV2 payload must be a JSON object"))?;
    if obj.len() != RECEIPT_V2_FIELDS.len()
        || !obj.keys().all(|k| RECEIPT_V2_FIELDS.contains(&k.as_str()))
    {
        return Err(receipt_mismatch(
            "receiptV2 payload does not match closed v2 field set",
        ));
    }
    if obj.get("schemaVersion").and_then(Value::as_str) != Some(RECEIPT_SCHEMA_V2) {
        return Err(receipt_mismatch("receiptV2 schemaVersion must be '2.0'"));
    }
    let basis = obj
        .get("basisKeySha256")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing basisKeySha256"))?;
    if !is_sha256_hex(basis) {
        return Err(receipt_mismatch(
            "receiptV2 basisKeySha256 must be lowercase 64-char hex",
        ));
    }
    let digest = obj
        .get("bodyDigestSha256")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing bodyDigestSha256"))?;
    if !is_sha256_hex(digest) {
        return Err(receipt_mismatch(
            "receiptV2 bodyDigestSha256 must be lowercase 64-char hex",
        ));
    }
    let deal_id = obj
        .get("dealId")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing dealId"))?;
    uuid_v7(deal_id).map_err(|_| receipt_mismatch("receiptV2 dealId must be a valid UUIDv7"))?;

    let attempt_key = obj
        .get("attemptKey")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing attemptKey"))?;
    if attempt_key.trim().is_empty() || attempt_key != attempt_key.trim() {
        return Err(receipt_mismatch(
            "receiptV2 attemptKey must be non-empty without surrounding whitespace",
        ));
    }
    let state = obj
        .get("state")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing state"))?;
    if state.trim().is_empty() {
        return Err(receipt_mismatch("receiptV2 state must be non-empty"));
    }
    let doc_ver = obj
        .get("documentVersion")
        .and_then(Value::as_i64)
        .ok_or_else(|| receipt_mismatch("receiptV2 documentVersion must be an integer"))?;
    if doc_ver < 1 {
        return Err(receipt_mismatch("receiptV2 documentVersion must be >= 1"));
    }
    let invoice_id = obj
        .get("invoiceId")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing invoiceId"))?;
    DocumentId::parse(invoice_id)
        .map_err(|_| receipt_mismatch("receiptV2 invoiceId must be a valid DocumentId"))?;

    let cmd_receipt_id_str = obj
        .get("cmdReceiptId")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing cmdReceiptId"))?;
    let parsed_rcp = CommandReceiptId::parse(cmd_receipt_id_str)
        .map_err(|_| receipt_mismatch("receiptV2 cmdReceiptId must be a valid CommandReceiptId"))?;
    if parsed_rcp != receipt.cmd_receipt_id {
        return Err(receipt_mismatch(
            "receiptV2 cmdReceiptId disagrees with envelope cmdReceiptId",
        ));
    }

    let body_replayed = obj
        .get("idempotencyReplayed")
        .and_then(Value::as_bool)
        .ok_or_else(|| receipt_mismatch("receiptV2 idempotencyReplayed must be a boolean"))?;
    if !receipt.idempotency_replayed && body_replayed {
        return Err(receipt_mismatch(
            "primary receipt cannot claim idempotencyReplayed=true",
        ));
    }
    // Stored primary receiptJCS carries idempotencyReplayed=false; synchronize on replay so
    // data.idempotencyReplayed, meta.idempotencyReplayed, and X-Idempotency-Replayed match.
    obj.insert(
        "idempotencyReplayed".to_owned(),
        json!(receipt.idempotency_replayed),
    );
    Ok(())
}

/// Validates and synchronizes `idempotencyReplayed: true` in a stored v2 sibling receipt JSON
/// replayed from PostgreSQL `cmd_receipt`. Supports both `SuccessEnvelope { data, meta }` and
/// bare C48b `receiptV2` objects. Leaves legacy v1 payloads (without `schemaVersion`) untouched.
#[cfg(test)]
pub(crate) fn rewrite_replayed_jcs_if_v2(stored_json: &str) -> Result<String, ProblemDetails> {
    let mut val: Value = serde_json::from_str(stored_json)
        .map_err(|_| receipt_mismatch("stored sibling receipt is not valid JSON"))?;
    let Some(root) = val.as_object_mut() else {
        return Ok(stored_json.to_owned());
    };
    let is_envelope = root.get("data").is_some_and(Value::is_object)
        && root.get("meta").is_some_and(Value::is_object);
    if is_envelope {
        let Some(version) = root
            .get("data")
            .and_then(|d| d.get("schemaVersion"))
            .cloned()
        else {
            return Ok(stored_json.to_owned());
        };
        if version.as_str() != Some(RECEIPT_SCHEMA_V2) {
            return Err(aifina_bridges::sibling::deal::unsupported_schema_version(
                format!("unsupported sibling receipt schemaVersion; expected {RECEIPT_SCHEMA_V2}"),
            ));
        }
        let meta_rcp = root
            .get("meta")
            .and_then(|m| m.get("cmdReceiptId"))
            .and_then(Value::as_str)
            .ok_or_else(|| receipt_mismatch("receiptV2 envelope missing meta.cmdReceiptId"))?
            .to_owned();
        let envelope_rcp = CommandReceiptId::parse(&meta_rcp)
            .map_err(|_| receipt_mismatch("receiptV2 envelope meta.cmdReceiptId is invalid"))?;
        let data = root
            .get("data")
            .cloned()
            .ok_or_else(|| receipt_mismatch("receiptV2 envelope missing data"))?;
        let mut fake = CommandReceipt {
            cmd_receipt_id: envelope_rcp,
            status_code: 201,
            idempotency_replayed: true,
            data,
        };
        validate_and_sync_receipt_v2(&mut fake)?;
        root.insert("data".to_owned(), fake.data);
        if let Some(meta) = root.get_mut("meta").and_then(Value::as_object_mut) {
            meta.insert("idempotencyReplayed".to_owned(), json!(true));
        }
        return aifina_core::canonicalize_jcs_string(&val)
            .map_err(|e| receipt_mismatch(format!("failed to canonicalize receiptV2: {e}")));
    }
    let Some(version) = root.get("schemaVersion").cloned() else {
        return Ok(stored_json.to_owned());
    };
    if version.as_str() != Some(RECEIPT_SCHEMA_V2) {
        return Err(aifina_bridges::sibling::deal::unsupported_schema_version(
            format!("unsupported sibling receipt schemaVersion; expected {RECEIPT_SCHEMA_V2}"),
        ));
    }
    let rcp_str = root
        .get("cmdReceiptId")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing cmdReceiptId"))?
        .to_owned();
    let envelope_rcp = CommandReceiptId::parse(&rcp_str)
        .map_err(|_| receipt_mismatch("receiptV2 cmdReceiptId is invalid"))?;
    let mut fake = CommandReceipt {
        cmd_receipt_id: envelope_rcp,
        status_code: 201,
        idempotency_replayed: true,
        data: val,
    };
    validate_and_sync_receipt_v2(&mut fake)?;
    aifina_core::canonicalize_jcs_string(&fake.data)
        .map_err(|e| receipt_mismatch(format!("failed to canonicalize receiptV2: {e}")))
}

/// Projects a v2 sibling draft request body onto its immutable business fields for the HTTP
/// idempotency fingerprint, excluding transport metadata such as `eventId`, `jti`, session IDs,
/// and delivery timestamps (`C49A-B2`, aligned with C48b `PgCommandBus` and `Z288`).
pub(crate) fn fingerprint_body_v2(body: &Value) -> Value {
    let attempt = body.get("attempt");
    json!({
        "schemaVersion": RECEIPT_SCHEMA_V2,
        "basisKeySha256": body.get("basisKeySha256").cloned().unwrap_or(Value::Null),
        "attempt": {
            "snapshotRevision": attempt.and_then(|a| a.get("snapshotRevision")).cloned().unwrap_or(Value::Null),
            "bodyDigestSha256": attempt.and_then(|a| a.get("bodyDigestSha256")).cloned().unwrap_or(Value::Null),
        },
        "document": body.get("document").cloned().unwrap_or(Value::Null),
    })
}

/// Validates a v2 sibling receipt JSON (`SuccessEnvelope` or bare C48b `receiptV2`), synchronizes
/// `data.idempotencyReplayed` and `meta.idempotencyReplayed` to `replayed`, and wraps bare C48b
/// `receiptV2` objects into `SuccessEnvelope` so HTTP primary and replay share one wire contract.
/// Legacy v1 payloads (without `schemaVersion`) are returned untouched.
pub(crate) fn normalize_http_receipt_jcs_if_v2(
    ctx: &TenantCtx,
    status_code: u16,
    stored_json: &str,
    replayed: bool,
) -> Result<String, ProblemDetails> {
    let mut val: Value = serde_json::from_str(stored_json)
        .map_err(|_| receipt_mismatch("stored sibling receipt is not valid JSON"))?;
    let Some(root) = val.as_object_mut() else {
        return Ok(stored_json.to_owned());
    };
    let is_envelope = root.get("data").is_some_and(Value::is_object)
        && root.get("meta").is_some_and(Value::is_object);
    if is_envelope {
        let Some(version) = root
            .get("data")
            .and_then(|d| d.get("schemaVersion"))
            .cloned()
        else {
            return Ok(stored_json.to_owned());
        };
        if version.as_str() != Some(RECEIPT_SCHEMA_V2) {
            return Err(aifina_bridges::sibling::deal::unsupported_schema_version(
                format!("unsupported sibling receipt schemaVersion; expected {RECEIPT_SCHEMA_V2}"),
            ));
        }
        let meta_rcp = root
            .get("meta")
            .and_then(|m| m.get("cmdReceiptId"))
            .and_then(Value::as_str)
            .ok_or_else(|| receipt_mismatch("receiptV2 envelope missing meta.cmdReceiptId"))?
            .to_owned();
        let envelope_rcp = CommandReceiptId::parse(&meta_rcp)
            .map_err(|_| receipt_mismatch("receiptV2 envelope meta.cmdReceiptId is invalid"))?;
        let data = root
            .get("data")
            .cloned()
            .ok_or_else(|| receipt_mismatch("receiptV2 envelope missing data"))?;
        let mut fake = CommandReceipt {
            cmd_receipt_id: envelope_rcp,
            status_code,
            idempotency_replayed: replayed,
            data,
        };
        validate_and_sync_receipt_v2(&mut fake)?;
        root.insert("data".to_owned(), fake.data);
        if let Some(meta) = root.get_mut("meta").and_then(Value::as_object_mut) {
            meta.insert("idempotencyReplayed".to_owned(), json!(replayed));
        }
        return aifina_core::canonicalize_jcs_string(&val)
            .map_err(|e| receipt_mismatch(format!("failed to canonicalize receiptV2: {e}")));
    }
    let Some(version) = root.get("schemaVersion").cloned() else {
        return Ok(stored_json.to_owned());
    };
    if version.as_str() != Some(RECEIPT_SCHEMA_V2) {
        return Err(aifina_bridges::sibling::deal::unsupported_schema_version(
            format!("unsupported sibling receipt schemaVersion; expected {RECEIPT_SCHEMA_V2}"),
        ));
    }
    let rcp_str = root
        .get("cmdReceiptId")
        .and_then(Value::as_str)
        .ok_or_else(|| receipt_mismatch("receiptV2 missing cmdReceiptId"))?
        .to_owned();
    let envelope_rcp = CommandReceiptId::parse(&rcp_str)
        .map_err(|_| receipt_mismatch("receiptV2 cmdReceiptId is invalid"))?;
    let mut fake = CommandReceipt {
        cmd_receipt_id: envelope_rcp.clone(),
        status_code,
        idempotency_replayed: replayed,
        data: val,
    };
    validate_and_sync_receipt_v2(&mut fake)?;
    let env = SuccessEnvelope {
        data: fake.data,
        meta: ResponseMeta {
            request_id: envelope_rcp.to_string(),
            cmd_receipt_id: Some(envelope_rcp.to_string()),
            policy_epoch: ctx.policy_epoch,
            idempotency_replayed: replayed,
            next_cursor: None,
        },
    };
    aifina_core::canonicalize_jcs_string(&env)
        .map_err(|e| receipt_mismatch(format!("failed to canonicalize receiptV2: {e}")))
}

/// Validates a primary `CommandReceipt` returned by a non-SQLite `CommandBus` for `deal::CREATE`
/// and encodes it into a canonical RFC 8785 JCS `SuccessEnvelope` before committing idempotency.
pub(crate) fn prepare_command_receipt_envelope_jcs(
    ctx: &TenantCtx,
    mut meta: ResponseMeta,
    mut receipt: CommandReceipt,
) -> Result<String, ProblemDetails> {
    if let Some(version) = receipt.data.get("schemaVersion") {
        if version.as_str() != Some(RECEIPT_SCHEMA_V2) {
            return Err(aifina_bridges::sibling::deal::unsupported_schema_version(
                format!("unsupported sibling receipt schemaVersion; expected {RECEIPT_SCHEMA_V2}"),
            ));
        }
        if receipt.idempotency_replayed {
            return Err(receipt_mismatch(
                "primary receipt cannot claim idempotencyReplayed=true",
            ));
        }
        validate_and_sync_receipt_v2(&mut receipt)?;
        meta.cmd_receipt_id = Some(receipt.cmd_receipt_id.to_string());
        meta.policy_epoch = ctx.policy_epoch;
        meta.idempotency_replayed = false;
    } else {
        let invoice = serde_json::from_value::<DocumentId>(receipt.data["invoiceId"].clone())
            .map_err(aifina_bridges::sibling::unavailable)?;
        receipt.data = json!({ "invoiceId": invoice });
        meta.cmd_receipt_id = Some(receipt.cmd_receipt_id.to_string());
        meta.policy_epoch = ctx.policy_epoch;
        meta.idempotency_replayed = false;
    }
    let env = SuccessEnvelope {
        data: receipt.data,
        meta,
    };
    aifina_core::canonicalize_jcs_string(&env)
        .map_err(|e| receipt_mismatch(format!("failed to canonicalize receiptV2: {e}")))
}

#[cfg(test)]
#[path = "sibling_deals_v2_tests.rs"]
mod tests;
