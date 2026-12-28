//! Atomic PostgreSQL 19 transaction binding permanent basis `B`, `k4`/`h4`, DRAFT `d`,
//! deal link `D`, command receipt `q4`, and `sys_outbox` event (`C48b`, `Z288`, `Z290`, `Z291`).
//!
//! Executes strictly inside the production `PgCommandBus` transaction (`Dispatch::Deal`),
//! enforcing C47b admission (`policy_epoch`, `doc.primary.draft`, live S07 `SeatLeaseGrant`,
//! leader mode & background delegation), live `core_organization.placement_epoch` /
//! `axioma.assert_write_admission`, and live delivery ownership BOTH on entry AND immediately
//! before commit so any revocation or ownership transfer rolls back with zero partial rows.

use crate::adapters::sibling_basis::{
    BasisRecord, BasisReserveOutcome, ReserveBasisInput, find_by_basis, reserve_or_replay,
};
use aifina_core::{
    ActorKind, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};
use std::future::Future;
use std::sync::Arc;

/// Fixed leader mode for an invoice-draft basis (`Z288`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftLeaderMode {
    /// Manual human-initiated command.
    Command,
    /// Background event requiring an explicitly approved delegation profile.
    Event,
}

/// Live server-side C47b, placement, and delivery-ownership state checked on entry and pre-commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreCommitAdmissionSnapshot {
    /// Expected Aifina policy epoch (`p7`).
    pub expected_policy_epoch: u64,
    /// Live Aifina policy epoch (`p7` or `p9`; `0` fails closed with `503`).
    pub live_policy_epoch: u64,
    /// Whether `doc.primary.draft` is currently granted.
    pub draft_ability_active: bool,
    /// Expected S07 seat pool epoch (`s6`).
    pub expected_seat_epoch: i64,
    /// Live S07 seat pool epoch.
    pub live_seat_epoch: i64,
    /// Whether the presenter's S07 `SeatLeaseGrant` is currently active and unrevoked.
    pub seat_lease_active: bool,
    /// Expected placement epoch (`7`).
    pub expected_placement_epoch: i64,
    /// Live placement epoch (`7` or `8`).
    pub live_placement_epoch: i64,
    /// Configured leader mode for basis `B` (`command` or `event`).
    pub configured_leader_mode: DraftLeaderMode,
    /// Entry-point mode of this request (`command` or `event`).
    pub request_leader_mode: DraftLeaderMode,
    /// Required when `request_leader_mode == Event`.
    pub delegation_ref: Option<String>,
    /// Whether the background author delegation is explicitly approved, unexpired, and unrevoked.
    pub delegation_approved_and_active: bool,
    /// Claimed delivery worker owner ID.
    pub delivery_owner_id: String,
    /// Claimed monotonic delivery fencing sequence.
    pub delivery_fencing_seq: i64,
    /// Live current delivery worker owner ID.
    pub live_delivery_owner_id: String,
    /// Live current delivery fencing sequence.
    pub live_delivery_fencing_seq: i64,
}

/// Server-side admission callback invoked on `"entry"` and `"pre_commit"` inside `PgCommandBus`.
pub type SiblingAdmissionVerifier =
    Arc<dyn Fn(&'static str) -> Result<PreCommitAdmissionSnapshot, ProblemDetails> + Send + Sync>;

tokio::task_local! {
    static SIBLING_ADMISSION_VERIFIER: SiblingAdmissionVerifier;
}

/// Binds a trusted server-side [`SiblingAdmissionVerifier`] outside the command payload so
/// `PgCommandBus` checks live C47b, placement, and delivery ownership on entry and pre-commit.
pub async fn with_sibling_admission_verifier<F: Future>(
    verifier: SiblingAdmissionVerifier,
    fut: F,
) -> F::Output {
    SIBLING_ADMISSION_VERIFIER.scope(verifier, fut).await
}

fn current_verifier() -> Result<SiblingAdmissionVerifier, ProblemDetails> {
    SIBLING_ADMISSION_VERIFIER
        .try_with(Arc::clone)
        .map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Server-side C47b pre-commit admission verifier is not configured.",
            )
            .with_status(503)
        })
}

/// Verifies C47b admission, live PG `lic_seat_leases`, live `core_organization.placement_epoch` /
/// `axioma.assert_write_admission`, leader mode, and live delivery ownership inside the open TX.
pub async fn verify_admission_in_tx(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    snap: &PreCommitAdmissionSnapshot,
    phase: &'static str,
    basis: &ReserveBasisInput,
) -> Result<(), ProblemDetails> {
    if ctx.tenant_id.as_str().trim().is_empty()
        || ctx.org_id.as_str().trim().is_empty()
        || ctx.active_role_id.trim().is_empty()
    {
        return Err(refusal(
            ProblemDetails::from_code("aifina.authz.access_denied", "Indeterminate tenant scope.")
                .with_status(403),
            phase,
            snap,
            basis,
        ));
    }
    if snap.live_policy_epoch == 0 {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Unknown live Aifina policy epoch.",
            )
            .with_status(503),
            phase,
            snap,
            basis,
        ));
    }
    if snap.expected_policy_epoch == 0
        || snap.live_policy_epoch != snap.expected_policy_epoch
        || ctx.policy_epoch != snap.live_policy_epoch
    {
        return Err(refusal(
            ProblemDetails::from_code(
                "axioma.auth.policy_epoch_stale",
                "Aifina policy epoch changed; stale write denied before commit.",
            )
            .with_status(409),
            phase,
            snap,
            basis,
        ));
    }
    if !snap.draft_ability_active {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "doc.primary.draft permission revoked before commit.",
            )
            .with_status(403),
            phase,
            snap,
            basis,
        ));
    }
    if snap.request_leader_mode != snap.configured_leader_mode {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.sibling.non_leader_entry",
                "Entry point is not the configured leader for this basis.",
            )
            .with_status(409),
            phase,
            snap,
            basis,
        ));
    }
    match snap.request_leader_mode {
        DraftLeaderMode::Command => {
            if ctx.actor_kind != ActorKind::Human {
                return Err(refusal(
                    ProblemDetails::from_code(
                        "aifina.authz.access_denied",
                        "Manual command mode requires a human actor.",
                    )
                    .with_status(403),
                    phase,
                    snap,
                    basis,
                ));
            }
        }
        DraftLeaderMode::Event => {
            let has_ref = snap
                .delegation_ref
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            if !has_ref || !snap.delegation_approved_and_active {
                return Err(refusal(
                    ProblemDetails::from_code(
                        "aifina.authz.access_denied",
                        "Background event mode requires an approved, active delegation.",
                    )
                    .with_status(403),
                    phase,
                    snap,
                    basis,
                ));
            }
        }
    }
    if !snap.seat_lease_active
        || snap.expected_seat_epoch <= 0
        || snap.live_seat_epoch != snap.expected_seat_epoch
    {
        return Err(refusal(
            ProblemDetails::from_code(
                "SEAT_LEASE_INVALID",
                "Active S07 seat lease required and must match pool epoch before commit.",
            )
            .with_status(403),
            phase,
            snap,
            basis,
        ));
    }
    if let Err(prob) = crate::licensing::seat_lease_repo::verify_seat_grant_on_conn(conn, ctx).await
    {
        return Err(refusal(prob, phase, snap, basis));
    }

    let db_placement_epoch: Option<i64> =
        sqlx::query_scalar("SELECT placement_epoch FROM public.core_organization WHERE id = $1")
            .bind(ctx.org_id.as_str())
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal_err)?;
    let guc_placement_epoch: Option<i64> = sqlx::query_scalar(
        "SELECT NULLIF(current_setting('axioma.placement_epoch', true), '')::bigint",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(internal_err)?;
    if snap.expected_placement_epoch <= 0
        || snap.live_placement_epoch != snap.expected_placement_epoch
        || db_placement_epoch != Some(snap.expected_placement_epoch)
        || guc_placement_epoch != Some(snap.expected_placement_epoch)
    {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.sys.placement_fenced",
                "Placement epoch changed; stale writer fenced before commit.",
            )
            .with_status(409),
            phase,
            snap,
            basis,
        ));
    }
    if phase == "pre_commit"
        && sqlx::query("SELECT axioma.assert_write_admission($1)")
            .bind(ctx.org_id.as_str())
            .execute(&mut *conn)
            .await
            .is_err()
    {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.sys.placement_fenced",
                "axioma.assert_write_admission rejected stale writer before commit.",
            )
            .with_status(409),
            phase,
            snap,
            basis,
        ));
    }

    if snap.delivery_owner_id.trim().is_empty()
        || snap.delivery_owner_id != snap.live_delivery_owner_id
        || snap.delivery_fencing_seq != snap.live_delivery_fencing_seq
    {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.sibling.delivery_ownership_fenced",
                "Delivery ownership or fencing sequence changed; old worker fenced before commit.",
            )
            .with_status(409),
            phase,
            snap,
            basis,
        ));
    }
    Ok(())
}

/// Dispatches a C42b v2 `sibling.deal.create_invoice` envelope inside an active `PgCommandBus`
/// transaction (`Dispatch::Deal`), enforcing C47b + live placement + delivery ownership + permanent
/// basis `B` uniqueness and returning the canonical `receiptV2` JSON for `cmd_receipt`/`sys_outbox`.
pub async fn dispatch_deal_v2_in_tx(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    payload: &Value,
    idempotency_key: &str,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    let invalid = |msg: &str| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422)
    };
    let root = payload
        .as_object()
        .ok_or_else(|| invalid("v2 payload must be a JSON object"))?;
    for key in root.keys() {
        if !matches!(
            key.as_str(),
            "schemaVersion" | "basis" | "basisKeySha256" | "attempt" | "document"
        ) {
            return Err(invalid(&format!("unexpected v2 top-level field '{key}'")));
        }
    }
    let basis_val = root
        .get("basis")
        .ok_or_else(|| invalid("missing v2 basis object"))?;
    let basis_obj = basis_val
        .as_object()
        .ok_or_else(|| invalid("v2 basis must be a JSON object"))?;
    let attempt_obj = root
        .get("attempt")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("missing v2 attempt object"))?;
    let doc_obj = root
        .get("document")
        .ok_or_else(|| invalid("missing v2 document object"))?;

    let str_field =
        |obj: &serde_json::Map<String, Value>, k: &str| -> Result<String, ProblemDetails> {
            obj.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| invalid(&format!("missing string field {k}")))
        };

    let basis_key_sha256 = str_field(root, "basisKeySha256")?;
    let computed_basis_sha = jcs_sha256_hex(basis_val).map_err(internal_err)?;
    if computed_basis_sha != basis_key_sha256 {
        return Err(invalid("basisKeySha256 does not match SHA-256(JCS(basis))"));
    }

    let operation = str_field(attempt_obj, "operation")?;
    if operation != "commerce.invoice.create_draft" {
        return Err(invalid(
            "attempt.operation must be commerce.invoice.create_draft",
        ));
    }
    let snapshot_revision = attempt_obj
        .get("snapshotRevision")
        .and_then(Value::as_i64)
        .filter(|&r| r >= 1)
        .ok_or_else(|| invalid("missing positive attempt.snapshotRevision"))?;
    let attempt_key = str_field(attempt_obj, "attemptKey")?;
    let computed_attempt_key = jcs_sha256_hex(&json!({
        "basisKeySha256": basis_key_sha256,
        "operation": operation,
        "snapshotRevision": snapshot_revision,
    }))
    .map_err(internal_err)?;
    if computed_attempt_key != attempt_key {
        return Err(invalid(
            "attemptKey does not match SHA-256(JCS({basisKeySha256, operation, snapshotRevision}))",
        ));
    }
    if attempt_key != idempotency_key {
        return Err(invalid("attemptKey must match command idempotency key"));
    }

    let leader_mode = match str_field(attempt_obj, "leaderMode")?.as_str() {
        "command" => DraftLeaderMode::Command,
        "event" => DraftLeaderMode::Event,
        _ => return Err(invalid("attempt.leaderMode must be 'command' or 'event'")),
    };
    let req_delegation_ref = attempt_obj
        .get("delegationRef")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let target_kind = str_field(basis_obj, "targetKind")?;
    if target_kind != "commercial_invoice_draft" {
        return Err(invalid(
            "basis.targetKind must be 'commercial_invoice_draft'; UPD_503 mapping is forbidden",
        ));
    }
    let source_kind = str_field(basis_obj, "sourceKind")?;
    if source_kind != "commerce.invoice" {
        return Err(invalid("basis.sourceKind must be 'commerce.invoice'"));
    }
    if doc_obj.get("accountingDirection").and_then(Value::as_str) != Some("receivable_sale")
        || doc_obj.get("sourceKind").and_then(Value::as_str) != Some("commerce.invoice")
    {
        return Err(invalid(
            "document.accountingDirection must be 'receivable_sale' and sourceKind 'commerce.invoice'",
        ));
    }

    let tenant_org_id = str_field(basis_obj, "tenantOrgId")?;
    if tenant_org_id != ctx.org_id.as_str() {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Basis tenantOrgId does not match authenticated TenantCtx.",
        )
        .with_status(403));
    }

    let direction_id = doc_obj
        .get("directionId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("missing document.directionId"))?
        .to_owned();
    if !direction_allowed(ctx, &direction_id) {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Document directionId is outside the caller's visible_direction_ids scope.",
        )
        .with_status(403));
    }

    let document_jcs = canonicalize_jcs_string(doc_obj).map_err(|e| invalid(&e.to_string()))?;
    let body_digest_sha256 = str_field(attempt_obj, "bodyDigestSha256")?;
    let computed_h4 = jcs_sha256_hex(doc_obj).map_err(internal_err)?;
    if computed_h4 != body_digest_sha256 {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.basis_body_conflict",
            "Computed RFC 8785 JCS digest does not match claimed bodyDigestSha256 (h4).",
        )
        .with_status(409));
    }

    let total_gross_minor = doc_obj
        .pointer("/totals/gross/minor")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing document.totals.gross.minor"))?
        .parse::<i64>()
        .map_err(|_| invalid("invalid document.totals.gross.minor"))?;
    let total_tax_minor = doc_obj
        .pointer("/totals/vat/minor")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing document.totals.vat.minor"))?
        .parse::<i64>()
        .map_err(|_| invalid("invalid document.totals.vat.minor"))?;
    if total_gross_minor < 0 || total_tax_minor < 0 {
        return Err(invalid("Draft totals must be non-negative minor units."));
    }
    let currency = doc_obj
        .get("currency")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("missing document.currency"))?
        .to_owned();
    let deal_uuid = doc_obj
        .get("dealId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("missing document.dealId"))?
        .to_owned();
    let economic_date = doc_obj
        .get("economicDate")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("missing document.economicDate"))?
        .to_owned();

    let cmd_receipt_id: String = sqlx::query_scalar(
        "SELECT id FROM public.cmd_receipt WHERE org_id = $1 AND idempotency_key = $2",
    )
    .bind(ctx.org_id.as_str())
    .bind(idempotency_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(internal_err)?
    .ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.sibling.receipt_missing",
            "Active cmd_receipt row not found for v2 sibling draft transaction.",
        )
        .with_status(409)
    })?;

    let doc_id = PrefixedUlid::generate("doc")
        .map_err(internal_err)?
        .to_string();
    let basis = ReserveBasisInput {
        org_id: tenant_org_id,
        basis_key_sha256,
        external_system: str_field(basis_obj, "externalSystem")?,
        source_kind,
        source_id: str_field(basis_obj, "sourceId")?,
        target_kind,
        settlement_part_id: str_field(basis_obj, "settlementPartId")?,
        deal_uuid,
        snapshot_revision,
        attempt_key,
        body_digest_sha256,
        operation_id: str_field(attempt_obj, "operationId")?,
        document_id: doc_id,
        cmd_receipt_id,
    };

    let verifier = current_verifier()?;
    let entry_snap = verifier("entry")?;
    if entry_snap.request_leader_mode != leader_mode {
        return Err(invalid(
            "attempt.leaderMode disagrees with verified server entry mode",
        ));
    }
    if leader_mode == DraftLeaderMode::Event && req_delegation_ref != entry_snap.delegation_ref {
        return Err(invalid(
            "attempt.delegationRef disagrees with verified server delegation",
        ));
    }
    verify_admission_in_tx(conn, ctx, &entry_snap, "entry", &basis).await?;

    match reserve_or_replay(conn, &basis, now_ms).await? {
        BasisReserveOutcome::Replayed(existing) => load_completed_receipt(conn, &existing).await,
        BasisReserveOutcome::Created(record) => {
            verify_deal_link_exists(conn, ctx, &basis, now_ms).await?;
            insert_draft_document(
                conn,
                ctx,
                &basis,
                &direction_id,
                &economic_date,
                &currency,
                total_gross_minor,
                total_tax_minor,
                &document_jcs,
                now_ms,
            )
            .await?;
            insert_deal_document_link(conn, ctx, &basis, now_ms).await?;
            let pre_commit_snap = verifier("pre_commit")?;
            verify_admission_in_tx(conn, ctx, &pre_commit_snap, "pre_commit", &basis).await?;
            build_receipt_v2_jcs(&record, false)
        }
    }
}

/// Guards legacy v1 `Dispatch::Deal` writes against overwriting or duplicating an already-claimed
/// v2 attempt key, permanent basis `B`, or deal `D` (`Проверка возврата`).
pub async fn guard_legacy_write(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    idempotency_key: &str,
    payload: &Value,
) -> Result<(), ProblemDetails> {
    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ext_sibling_draft_basis') IS NOT NULL")
            .fetch_one(&mut *conn)
            .await
            .map_err(internal_err)?;
    if !table_exists {
        return Ok(());
    }
    let basis_key = payload
        .get("basisKeySha256")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let deal_uuid = payload
        .get("dealUuid")
        .and_then(Value::as_str)
        .or_else(|| payload.pointer("/document/dealId").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty());

    let claimed: Option<String> = sqlx::query_scalar(
        "SELECT document_id FROM public.ext_sibling_draft_basis \
          WHERE org_id = $1 \
            AND ( \
                  attempt_key = $2 \
               OR ($3::text IS NOT NULL AND basis_key_sha256 = $3) \
               OR ($4::text IS NOT NULL AND deal_uuid = $4) \
            ) \
          LIMIT 1",
    )
    .bind(ctx.org_id.as_str())
    .bind(idempotency_key)
    .bind(basis_key)
    .bind(deal_uuid)
    .fetch_optional(&mut *conn)
    .await
    .map_err(internal_err)?;
    if claimed.is_some() {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.legacy_write_forbidden",
            "Legacy v1 write is forbidden for a deal/basis already protected by v2 reservation.",
        )
        .with_status(409));
    }
    Ok(())
}

/// Guards legacy v1 writes by permanent basis digest `B` (`Проверка возврата`).
pub async fn guard_legacy_write_for_basis(
    conn: &mut PgConnection,
    org_id: &str,
    basis_key_sha256: &str,
) -> Result<(), ProblemDetails> {
    if find_by_basis(conn, org_id, basis_key_sha256)
        .await?
        .is_some()
    {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.legacy_write_forbidden",
            "Legacy v1 write is forbidden for an already-claimed permanent basis.",
        )
        .with_status(409));
    }
    Ok(())
}

fn direction_allowed(ctx: &TenantCtx, direction_id: &str) -> bool {
    let scope = ctx.visible_direction_ids.trim();
    scope == "*" || scope.split(',').any(|d| d.trim() == direction_id)
}

async fn verify_deal_link_exists(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    basis: &ReserveBasisInput,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let links: Vec<String> = sqlx::query_scalar(
        "SELECT internal_id FROM public.ext_identity_link \
          WHERE org_id = $1 AND external_system = $2 AND entity_kind = 'deal' \
            AND external_id = $3 AND COALESCE(valid_from, created_at) <= $4 \
            AND (valid_to IS NULL OR valid_to > $4) LIMIT 2",
    )
    .bind(ctx.org_id.as_str())
    .bind(&basis.external_system)
    .bind(&basis.deal_uuid)
    .bind(now_ms)
    .fetch_all(&mut *conn)
    .await
    .map_err(internal_err)?;
    if links.len() != 1 {
        return Err(
            ProblemDetails::from_code("aifina.resource.not_found", "Deal link not found.")
                .with_status(404),
        );
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "maps canonical v2 draft fields directly into doc_header columns"
)]
async fn insert_draft_document(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    basis: &ReserveBasisInput,
    direction_id: &str,
    economic_date: &str,
    currency: &str,
    total_gross_minor: i64,
    total_tax_minor: i64,
    document_jcs: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "INSERT INTO public.doc_header (
            org_id, id, doc_type, economic_date, currency, direction_id,
            created_at, doc_date, status, total_minor, total_tax_minor,
            origin, ext, draft_revision
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $7, 'DRAFT', $8, $9, 'EXTERNAL', $10, 0)",
    )
    .bind(ctx.org_id.as_str())
    .bind(&basis.document_id)
    .bind(&basis.target_kind)
    .bind(economic_date)
    .bind(currency)
    .bind(direction_id)
    .bind(now_ms)
    .bind(total_gross_minor)
    .bind(total_tax_minor)
    .bind(document_jcs)
    .execute(&mut *conn)
    .await
    .map_err(internal_err)?;
    Ok(())
}

async fn insert_deal_document_link(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    basis: &ReserveBasisInput,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let link_id = PrefixedUlid::generate("ext").map_err(internal_err)?;
    let external_id = format!("{}/{}", basis.deal_uuid, basis.document_id);
    sqlx::query(
        "INSERT INTO public.ext_identity_link (
            org_id, id, external_system, entity_kind, external_id,
            external_bigint_id, internal_id, valid_from, valid_to, created_at
        ) VALUES ($1, $2, $3, 'deal_document', $4, NULL, $5, $6, NULL, $6)",
    )
    .bind(ctx.org_id.as_str())
    .bind(link_id.as_str())
    .bind(&basis.external_system)
    .bind(&external_id)
    .bind(&basis.document_id)
    .bind(now_ms)
    .execute(&mut *conn)
    .await
    .map_err(internal_err)?;
    Ok(())
}

async fn load_completed_receipt(
    conn: &mut PgConnection,
    existing: &BasisRecord,
) -> Result<String, ProblemDetails> {
    let row = sqlx::query(
        "SELECT id, status FROM public.cmd_receipt \
          WHERE org_id = $1 AND idempotency_key = $2",
    )
    .bind(&existing.org_id)
    .bind(&existing.attempt_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(internal_err)?
    .ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.sibling.receipt_missing",
            "Basis exists without a completed command receipt.",
        )
        .with_status(409)
    })?;
    let receipt_id: String = row.try_get("id").map_err(internal_err)?;
    let status: String = row.try_get("status").map_err(internal_err)?;
    if receipt_id != existing.cmd_receipt_id || status != "COMPLETED" {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.receipt_mismatch",
            "Stored command receipt does not match basis record.",
        )
        .with_status(409));
    }
    build_receipt_v2_jcs(existing, true)
}

/// Builds the exact C42b `receiptV2` canonical JSON (`additionalProperties: false`).
pub(crate) fn build_receipt_v2_jcs(
    record: &BasisRecord,
    replayed: bool,
) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(&json!({
        "schemaVersion": "2.0",
        "basisKeySha256": record.basis_key_sha256,
        "dealId": record.deal_uuid,
        "attemptKey": record.attempt_key,
        "bodyDigestSha256": record.body_digest_sha256,
        "state": record.status,
        "documentVersion": record.document_version,
        "invoiceId": record.document_id,
        "cmdReceiptId": record.cmd_receipt_id,
        "idempotencyReplayed": replayed,
    }))
    .map_err(internal_err)
}

fn refusal(
    mut prob: ProblemDetails,
    phase: &'static str,
    snap: &PreCommitAdmissionSnapshot,
    basis: &ReserveBasisInput,
) -> ProblemDetails {
    prob.hint = Some(
        json!({
            "phase": phase,
            "versions": {
                "expected_policy_epoch": snap.expected_policy_epoch,
                "live_policy_epoch": snap.live_policy_epoch,
                "expected_seat_epoch": snap.expected_seat_epoch,
                "live_seat_epoch": snap.live_seat_epoch,
                "expected_placement_epoch": snap.expected_placement_epoch,
                "live_placement_epoch": snap.live_placement_epoch,
                "delivery_owner_id": snap.delivery_owner_id,
                "live_delivery_owner_id": snap.live_delivery_owner_id,
                "delivery_fencing_seq": snap.delivery_fencing_seq,
                "live_delivery_fencing_seq": snap.live_delivery_fencing_seq,
            },
            "recovery": {
                "action": "stop_intake_verify_basis_and_reauthorize",
                "operation_id_preserved": basis.operation_id,
                "basis_key_sha256": basis.basis_key_sha256,
                "attempt_key": basis.attempt_key,
            },
            "effects": {
                "basis_written": 0,
                "drafts_written": 0,
                "links_written": 0,
                "receipts_written": 0,
                "outbox_written": 0,
            }
        })
        .to_string(),
    );
    prob
}

fn internal_err(err: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.store.sibling_draft_tx_error", err.to_string())
        .with_status(500)
}
