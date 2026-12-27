//! B38 financial-action-result v1 recovery and compatibility enforcement for the native bridge.
#![forbid(unsafe_code)]

use aifina_core::{
    ActorKind, CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_ports::CommandEnvelope;
use aifina_store_sqlite::{
    rusqlite::{Connection, OptionalExtension, params},
    standalone_db_opener::SqliteLifecycleHost,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Metadata view key exposed through `query_metadata` for B38 outcome recovery.
pub(crate) const VIEW_KEY: &str = "core.action_result.read";
/// B38 contract version supported by this bridge.
pub(crate) const CONTRACT_VERSION: &str = "1";
/// Core contract implementation version reported in compatibility probes.
pub(crate) const CORE_VERSION: &str = "1.0";
const META_TABLE: &str = "local_action_attempt_meta";

tokio::task_local! {
    /// Optional client contract version bound around a bridge command or recovery query.
    pub(crate) static SCOPED_CLIENT_VERSION: String;
    /// Optional rollback write gate disabling new `ledger.month_close.run` writes while preserving replay/reads.
    pub(crate) static SCOPED_MONTH_CLOSE_WRITE_ENABLED: bool;
}

/// Returns whether new `ledger.month_close.run` writes are currently enabled (defaults to `true`).
pub(crate) fn month_close_write_enabled() -> bool {
    SCOPED_MONTH_CLOSE_WRITE_ENABLED
        .try_with(|v| *v)
        .unwrap_or(true)
}

/// Returns the active client contract version, defaulting to `"1.0"` for existing callers.
pub(crate) fn active_client_version() -> String {
    SCOPED_CLIENT_VERSION
        .try_with(Clone::clone)
        .unwrap_or_else(|_| CORE_VERSION.to_owned())
}

/// Compatibility classification matching `contracts/schemas/financial-action-result.v1.schema.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompatibilityDecision {
    pub(crate) mode: &'static str,
    pub(crate) write_allowed: bool,
    pub(crate) read_allowed: bool,
    pub(crate) action_prompt: Option<&'static str>,
}

/// Evaluates compatibility between a client contract version and core `1.0`.
#[must_use]
pub(crate) fn evaluate_compatibility(client_version: &str) -> CompatibilityDecision {
    match client_version.trim() {
        "1" | "1.0" => CompatibilityDecision {
            mode: "new_client_new_core",
            write_allowed: true,
            read_allowed: true,
            action_prompt: None,
        },
        "0.9" => CompatibilityDecision {
            mode: "old_client_new_core",
            write_allowed: false,
            read_allowed: true,
            action_prompt: Some("read prior outcome allowed; upgrade client for new writes"),
        },
        _ => CompatibilityDecision {
            mode: "incompatible_client_core",
            write_allowed: false,
            read_allowed: false,
            action_prompt: Some("use supported client entry for contract v1"),
        },
    }
}

/// Rejects writes from old or incompatible clients without repeating effects and points to read path.
pub(crate) fn enforce_write_compatibility(
    client_version: &str,
    attempt_key: &str,
) -> Result<(), ProblemDetails> {
    let compat = evaluate_compatibility(client_version);
    if compat.write_allowed {
        return Ok(());
    }
    let prompt = compat
        .action_prompt
        .unwrap_or("use supported client entry for contract v1");
    Err(ProblemDetails::from_code(
        "aifina.contract.incompatible_version",
        format!(
            "clientVersion '{client_version}' is not allowed to write against core '{CORE_VERSION}' (mode={}, attemptKey={attempt_key}, readAllowed={})",
            compat.mode, compat.read_allowed
        ),
    )
    .with_status(426)
    .with_hint(format!("{prompt}; readPath={VIEW_KEY}")))
}

/// Computes canonical `sha256:<64-hex>` intent digest from RFC 8785 JCS payload bytes.
#[must_use]
pub(crate) fn intent_digest(payload_jcs: &str) -> String {
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(payload_jcs.as_bytes()))
    )
}

/// Ensures the additive B38 binding metadata table exists on writable SQLite stores.
pub(crate) fn ensure_meta_table(conn: &Connection) -> Result<(), ProblemDetails> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_action_attempt_meta (
            org_id TEXT NOT NULL,
            idempotency_key TEXT NOT NULL,
            cmd_receipt_id TEXT NOT NULL,
            command_type TEXT NOT NULL,
            actor_id TEXT NOT NULL,
            role_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            policy_epoch INTEGER NOT NULL,
            contract_version TEXT NOT NULL,
            client_version TEXT NOT NULL,
            intent_digest TEXT NOT NULL,
            expected_version INTEGER,
            new_version INTEGER NOT NULL,
            committed_at_utc_ms INTEGER NOT NULL,
            PRIMARY KEY (org_id, idempotency_key)
        ) STRICT;",
    )
    .map_err(|e| {
        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
            .with_status(500)
    })
}

fn meta_table_exists(conn: &Connection) -> Result<bool, ProblemDetails> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [META_TABLE],
        |r| r.get::<_, bool>(0),
    )
    .map_err(|e| {
        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()).with_status(500)
    })
}

#[derive(Debug)]
struct AttemptMetaRow {
    cmd_receipt_id: String,
    command_type: String,
    actor_id: String,
    role_id: String,
    session_id: String,
    policy_epoch: u64,
    contract_version: String,
    client_version: String,
    intent_digest: String,
    new_version: i64,
    committed_at_utc_ms: i64,
}

fn load_attempt_meta(
    conn: &Connection,
    org_id: &str,
    idempotency_key: &str,
) -> Result<Option<AttemptMetaRow>, ProblemDetails> {
    if !meta_table_exists(conn)? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT cmd_receipt_id, command_type, actor_id, role_id, session_id, policy_epoch,
                contract_version, client_version, intent_digest, new_version, committed_at_utc_ms
         FROM local_action_attempt_meta
         WHERE org_id = ?1 AND idempotency_key = ?2",
        params![org_id, idempotency_key],
        |r| {
            let epoch_i64: i64 = r.get(5)?;
            Ok(AttemptMetaRow {
                cmd_receipt_id: r.get(0)?,
                command_type: r.get(1)?,
                actor_id: r.get(2)?,
                role_id: r.get(3)?,
                session_id: r.get(4)?,
                policy_epoch: u64::try_from(epoch_i64).unwrap_or(0),
                contract_version: r.get(6)?,
                client_version: r.get(7)?,
                intent_digest: r.get(8)?,
                new_version: r.get(9)?,
                committed_at_utc_ms: r.get(10)?,
            })
        },
    )
    .optional()
    .map_err(|e| {
        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()).with_status(500)
    })
}

/// Persists B38 binding metadata inside the same SQLite immediate transaction as `local_cmd_receipt`.
#[expect(
    clippy::too_many_arguments,
    reason = "B38 metadata binds org, actor, role, session, epoch, contract version, digest, and receipt atomically"
)]
pub(crate) fn record_attempt_meta(
    conn: &Connection,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    receipt_payload_jcs: &str,
    expected_version: Option<i64>,
    new_version: i64,
    client_version: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    ensure_meta_table(conn)?;
    let epoch_i64 = i64::try_from(ctx.policy_epoch).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "policyEpoch exceeds i64",
        )
        .with_status(400)
    })?;
    let digest = intent_digest(receipt_payload_jcs);
    conn.execute(
        "INSERT INTO local_action_attempt_meta
         (org_id, idempotency_key, cmd_receipt_id, command_type, actor_id, role_id, session_id,
          policy_epoch, contract_version, client_version, intent_digest, expected_version,
          new_version, committed_at_utc_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            ctx.org_id.as_str(),
            &cmd.idempotency_key,
            ctx.correlation_id.as_str(),
            &cmd.command_key,
            ctx.actor_id.as_str(),
            &ctx.active_role_id,
            ctx.session_id.as_str(),
            epoch_i64,
            CONTRACT_VERSION,
            client_version,
            digest,
            expected_version,
            new_version,
            now_ms,
        ],
    )
    .map_err(|e| {
        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
            .with_status(500)
    })?;
    Ok(())
}

/// Verifies org, role, policy epoch, action, and payload digest on receipt replay.
pub(crate) fn verify_replay_binding(
    conn: &Connection,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    receipt_payload_jcs: &str,
) -> Result<(), ProblemDetails> {
    let Some(meta) = load_attempt_meta(conn, ctx.org_id.as_str(), &cmd.idempotency_key)? else {
        return Ok(());
    };
    if meta.policy_epoch != ctx.policy_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_revoked",
            "details withheld after policy_epoch change",
        )
        .with_status(403));
    }
    if meta.role_id != ctx.active_role_id {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "role does not match original attempt binding",
        )
        .with_status(403));
    }
    if meta.actor_id != ctx.actor_id.as_str() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "actor does not match original attempt binding",
        )
        .with_status(403));
    }
    if meta.command_type != cmd.command_key
        || meta.intent_digest != intent_digest(receipt_payload_jcs)
    {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.payload_mismatch",
            "Idempotency-Key was already committed with a different action or payload digest",
        )
        .with_status(409));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActionResultFilter {
    attempt_key: String,
    #[serde(default)]
    client_version: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    intent_digest: Option<String>,
    #[serde(default)]
    expected_policy_epoch: Option<u64>,
    #[serde(default)]
    expected_session_id: Option<String>,
    #[serde(default)]
    prior_attempt_key: Option<String>,
}

fn actor_kind_wire(kind: ActorKind) -> &'static str {
    match kind {
        ActorKind::Human => "human",
        ActorKind::Ai => "ai_assistant",
        ActorKind::Service => "system_worker",
    }
}

fn is_valid_wire_money(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    obj.len() == 2
        && obj
            .get("minor")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        && obj
            .get("currency")
            .and_then(Value::as_str)
            .is_some_and(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()))
}

fn is_prefixed_ulid(s: &str) -> bool {
    let Some((prefix, rest)) = s.split_once('_') else {
        return false;
    };
    prefix.len() == 3
        && prefix.bytes().all(|b| b.is_ascii_lowercase())
        && rest.len() == 26
        && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn bank_draft_status(
    conn: &Connection,
    org_id: &str,
    idempotency_key: &str,
    aggregate_id: &str,
) -> (
    Option<String>,
    &'static str,
    &'static str,
    &'static str,
    bool,
    bool,
) {
    let job: Option<(String, String, i64)> = conn
        .query_row(
            "SELECT id, state, dispatch_until_ms FROM bnk_sync_job
             WHERE org_id = ?1 AND request_key = ?2 AND job_kind = 'DRAFT' LIMIT 1",
            params![org_id, idempotency_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()
        .flatten();
    let order_state: Option<String> = conn
        .query_row(
            "SELECT state FROM bnk_payment_order_58n WHERE org_id = ?1 AND id = ?2 LIMIT 1",
            params![org_id, aggregate_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let job_id = job.as_ref().map(|(id, _, _)| id.clone());
    match (
        job.as_ref().map(|(_, s, _)| s.as_str()),
        job.as_ref().map(|(_, _, u)| *u),
        order_state.as_deref(),
    ) {
        (Some("DISPATCHING"), _, _) => (
            job_id,
            "unknown_outcome",
            "queued",
            "unconfirmed",
            false,
            false,
        ),
        (Some("QUEUED"), Some(u), _) if u != 0 => (
            job_id,
            "unknown_outcome",
            "queued",
            "unconfirmed",
            false,
            false,
        ),
        (Some("DONE"), _, Some("EXPORTED_FOR_HUMAN_SIGN_IN_BANK")) => {
            (job_id, "queued", "queued", "unconfirmed", false, false)
        }
        (Some("QUEUED"), _, _) => (job_id, "queued", "queued", "unconfirmed", false, false),
        _ => (
            job_id,
            "unknown_outcome",
            "queued",
            "unconfirmed",
            false,
            false,
        ),
    }
}

/// Reads a committed local receipt and formats a strict B38 `financial-action-result.v1` envelope.
pub(crate) async fn read_action_result(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    filters_jcs: &str,
    has_bank_connector: bool,
    has_ukep_connector: bool,
) -> Result<String, ProblemDetails> {
    let filter: ActionResultFilter = serde_json::from_str(filters_jcs).map_err(|e| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(400)
    })?;
    super::receipts::validate_key(&filter.attempt_key)?;

    let client_version = filter
        .client_version
        .as_deref()
        .map(str::to_owned)
        .unwrap_or_else(active_client_version);
    let compat = evaluate_compatibility(&client_version);
    if !compat.read_allowed {
        return Err(ProblemDetails::from_code(
            "aifina.contract.incompatible_version",
            format!(
                "clientVersion '{client_version}' is incompatible with core '{CORE_VERSION}' (mode={}, writeAllowed=false, readAllowed=false, attemptKey={})",
                compat.mode, filter.attempt_key
            ),
        )
        .with_status(426)
        .with_hint(format!(
            "{}; readPath={VIEW_KEY}",
            compat
                .action_prompt
                .unwrap_or("use supported client entry for contract v1")
        )));
    }

    if let Some(expected_epoch) = filter.expected_policy_epoch
        && expected_epoch != ctx.policy_epoch
    {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_revoked",
            "details withheld after policy_epoch change",
        )
        .with_status(403));
    }

    let attempt_key = filter.attempt_key.clone();
    let expected_action = filter.action.clone();
    let expected_digest = filter.intent_digest.clone();
    let expected_session = filter.expected_session_id.clone();
    let prior_attempt_key = filter.prior_attempt_key.clone();
    let read_err = |e: aifina_store_sqlite::standalone_db_opener::SqliteOpenError| {
        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()).with_status(500)
    };

    host.with_tenant_reader(ctx, read_err, move |conn, ctx| {
        let receipt = conn
            .query_row(
                "SELECT cmd_receipt_id, aggregate_id, new_version, command_type, payload_jcs,
                        committed_at_utc_ms, result_jcs
                 FROM local_cmd_receipt
                 WHERE org_id = ?1 AND idempotency_key = ?2",
                params![ctx.org_id.as_str(), &attempt_key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, Option<String>>(6)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| {
                ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                    .with_status(500)
            })?;
        let Some((
            receipt_id_raw,
            aggregate_id,
            new_version,
            command_type,
            payload_jcs,
            committed_at_utc_ms,
            result_jcs,
        )) = receipt
        else {
            return Err(ProblemDetails::from_code(
                "aifina.action_result.not_found",
                "no committed result found for attemptKey in current organization",
            )
            .with_status(404));
        };

        let meta = load_attempt_meta(conn, ctx.org_id.as_str(), &attempt_key)?;
        if let Some(ref m) = meta {
            if m.policy_epoch != ctx.policy_epoch {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_revoked",
                    "details withheld after policy_epoch change",
                )
                .with_status(403));
            }
            if m.role_id != ctx.active_role_id {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "role does not match original attempt binding",
                )
                .with_status(403));
            }
            if m.actor_id != ctx.actor_id.as_str() {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "actor does not match original attempt binding",
                )
                .with_status(403));
            }
            if expected_session
                .as_deref()
                .is_some_and(|s| s != m.session_id)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.session_mismatch",
                    "confirmation proof cannot transfer to another session",
                )
                .with_status(403));
            }
        } else if expected_session
            .as_deref()
            .is_some_and(|s| s != ctx.session_id.as_str())
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.session_mismatch",
                "confirmation proof cannot transfer to another session",
            )
            .with_status(403));
        }

        let digest = meta
            .as_ref()
            .map_or_else(|| intent_digest(&payload_jcs), |m| m.intent_digest.clone());
        if expected_action
            .as_deref()
            .is_some_and(|a| a != command_type)
        {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "attemptKey is bound to a different command action",
            )
            .with_status(409));
        }
        if expected_digest.as_deref().is_some_and(|d| d != digest) {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "attemptKey is bound to a different payload intentDigest",
            )
            .with_status(409));
        }

        let receipt_id = meta
            .as_ref()
            .map_or(receipt_id_raw.as_str(), |m| m.cmd_receipt_id.as_str());
        let valid_receipt_id = CommandReceiptId::parse(receipt_id)
            .ok()
            .map(|id| id.to_string());
        let version = meta.as_ref().map_or(new_version, |m| m.new_version);
        let committed_ms = meta
            .as_ref()
            .map_or(committed_at_utc_ms, |m| m.committed_at_utc_ms);
        let parsed_result: Option<Value> = result_jcs
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok());

        let mut env = Map::new();
        env.insert("contractVersion".into(), json!(CONTRACT_VERSION));
        env.insert("envelopeKind".into(), json!("action_result"));
        env.insert("orgId".into(), json!(ctx.org_id.as_str()));
        env.insert("placement".into(), json!("local_sqlite3mc"));
        env.insert("role".into(), json!(ctx.active_role_id));
        env.insert("actorKind".into(), json!(actor_kind_wire(ctx.actor_kind)));
        env.insert("policyEpoch".into(), json!(ctx.policy_epoch));
        env.insert("subjectId".into(), json!(ctx.actor_id.as_str()));
        env.insert("action".into(), json!("read_by_key"));
        if is_prefixed_ulid(&aggregate_id) {
            env.insert("objectId".into(), json!(aggregate_id));
        }
        env.insert("sourceRevision".into(), json!(format!("v{version}")));
        env.insert("attemptKey".into(), json!(attempt_key));
        env.insert("priorAttemptKey".into(), json!(prior_attempt_key));
        env.insert("intentDigest".into(), json!(digest));
        env.insert("receiptId".into(), json!(valid_receipt_id));
        env.insert("clientVersion".into(), json!(client_version));
        env.insert("coreVersion".into(), json!(CORE_VERSION));
        env.insert("idempotencyReplayed".into(), json!(true));
        env.insert("effects".into(), json!(1));

        if command_type == aifina_treasury::adapters::bank::DRAFT {
            let (job_id, result, order_state, payment_state, cancel_allowed, retry_allowed) =
                bank_draft_status(conn, ctx.org_id.as_str(), &attempt_key, &aggregate_id);
            env.insert("result".into(), json!(result));
            env.insert("orderState".into(), json!(order_state));
            env.insert("paymentState".into(), json!(payment_state));
            env.insert("jobId".into(), json!(job_id));
            env.insert("cancelAllowed".into(), json!(cancel_allowed));
            env.insert("retryAllowed".into(), json!(retry_allowed));
        } else if command_type == aifina_treasury::adapters::sql::treasury_requests::APPROVE
            || command_type
                == aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REREVIEW
        {
            let status = parsed_result
                .as_ref()
                .and_then(|v| v.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("APPROVED_IN_CALENDAR");
            let (result, order_state, cancel_allowed) = if status == "ESCALATED_CFO" {
                ("waiting_cfo", "none", true)
            } else if status == "BEC_HOLD" {
                ("rejected_no_effect", "none", false)
            } else {
                ("reserved", "draft", true)
            };
            env.insert("result".into(), json!(result));
            env.insert("orderState".into(), json!(order_state));
            env.insert("paymentState".into(), json!("unconfirmed"));
            env.insert("cancelAllowed".into(), json!(cancel_allowed));
            env.insert("retryAllowed".into(), json!(false));
            if let Some(res) = parsed_result.as_ref() {
                for (src, dst) in [
                    ("availableBefore", "availableBefore"),
                    ("overAmount", "over"),
                    ("reservedAfter", "reservedAfter"),
                ] {
                    if let Some(money) = res.get(src)
                        && is_valid_wire_money(money)
                    {
                        env.insert(dst.into(), money.clone());
                    }
                }
                if let Some(role) = res.get("nextApproverRole").and_then(Value::as_str) {
                    env.insert("nextApproverRole".into(), json!(role));
                }
                if let Some(reason) = res.get("reason").and_then(Value::as_str) {
                    env.insert("reason".into(), json!(reason));
                }
            }
        } else if matches!(
            command_type.as_str(),
            aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REJECT
                | aifina_treasury::adapters::sql::treasury_requests::ESCALATION_CANCEL_REPLACE
                | aifina_treasury::adapters::sql::treasury_requests::REPLACE
        ) {
            let result = if command_type
                == aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REJECT
            {
                "rejected_no_effect"
            } else {
                "cancelled_replaced"
            };
            env.insert("result".into(), json!(result));
            env.insert("orderState".into(), json!("none"));
            env.insert("paymentState".into(), json!("unconfirmed"));
            env.insert("cancelAllowed".into(), json!(false));
            env.insert("retryAllowed".into(), json!(false));
            if let Some(res) = parsed_result.as_ref() {
                for (src, dst) in [
                    ("reservedAfter", "reservedAfter"),
                    ("releasedAmount", "releasedAmount"),
                ] {
                    if let Some(money) = res.get(src)
                        && is_valid_wire_money(money)
                    {
                        env.insert(dst.into(), money.clone());
                    }
                }
                for field in [
                    "reason",
                    "newRequestId",
                    "newStatus",
                    "newState",
                    "linkedPreviousRequestId",
                ] {
                    if let Some(val) = res.get(field)
                        && !val.is_null()
                    {
                        env.insert(field.into(), val.clone());
                    }
                }
            }
        } else if command_type
            == aifina_store_sqlite::adapters::ru_tks::submission_orchestrator::SUBMIT
        {
            // Enqueue acceptance never implies operator receipt or final filing confirmation.
            env.insert("result".into(), json!("queued"));
            env.insert("deliveryConfirmed".into(), json!(false));
            env.insert("operatorVerified".into(), json!(false));
            env.insert("retryAllowed".into(), json!(false));
            env.insert("cancelAllowed".into(), json!(false));
            if let Some(sub_id) = parsed_result
                .as_ref()
                .and_then(|v| v.get("aggregateId"))
                .and_then(Value::as_str)
                .or_else(|| is_prefixed_ulid(&aggregate_id).then_some(aggregate_id.as_str()))
            {
                env.insert("submissionId".into(), json!(sub_id));
            }
            if let Some(res) = parsed_result.as_ref() {
                for field in ["returnId", "artifactSha256"] {
                    if let Some(val) = res.get(field)
                        && !val.is_null()
                    {
                        env.insert(field.into(), val.clone());
                    }
                }
            }
        } else {
            env.insert("result".into(), json!("accepted"));
        }

        if !compat.write_allowed {
            env.insert(
                "compatibility".into(),
                json!({
                    "mode": compat.mode,
                    "writeAllowed": compat.write_allowed,
                    "readAllowed": compat.read_allowed,
                    "actionPrompt": compat.action_prompt,
                }),
            );
        }

        let role_note = if ctx.active_role_id == "standalone_owner" {
            "role=standalone_owner(no_rbac_role)"
        } else {
            "role=scoped"
        };
        let bank_note = if has_bank_connector {
            "bank:present"
        } else {
            "bank:absent"
        };
        let ukep_note = if has_ukep_connector {
            "ukep:present"
        } else {
            "ukep:absent"
        };
        let meta_note = if let Some(ref m) = meta {
            format!(
                "cv={};recordedClient={};committedMs={}",
                m.contract_version, m.client_version, committed_ms
            )
        } else {
            format!("legacyReceipt;committedMs={committed_ms}")
        };
        env.insert(
            "notes".into(),
            json!(format!(
                "offline_profile:{role_note};{bank_note};{ukep_note};{meta_note}"
            )),
        );

        canonicalize_jcs_string(&Value::Object(env)).map_err(|e| {
            ProblemDetails::from_code("aifina.core.jcs_failed", e.to_string()).with_status(500)
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_matrix_separates_new_old_and_incompatible_clients() {
        let new_ok = evaluate_compatibility("1.0");
        assert_eq!(new_ok.mode, "new_client_new_core");
        assert!(new_ok.write_allowed && new_ok.read_allowed);

        let old_ro = evaluate_compatibility("0.9");
        assert_eq!(old_ro.mode, "old_client_new_core");
        assert!(!old_ro.write_allowed && old_ro.read_allowed);
        assert!(old_ro.action_prompt.is_some());

        let old_err = enforce_write_compatibility("0.9", "att_test_01")
            .err()
            .map(|e| (e.status, e.code, e.hint));
        assert_eq!(old_err.as_ref().map(|t| t.0), Some(426));
        assert!(
            old_err
                .as_ref()
                .and_then(|t| t.2.as_deref())
                .is_some_and(|h| h.contains(VIEW_KEY))
        );

        let bad = evaluate_compatibility("0.1-legacy");
        assert_eq!(bad.mode, "incompatible_client_core");
        assert!(!bad.write_allowed && !bad.read_allowed);
    }
}
