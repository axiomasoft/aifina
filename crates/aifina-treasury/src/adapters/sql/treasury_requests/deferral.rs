//! SQL/CQRS adapter for registering and recovering calendar deferral requests (`B45a`).
//!
//! Reads authoritative obligation remainder, planned day, visibility scope, and latest confirmed
//! forecast snapshot directly from the database. Persists requests in `org_setting` and writes
//! non-leaking metadata to `sys_audit_record`, keeping `trs_payment_request`, `trs_bdds_limit`,
//! `trs_cash_forecast_snap`, and `bnk_payment_order_58n` completely untouched.
use super::super::helpers::{encode, field, invalid, optional_row, parsed};
use super::{TreasurySqlHost, budget};
use crate::calendar_deferral::{
    CalendarDeferralService, DeferralPermissions, DeferralRecord, DeferralRequestInput,
    unverified_link_calculation,
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use serde_json::json;

/// CQRS command key for registering a read-only calendar deferral request (`B45a`).
pub const DEFERRAL_REQUEST: &str = "treasury.calendar.deferral.request";
/// CQRS query key for recovering a registered deferral request by attempt key (`B45a`).
pub const DEFERRAL_LOOKUP: &str = "treasury.calendar.deferral.lookup";
/// `org_setting.key` prefix for per-actor deferral permission grants.
pub const DEFERRAL_GRANT_KEY_PREFIX: &str = "treasury.deferral.grant.";
/// `org_setting.key` prefix for persisted deferral request records keyed by `attempt_key`.
pub const DEFERRAL_ATTEMPT_KEY_PREFIX: &str = "treasury.deferral.attempt.";

/// Server-resolved deferral authorization context. Never deserialized from client payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeferralAccessContext {
    /// May register a deferral request (independent of view and decide rights).
    pub can_request_deferral: bool,
    /// May approve or reject a deferral request (treasurer role).
    pub can_decide_deferral: bool,
    /// Underlying basis remains accessible to the caller.
    pub basis_accessible: bool,
    /// Policy epoch observed when resolving access.
    pub policy_epoch: u64,
}

tokio::task_local! {
    /// Optional server-side deferral authorization override resolved before entering the DB tx.
    pub static DEFERRAL_AUTHORIZATION: DeferralAccessContext;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeferralGrantRow {
    can_request: bool,
    #[serde(default)]
    can_decide: bool,
    basis_accessible: bool,
    policy_epoch: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RequestPayload {
    attempt_key: String,
    obligation_id: PaymentId,
    source_day: BusinessDate,
    requested_day: BusinessDate,
    reason: String,
    snapshot_id: String,
    requested_remainder: Money,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LookupFilter {
    attempt_key: String,
}

pub(super) fn basis_denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.treasury.basis_access_denied",
        "Basis or day view access is denied",
    )
    .with_status(403)
}

fn request_forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.treasury.deferral_request_forbidden",
        "Actor lacks permission to request payment deferral",
    )
    .with_status(403)
}

pub(super) fn validate_attempt_key(raw: &str) -> Result<&str, ProblemDetails> {
    let key = raw.trim();
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(invalid(
            "attemptKey must be 1..=128 ASCII [A-Za-z0-9._:-] characters",
        ));
    }
    Ok(key)
}

pub(super) fn attempt_setting_key(attempt_key: &str) -> String {
    format!("{DEFERRAL_ATTEMPT_KEY_PREFIX}{attempt_key}")
}

fn grant_setting_key(actor_id: &str) -> String {
    format!("{DEFERRAL_GRANT_KEY_PREFIX}{actor_id}")
}

pub(super) async fn resolve_permissions(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
) -> Result<Option<DeferralPermissions>, ProblemDetails> {
    if let Ok(server_ctx) = DEFERRAL_AUTHORIZATION.try_with(Clone::clone) {
        return Ok(Some(DeferralPermissions {
            can_view_day: server_ctx.basis_accessible,
            can_request_deferral: server_ctx.can_request_deferral,
            can_decide_deferral: server_ctx.can_decide_deferral,
            basis_accessible: server_ctx.basis_accessible,
            policy_epoch: server_ctx.policy_epoch.max(ctx.policy_epoch),
        }));
    }
    let key = grant_setting_key(ctx.actor_id.as_str());
    let Some(row) = optional_row(
        db,
        "SELECT value FROM org_setting WHERE org_id=$1 AND key=$2",
        vec![ctx.org_id.as_str().into(), key.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(None);
    };
    let grant: DeferralGrantRow = serde_json::from_str(field(&row, "value")?).map_err(invalid)?;
    Ok(Some(DeferralPermissions {
        can_view_day: grant.basis_accessible,
        can_request_deferral: grant.can_request,
        can_decide_deferral: grant.can_decide,
        basis_accessible: grant.basis_accessible,
        policy_epoch: grant.policy_epoch.max(ctx.policy_epoch),
    }))
}

pub(super) async fn load_record_by_attempt(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    attempt_key: &str,
) -> Result<Option<DeferralRecord>, ProblemDetails> {
    let setting_key = attempt_setting_key(attempt_key);
    let Some(row) = optional_row(
        db,
        "SELECT value FROM org_setting WHERE org_id=$1 AND key=$2",
        vec![ctx.org_id.as_str().into(), setting_key.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(None);
    };
    let rec: DeferralRecord = serde_json::from_str(field(&row, "value")?).map_err(invalid)?;
    if rec.org_id != ctx.org_id {
        return Ok(None);
    }
    Ok(Some(rec))
}

pub(super) struct ObligationSnapshot {
    pub(super) limit_id: String,
    pub(super) payer_account_id: String,
    pub(super) initiator_principal_id: String,
    pub(super) payee_id: String,
    pub(super) payee_account: String,
    pub(super) earmarked_contract: Option<PrefixedUlid>,
    pub(super) planned_day: BusinessDate,
    pub(super) statutory_priority_21: u8,
    pub(super) priority_bucket: u8,
    pub(super) currency: CurrencyCode,
    pub(super) amount: Money,
    pub(super) paid: Money,
    pub(super) actual_remainder: Money,
    pub(super) state: String,
    pub(super) bec_quarantine_hold: bool,
}

pub(super) async fn load_visible_obligation(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    obligation_id: &PaymentId,
) -> Result<ObligationSnapshot, ProblemDetails> {
    let mut args = budget::scope_args(ctx);
    args.push(obligation_id.as_str().into());
    let sql = format!(
        "{} SELECT p.limit_id, p.payer_account_id, p.initiator_principal_id, p.payee_id, \
         p.payee_account, p.earmarked_contract, p.planned_day, \
         CAST(p.statutory_priority_21 AS TEXT) AS statutory_priority_21, \
         CAST(p.priority_bucket AS TEXT) AS priority_bucket, \
         p.currency_code, p.state, \
         CAST(p.bec_quarantine_hold AS TEXT) AS bec_quarantine_hold, \
         CAST(p.amount_minor AS TEXT) AS amount_minor, \
         CAST(p.paid_minor AS TEXT) AS paid_minor, \
         CAST(p.amount_minor - p.paid_minor AS TEXT) AS outstanding \
         FROM trs_payment_request p JOIN visible v ON v.org_id=p.org_id AND v.id=p.limit_id \
         WHERE p.org_id=$1 AND p.id=$4",
        budget::VISIBLE
    );
    let row = optional_row(db, &sql, args)
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(basis_denied)?;
    let currency: CurrencyCode = parsed(&row, "currency_code")?;
    let amount_minor: i64 = parsed(&row, "amount_minor")?;
    let paid_minor: i64 = parsed(&row, "paid_minor")?;
    let outstanding: i64 = parsed(&row, "outstanding")?;
    let earmarked_contract = row
        .get("earmarked_contract")
        .filter(|s| !s.is_empty())
        .map(|s| s.parse())
        .transpose()
        .map_err(invalid)?;
    Ok(ObligationSnapshot {
        limit_id: field(&row, "limit_id")?.to_owned(),
        payer_account_id: field(&row, "payer_account_id")?.to_owned(),
        initiator_principal_id: field(&row, "initiator_principal_id")?.to_owned(),
        payee_id: field(&row, "payee_id")?.to_owned(),
        payee_account: field(&row, "payee_account")?.to_owned(),
        earmarked_contract,
        planned_day: parsed(&row, "planned_day")?,
        statutory_priority_21: parsed(&row, "statutory_priority_21")?,
        priority_bucket: parsed(&row, "priority_bucket")?,
        currency,
        amount: Money::new(amount_minor, currency).map_err(invalid)?,
        paid: Money::new(paid_minor, currency).map_err(invalid)?,
        actual_remainder: Money::new(outstanding, currency).map_err(invalid)?,
        state: field(&row, "state")?.to_owned(),
        bec_quarantine_hold: matches!(
            row.get("bec_quarantine_hold").map(String::as_str),
            Some("1" | "true" | "t")
        ),
    })
}

pub(super) async fn load_latest_forecast_snapshot(
    db: &mut impl DualDbSqlTx,
    org: &str,
    currency: CurrencyCode,
) -> Result<Option<(String, BusinessDate)>, ProblemDetails> {
    let Some(row) = optional_row(
        db,
        "SELECT id, as_of_day FROM trs_cash_forecast_snap \
         WHERE org_id=$1 AND currency_code=$2 ORDER BY id DESC LIMIT 1",
        vec![org.into(), currency.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(None);
    };
    Ok(Some((
        field(&row, "id")?.to_owned(),
        parsed(&row, "as_of_day")?,
    )))
}

/// Register a read-only calendar deferral request against authoritative DB state (`B45a`).
pub(super) async fn request(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    db.verify_org(ctx).await?;
    let input: RequestPayload = serde_json::from_str(raw).map_err(invalid)?;
    let attempt_key = validate_attempt_key(&input.attempt_key)?.to_owned();
    if input.reason.trim().is_empty() || input.snapshot_id.trim().is_empty() {
        return Err(invalid("Reason and snapshotId are required"));
    }

    // 1. Check live basis & independent request permission before any conflict or replay leak.
    let perms = resolve_permissions(db, ctx)
        .await?
        .unwrap_or(DeferralPermissions {
            can_view_day: false,
            can_request_deferral: false,
            can_decide_deferral: false,
            basis_accessible: false,
            policy_epoch: ctx.policy_epoch,
        });
    if !perms.basis_accessible {
        return Err(basis_denied());
    }
    if !perms.can_request_deferral {
        return Err(request_forbidden());
    }

    let org = ctx.org_id.as_str();
    // 2. Load visible obligation and lock entity + budget line (read-only on both tables).
    let obligation = load_visible_obligation(db, ctx, &input.obligation_id).await?;
    db.lock_entity(org, input.obligation_id.as_str()).await?;
    db.lock_budget(org, &obligation.limit_id).await?;
    // Re-read under lock so concurrent partial payments are observed accurately.
    let obligation = load_visible_obligation(db, ctx, &input.obligation_id).await?;

    let req_input = DeferralRequestInput {
        attempt_key: attempt_key.clone(),
        obligation_id: input.obligation_id.clone(),
        source_day: input.source_day,
        requested_day: input.requested_day,
        reason: input.reason.trim().to_owned(),
        snapshot_id: input.snapshot_id.clone(),
        requested_remainder: input.requested_remainder,
        actor_id: ctx.actor_id.clone(),
    };
    let intent_digest = CalendarDeferralService::compute_intent_digest(&ctx.org_id, &req_input)?;

    // 3. Idempotent replay check before snapshot/remainder drift checks.
    if let Some(existing) = load_record_by_attempt(db, ctx, &attempt_key).await? {
        if existing.intent_digest != intent_digest {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "Attempt key was already used with a different deferral request",
            )
            .with_status(409));
        }
        let latest = load_latest_forecast_snapshot(db, org, obligation.currency).await?;
        let mut out = serde_json::to_value(&existing).map_err(invalid)?;
        out["aggregateId"] = json!(existing.deferral_id);
        out["idempotencyReplayed"] = json!(true);
        out["linkConfirmed"] = json!(latest.is_some());
        out["isPromise"] = json!(false);
        out["latestSnapshotId"] = json!(latest.as_ref().map(|(id, _)| id));
        out["asOfDay"] = json!(latest.as_ref().map(|(_, d)| d));
        out["currentRemainder"] = json!(obligation.actual_remainder);
        return encode(&out);
    }

    if !matches!(
        obligation.state.as_str(),
        "APPROVED_IN_CALENDAR" | "PARTIALLY_PAID"
    ) {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.payment_state_conflict",
            "Only approved outstanding payments can request deferral",
        )
        .with_status(409));
    }
    if input.source_day != obligation.planned_day {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.snapshot_version_changed",
            "Scheduled day changed; open the current day before requesting deferral",
        )
        .with_status(409));
    }

    // 4. Read latest confirmed forecast snapshot; if absent, return dated calc without promise (Z140).
    let Some((latest_snapshot_id, as_of_day)) =
        load_latest_forecast_snapshot(db, org, obligation.currency).await?
    else {
        let calc = unverified_link_calculation(
            obligation.planned_day,
            obligation.planned_day,
            input.requested_day,
            obligation.actual_remainder,
            now,
            "forecast_snapshot_unconfirmed",
        );
        let mut out = serde_json::to_value(&calc).map_err(invalid)?;
        out["aggregateId"] = json!(input.obligation_id);
        return encode(&out);
    };

    // 5. Delegate validation and record construction to pure domain service.
    let mut domain_svc = CalendarDeferralService::default();
    let record = domain_svc.register_request(
        &ctx.org_id,
        perms,
        &latest_snapshot_id,
        obligation.actual_remainder,
        req_input,
    )?;

    // 6. Persist request in org_setting and append non-leaking metadata to sys_audit_record.
    let setting_id = PrefixedUlid::generate("cfg").map_err(invalid)?;
    let setting_key = attempt_setting_key(&attempt_key);
    let record_jcs = encode(&record)?;
    let inserted = db
        .execute(
            "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
             VALUES($1,$2,$3,$4,$5,'json',$6,$7)",
            vec![
                setting_id.as_str().into(),
                org.into(),
                now.into(),
                setting_key.as_str().into(),
                record_jcs.as_str().into(),
                (perms.policy_epoch as i64).into(),
                now.into(),
            ],
        )
        .await?;
    if inserted != 1 {
        return Err(invalid("Failed to persist deferral request"));
    }

    let audit_id = PrefixedUlid::generate("aud").map_err(invalid)?;
    let actor_kind = encode(&ctx.actor_kind)?;
    let audit_meta = encode(&json!({
        "deferralId": record.deferral_id,
        "attemptKey": record.attempt_key,
        "intentDigest": record.intent_digest,
        "status": record.status,
        "revision": record.revision,
        "policyEpoch": record.policy_epoch,
    }))?;
    db.execute(
        "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,initiator_user_id,action,object_type,object_id,new_json,reason,correlation_id) \
         VALUES($1,$2,$3,$4,$5,$6,$7,'trs_payment_request',$8,$9,$10,$11)",
        vec![
            org.into(),
            audit_id.as_str().into(),
            now.into(),
            actor_kind.trim_matches('"').into(),
            ctx.actor_id.as_str().into(),
            ctx.actor_id.as_str().into(),
            DEFERRAL_REQUEST.into(),
            record.obligation_id.as_str().into(),
            audit_meta.as_str().into(),
            record.reason.as_str().into(),
            ctx.correlation_id.as_str().into(),
        ],
    )
    .await?;

    let mut out = serde_json::to_value(&record).map_err(invalid)?;
    out["aggregateId"] = json!(record.deferral_id);
    out["idempotencyReplayed"] = json!(false);
    out["linkConfirmed"] = json!(true);
    out["isPromise"] = json!(false);
    out["latestSnapshotId"] = json!(latest_snapshot_id);
    out["asOfDay"] = json!(as_of_day);
    out["currentRemainder"] = json!(obligation.actual_remainder);
    encode(&out)
}

/// Recover a registered deferral request by attempt key and compare against live DB state (`B45a`).
/// Fails closed with zero leaked details when basis/day access is revoked.
pub(super) async fn lookup(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    db.verify_org(ctx).await?;
    let f: LookupFilter = serde_json::from_str(filters).map_err(invalid)?;
    let attempt_key = validate_attempt_key(&f.attempt_key)?;

    // Check explicit revocation BEFORE looking up the attempt key to prevent existence probing.
    if let Some(perms) = resolve_permissions(db, ctx).await?
        && !perms.basis_accessible
    {
        return Err(basis_denied());
    }

    let Some(record) = load_record_by_attempt(db, ctx, attempt_key).await? else {
        return encode(&json!(null));
    };

    // Re-verify live basis & direction/sensitivity visibility before releasing stored details.
    let obligation = load_visible_obligation(db, ctx, &record.obligation_id).await?;
    let latest =
        load_latest_forecast_snapshot(db, ctx.org_id.as_str(), obligation.currency).await?;

    let mut out = serde_json::to_value(&record).map_err(invalid)?;
    out["latestSnapshotId"] = json!(latest.as_ref().map(|(id, _)| id));
    out["asOfDay"] = json!(latest.as_ref().map(|(_, d)| d));
    out["currentRemainder"] = json!(obligation.actual_remainder);
    out["currentPlannedDay"] = json!(obligation.planned_day);
    out["linkConfirmed"] = json!(latest.is_some());
    out["isPromise"] = json!(false);
    out["policyEpoch"] = json!(ctx.policy_epoch);
    encode(&out)
}
