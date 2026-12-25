//! Native-bridge negotiation, channel availability, and rollback guard for
//! versioned interactive bank statement imports (B33a / B21).

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_treasury::adapters::bank::{command_ability, query_ability};
use aifina_treasury::statement_import::{
    ACCEPT_COMMAND, CANCEL_COMMAND, ClientChannel, INTERACTIVE_IMPORT_VERSION,
    ImportContractPolicy, LEGACY_IMPORT_COMMAND, LOOKUP_BY_INTENT_QUERY, READ_ATTEMPT_QUERY,
    READ_RECEIPT_QUERY, REQUEST_SYNC_COMMAND, STAGE_FILE_COMMAND, UNPROCESSED_REPORT_QUERY,
};
use serde_json::{Value, json};

/// Read-only projection exposing core import version, registry operations, and channel state.
pub(crate) const CAPABILITIES_VIEW: &str = "bank.statements.capabilities";

/// Returns the task-scoped rollback policy if installed by the host, else v2 enabled.
#[must_use]
pub(crate) fn active_policy() -> ImportContractPolicy {
    crate::BANK_IMPORT_POLICY
        .try_with(Clone::clone)
        .unwrap_or_else(|_| ImportContractPolicy::v2_enabled())
}

/// Returns `true` for versioned interactive bank statement write commands.
#[must_use]
pub(crate) fn is_v2_command(command_key: &str) -> bool {
    matches!(
        command_key,
        STAGE_FILE_COMMAND | REQUEST_SYNC_COMMAND | ACCEPT_COMMAND | CANCEL_COMMAND
    )
}

/// Returns `true` for versioned interactive bank statement read/recovery queries.
#[must_use]
pub(crate) fn is_v2_query(view_key: &str) -> bool {
    matches!(
        view_key,
        READ_ATTEMPT_QUERY | LOOKUP_BY_INTENT_QUERY | UNPROCESSED_REPORT_QUERY | READ_RECEIPT_QUERY
    )
}

fn extract_contract_version(payload: &Value) -> Result<&str, ProblemDetails> {
    match payload.get("contractVersion") {
        None => Ok(INTERACTIVE_IMPORT_VERSION),
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(ProblemDetails::from_code(
            "aifina.bank.unsupported_import_version",
            "contractVersion must be a string; fallbackToLegacy=false",
        )
        .with_status(426)),
    }
}

/// Pre-write guard executed on the native bridge before opening any SQLite write transaction.
///
/// Rejects unknown versions (`426`), disabled/rolled-back write announcements (`409`),
/// unimplemented contract commands (`501`), and online sync when no bank connector is bound (`503`).
/// Never falls back implicitly to [`LEGACY_IMPORT_COMMAND`].
pub(crate) fn guard_command(
    command_key: &str,
    payload: &Value,
    policy: &ImportContractPolicy,
    has_bank_connector: bool,
) -> Result<(), ProblemDetails> {
    if !is_v2_command(command_key) {
        return Ok(());
    }
    let requested = extract_contract_version(payload)?;
    policy.negotiate(ClientChannel::NativeBridge, requested, true)?;
    if command_key == CANCEL_COMMAND {
        return Err(ProblemDetails::from_code(
            "aifina.bank.command_not_supported",
            format!(
                "{CANCEL_COMMAND} is not implemented in this core build; fallbackToLegacy=false"
            ),
        )
        .with_status(501)
        .with_hint(
            "Check bank.statements.capabilities before dispatching; do not fall back to legacy import.",
        ));
    }
    if command_key == REQUEST_SYNC_COMMAND && !has_bank_connector {
        return Err(ProblemDetails::from_code(
            "aifina.bank.channel_unavailable",
            "bank sync channel is unavailable in this desktop profile; fallbackToLegacy=false",
        )
        .with_status(503)
        .with_hint(format!(
            "Use {STAGE_FILE_COMMAND} to import a statement file offline."
        )));
    }
    Ok(())
}

/// Read-side negotiation preserving historical lookup by key after rollback while rejecting unknown versions.
///
/// For downstream handlers whose strict `deny_unknown_fields` request DTO omits `contractVersion`,
/// strips the negotiated envelope field after validating it against `policy`.
pub(crate) fn guard_and_normalize_query<'a>(
    view_key: &str,
    filters_json: &'a str,
    policy: &ImportContractPolicy,
) -> Result<std::borrow::Cow<'a, str>, ProblemDetails> {
    if !is_v2_query(view_key) {
        return Ok(std::borrow::Cow::Borrowed(filters_json));
    }
    let mut parsed: Value = serde_json::from_str(filters_json).map_err(|e| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(400)
    })?;
    let requested = extract_contract_version(&parsed)?;
    policy.negotiate(ClientChannel::NativeBridge, requested, false)?;
    if view_key != READ_RECEIPT_QUERY
        && let Some(obj) = parsed.as_object_mut()
        && obj.remove("contractVersion").is_some()
    {
        return canonicalize_jcs_string(&parsed)
            .map(std::borrow::Cow::Owned)
            .map_err(|e| ProblemDetails::from_code("aifina.core.jcs_failed", e.to_string()));
    }
    Ok(std::borrow::Cow::Borrowed(filters_json))
}

/// Builds the canonical JCS capability report mapping registry operations to core version and channel state.
pub(crate) fn capabilities_json(
    policy: &ImportContractPolicy,
    has_bank_connector: bool,
) -> Result<String, ProblemDetails> {
    let v2_announced = policy
        .announced_versions
        .iter()
        .any(|v| v == INTERACTIVE_IMPORT_VERSION);
    let cmd_entry = |key: &str, implemented: bool, needs_worker: bool| {
        let available = implemented && v2_announced && (!needs_worker || has_bank_connector);
        let reason = if !implemented {
            Some("not_implemented_in_core")
        } else if !v2_announced {
            Some("version_disabled_by_rollback")
        } else if needs_worker && !has_bank_connector {
            Some("bank_worker_unavailable")
        } else {
            None
        };
        json!({
            "ability": command_ability(key),
            "implemented": implemented,
            "available": available,
            "requiresBankWorker": needs_worker,
            "unavailableReason": reason,
        })
    };
    let qry_entry = |key: &str| {
        json!({
            "ability": query_ability(key),
            "implemented": true,
            "available": true,
            "readOnlyHistorical": !v2_announced,
        })
    };
    let doc = json!({
        "coreVersion": env!("CARGO_PKG_VERSION"),
        "channel": "NATIVE_BRIDGE",
        "contractVersion": INTERACTIVE_IMPORT_VERSION,
        "announcedVersions": policy.announced_versions,
        "lastConfirmedVersion": policy.last_confirmed_version,
        "bankWorkerAvailable": has_bank_connector,
        "fileImportAvailable": v2_announced,
        "legacyImportCommand": LEGACY_IMPORT_COMMAND,
        "fallbackToLegacy": false,
        "commands": {
            (STAGE_FILE_COMMAND): cmd_entry(STAGE_FILE_COMMAND, true, false),
            (REQUEST_SYNC_COMMAND): cmd_entry(REQUEST_SYNC_COMMAND, true, true),
            (ACCEPT_COMMAND): cmd_entry(ACCEPT_COMMAND, true, false),
            (CANCEL_COMMAND): cmd_entry(CANCEL_COMMAND, false, false),
        },
        "queries": {
            (READ_ATTEMPT_QUERY): qry_entry(READ_ATTEMPT_QUERY),
            (LOOKUP_BY_INTENT_QUERY): qry_entry(LOOKUP_BY_INTENT_QUERY),
            (UNPROCESSED_REPORT_QUERY): qry_entry(UNPROCESSED_REPORT_QUERY),
            (READ_RECEIPT_QUERY): qry_entry(READ_RECEIPT_QUERY),
        },
    });
    canonicalize_jcs_string(&doc)
        .map_err(|e| ProblemDetails::from_code("aifina.core.jcs_failed", e.to_string()))
}
