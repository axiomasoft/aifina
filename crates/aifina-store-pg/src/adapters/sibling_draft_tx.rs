//! Atomic PostgreSQL 19 transaction binding permanent basis `B`, `k4`/`h4`, DRAFT `d`,
//! deal link `D`, command receipt `q4`, and `sys_outbox` event (`C48b`, `Z288`, `Z290`, `Z291`).
//!
//! Enforces C47b admission (`policy_epoch`, `doc.primary.draft`, live S07 `SeatLeaseGrant`,
//! leader mode & background delegation), placement epoch, and live delivery ownership BOTH on
//! entry AND immediately before commit so any revocation or ownership transfer rolls back the
//! entire PG transaction with zero partial records.

use crate::adapters::sibling_basis::{
    BasisRecord, BasisReserveOutcome, ReserveBasisInput, find_by_basis, reserve_or_replay,
};
use aifina_core::{
    ActorKind, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};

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

/// Complete input for an atomic PostgreSQL sibling draft transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiblingDraftTxInput {
    /// Permanent basis `B` and attempt binding (`k4`, `h4`, `o4`, `d`, `q4`).
    pub basis: ReserveBasisInput,
    /// Accounting direction ID (`dir_...`).
    pub direction_id: String,
    /// Economic date (`YYYY-MM-DD`).
    pub economic_date: String,
    /// ISO-4217 currency code (`RUB`).
    pub currency: String,
    /// Total gross amount in `i64` minor units (`34050`).
    pub total_gross_minor: i64,
    /// Total VAT amount in `i64` minor units.
    pub total_tax_minor: i64,
    /// Canonical RFC 8785 JCS of the immutable Commerce snapshot (`SHA-256 == basis.body_digest_sha256`).
    pub document_jcs: String,
    /// Outbox event identifier (`evt_...` / `rcp_...`).
    pub event_id: String,
}

/// Result of an atomic sibling draft transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiblingDraftTxOutcome {
    /// First commit persisted `(B, k4/h4, d, D, q4, sys_outbox)` in one PG transaction.
    Created {
        /// Stored permanent basis row.
        record: BasisRecord,
        /// Canonical JCS receipt stored in `cmd_receipt` and `sys_outbox`.
        receipt_jcs: String,
    },
    /// Exact replay matched existing `(B, k4, h4, snapshot_revision)` with zero new effects.
    Replayed {
        /// Existing permanent basis row.
        record: BasisRecord,
        /// Original canonical JCS receipt from `cmd_receipt` with `idempotencyReplayed: true`.
        receipt_jcs: String,
    },
}

/// Fault-injection hook for verifying atomic rollback in integration tests (`Z290`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxFaultPoint {
    /// Normal execution with no injected fault.
    None,
    /// Abort before writer accepts the transaction.
    BeforeAccept,
    /// Abort inside the open PG transaction AFTER writing `B`, `d`, `D` and BEFORE `q4`/`sys_outbox`.
    BetweenDocAndReceipt,
}

/// Verifies C47b admission, placement epoch, leader mode, and live delivery ownership.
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
    let pg_placement_epoch: Option<i64> = sqlx::query_scalar(
        "SELECT NULLIF(current_setting('axioma.placement_epoch', true), '')::bigint",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(internal_err)?;
    let effective_placement = pg_placement_epoch.unwrap_or(snap.live_placement_epoch);
    if snap.expected_placement_epoch <= 0
        || snap.live_placement_epoch != snap.expected_placement_epoch
        || effective_placement != snap.expected_placement_epoch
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

/// Executes the full atomic sibling draft creation or exact replay inside an open PG transaction.
///
/// Saves `B` + `k4`/`h4` (`ext_sibling_draft_basis`), DRAFT `d` (`doc_header`), deal link `D`
/// (`ext_identity_link`), receipt `q4` (`cmd_receipt`), and outgoing fact (`sys_outbox`) in ONE
/// transaction, invoking `pre_commit_snapshot` right before `q4`/`sys_outbox` so any revocation
/// or ownership change rolls back the entire transaction with zero partial rows.
pub async fn execute_sibling_draft_in_tx<F>(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    input: &SiblingDraftTxInput,
    entry_snapshot: &PreCommitAdmissionSnapshot,
    pre_commit_snapshot: F,
    fault: TxFaultPoint,
    now_ms: i64,
) -> Result<SiblingDraftTxOutcome, ProblemDetails>
where
    F: FnOnce() -> Result<PreCommitAdmissionSnapshot, ProblemDetails>,
{
    if fault == TxFaultPoint::BeforeAccept {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Connection interrupted before writer acceptance.",
            )
            .with_status(503),
            "before_accept",
            entry_snapshot,
            &input.basis,
        ));
    }
    validate_input(ctx, input)?;
    verify_admission_in_tx(conn, ctx, entry_snapshot, "entry", &input.basis).await?;

    match reserve_or_replay(conn, &input.basis, now_ms).await? {
        BasisReserveOutcome::Replayed(existing) => {
            let stored = load_completed_receipt(conn, &existing).await?;
            Ok(SiblingDraftTxOutcome::Replayed {
                record: existing,
                receipt_jcs: stored,
            })
        }
        BasisReserveOutcome::Created(record) => {
            verify_deal_link_exists(conn, ctx, &input.basis, now_ms).await?;
            insert_draft_document(conn, ctx, input, now_ms).await?;
            insert_deal_document_link(conn, ctx, &input.basis, now_ms).await?;

            if fault == TxFaultPoint::BetweenDocAndReceipt {
                return Err(refusal(
                    ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "Interrupted between document creation and receipt commit; transaction rolled back.",
                    )
                    .with_status(503),
                    "between_doc_and_receipt",
                    entry_snapshot,
                    &input.basis,
                ));
            }

            let live_pre_commit = pre_commit_snapshot()?;
            verify_admission_in_tx(conn, ctx, &live_pre_commit, "pre_commit", &input.basis).await?;

            let receipt_jcs = build_receipt_jcs(&record, input, false)?;
            insert_receipt_and_outbox(conn, ctx, &record, input, &receipt_jcs, now_ms).await?;

            Ok(SiblingDraftTxOutcome::Created {
                record,
                receipt_jcs,
            })
        }
    }
}

/// Runs [`execute_sibling_draft_in_tx`] inside a dedicated PG transaction under `aifina_runtime`
/// role/GUC setup, committing only on `Ok` and rolling back completely on any `Err`.
#[expect(
    clippy::too_many_arguments,
    reason = "atomic PG transaction helper binds pool, role setup, admission snapshots, fault hook, and clock"
)]
pub async fn commit_sibling_draft_tx<S, F>(
    pool: &PgPool,
    ctx: &TenantCtx,
    input: &SiblingDraftTxInput,
    entry_snapshot: &PreCommitAdmissionSnapshot,
    setup_tx: S,
    pre_commit_snapshot: F,
    fault: TxFaultPoint,
    now_ms: i64,
) -> Result<SiblingDraftTxOutcome, ProblemDetails>
where
    S: for<'c> FnOnce(
        &'c mut PgConnection,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), sqlx::Error>> + Send + 'c>,
    >,
    F: FnOnce() -> Result<PreCommitAdmissionSnapshot, ProblemDetails>,
{
    if fault == TxFaultPoint::BeforeAccept {
        return Err(refusal(
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Connection interrupted before writer acceptance.",
            )
            .with_status(503),
            "before_accept",
            entry_snapshot,
            &input.basis,
        ));
    }
    let mut tx = pool.begin().await.map_err(internal_err)?;
    setup_tx(&mut tx).await.map_err(internal_err)?;
    match execute_sibling_draft_in_tx(
        &mut tx,
        ctx,
        input,
        entry_snapshot,
        pre_commit_snapshot,
        fault,
        now_ms,
    )
    .await
    {
        Ok(outcome) => {
            tx.commit().await.map_err(internal_err)?;
            Ok(outcome)
        }
        Err(prob) => {
            let _ = tx.rollback().await;
            Err(prob)
        }
    }
}

/// Dispatches a v2 `sibling.deal.create_invoice` payload inside an active `PgCommandBus`
/// transaction (`Dispatch::Deal`), enforcing C47b + placement + delivery ownership + permanent
/// basis `B` uniqueness and returning the canonical JCS receipt body for `cmd_receipt`/`sys_outbox`.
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
    let basis_obj = payload
        .get("basis")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("missing v2 basis object"))?;
    let attempt_obj = payload
        .get("attempt")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("missing v2 attempt object"))?;
    let doc_obj = payload
        .get("document")
        .ok_or_else(|| invalid("missing v2 document object"))?;
    let admission_val = payload
        .get("admission")
        .ok_or_else(|| invalid("missing v2 pre-commit admission snapshot"))?;
    let snap: PreCommitAdmissionSnapshot =
        serde_json::from_value(admission_val.clone()).map_err(|e| invalid(&e.to_string()))?;

    let str_field =
        |obj: &serde_json::Map<String, Value>, k: &str| -> Result<String, ProblemDetails> {
            obj.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| invalid(&format!("missing string field {k}")))
        };

    let attempt_key = str_field(attempt_obj, "attemptKey")?;
    if attempt_key != idempotency_key {
        return Err(invalid("attemptKey must match command idempotency key"));
    }
    let document_jcs = canonicalize_jcs_string(doc_obj).map_err(|e| invalid(&e.to_string()))?;
    let doc_id = payload
        .get("documentId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            PrefixedUlid::generate("doc")
                .map(|u| u.to_string())
                .unwrap_or_else(|_| "doc_01J00000000000000000000000".to_owned())
        });
    let cmd_receipt_id = ctx.correlation_id.to_string();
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
    let currency = doc_obj
        .get("currency")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing document.currency"))?
        .to_owned();
    let deal_uuid = doc_obj
        .get("dealId")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing document.dealId"))?
        .to_owned();
    let direction_id = doc_obj
        .get("directionId")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing document.directionId"))?
        .to_owned();
    let economic_date = doc_obj
        .get("economicDate")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("missing document.economicDate"))?
        .to_owned();
    let snapshot_revision = attempt_obj
        .get("snapshotRevision")
        .and_then(Value::as_i64)
        .filter(|&r| r >= 1)
        .ok_or_else(|| invalid("missing positive attempt.snapshotRevision"))?;

    let input = SiblingDraftTxInput {
        basis: ReserveBasisInput {
            org_id: str_field(basis_obj, "tenantOrgId")?,
            basis_key_sha256: payload
                .get("basisKeySha256")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .ok_or_else(|| invalid("missing basisKeySha256"))?,
            external_system: str_field(basis_obj, "externalSystem")?,
            source_kind: str_field(basis_obj, "sourceKind")?,
            source_id: str_field(basis_obj, "sourceId")?,
            target_kind: str_field(basis_obj, "targetKind")?,
            settlement_part_id: str_field(basis_obj, "settlementPartId")?,
            deal_uuid,
            snapshot_revision,
            attempt_key,
            body_digest_sha256: str_field(attempt_obj, "bodyDigestSha256")?,
            operation_id: str_field(attempt_obj, "operationId")?,
            document_id: doc_id,
            cmd_receipt_id,
        },
        direction_id,
        economic_date,
        currency,
        total_gross_minor,
        total_tax_minor,
        document_jcs,
        event_id: PrefixedUlid::generate("evt")
            .map_err(internal_err)?
            .to_string(),
    };

    validate_input(ctx, &input)?;
    verify_admission_in_tx(conn, ctx, &snap, "entry", &input.basis).await?;
    match reserve_or_replay(conn, &input.basis, now_ms).await? {
        BasisReserveOutcome::Replayed(existing) => build_receipt_jcs(&existing, &input, true),
        BasisReserveOutcome::Created(record) => {
            verify_deal_link_exists(conn, ctx, &input.basis, now_ms).await?;
            insert_draft_document(conn, ctx, &input, now_ms).await?;
            insert_deal_document_link(conn, ctx, &input.basis, now_ms).await?;
            verify_admission_in_tx(conn, ctx, &snap, "pre_commit", &input.basis).await?;
            build_receipt_jcs(&record, &input, false)
        }
    }
}

/// Guards legacy v1 `Dispatch::Deal` writes against overwriting or duplicating an already-claimed
/// v2 basis or attempt key (`Проверка возврата`).
pub async fn guard_legacy_write(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    idempotency_key: &str,
) -> Result<(), ProblemDetails> {
    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ext_sibling_draft_basis') IS NOT NULL")
            .fetch_one(&mut *conn)
            .await
            .map_err(internal_err)?;
    if !table_exists {
        return Ok(());
    }
    let claimed: Option<String> = sqlx::query_scalar(
        "SELECT document_id FROM public.ext_sibling_draft_basis \
          WHERE org_id = $1 AND attempt_key = $2 LIMIT 1",
    )
    .bind(ctx.org_id.as_str())
    .bind(idempotency_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(internal_err)?;
    if claimed.is_some() {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.legacy_write_forbidden",
            "Legacy v1 write is forbidden for a basis already protected by v2 reservation.",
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

fn validate_input(ctx: &TenantCtx, input: &SiblingDraftTxInput) -> Result<(), ProblemDetails> {
    if input.basis.org_id != ctx.org_id.as_str() {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Basis org_id does not match authenticated TenantCtx.",
        )
        .with_status(403));
    }
    if input.basis.target_kind == "UPD_503" {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Commercial invoice draft cannot silently map to UPD_503 without methodologist approval.",
        )
        .with_status(422));
    }
    if input.total_gross_minor < 0 || input.total_tax_minor < 0 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Draft totals must be non-negative minor units.",
        )
        .with_status(422));
    }
    let parsed_doc: Value = serde_json::from_str(&input.document_jcs).map_err(|e| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(422)
    })?;
    let computed_h4 = jcs_sha256_hex(&parsed_doc).map_err(internal_err)?;
    if computed_h4 != input.basis.body_digest_sha256 {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.basis_body_conflict",
            "Computed RFC 8785 JCS digest does not match claimed body_digest_sha256 (h4).",
        )
        .with_status(409));
    }
    Ok(())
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

async fn insert_draft_document(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    input: &SiblingDraftTxInput,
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
    .bind(&input.basis.document_id)
    .bind(&input.basis.target_kind)
    .bind(&input.economic_date)
    .bind(&input.currency)
    .bind(&input.direction_id)
    .bind(now_ms)
    .bind(input.total_gross_minor)
    .bind(input.total_tax_minor)
    .bind(&input.document_jcs)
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

async fn insert_receipt_and_outbox(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    record: &BasisRecord,
    input: &SiblingDraftTxInput,
    receipt_jcs: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "INSERT INTO public.cmd_receipt (
            id, org_id, command_type, idempotency_key, payload_sha256,
            status, status_code, result_json, created_at, updated_at
        ) VALUES ($1, $2, 'sibling.deal.create_invoice', $3, $4, 'COMPLETED', 201, $5, $6, $6)",
    )
    .bind(&record.cmd_receipt_id)
    .bind(ctx.org_id.as_str())
    .bind(&record.attempt_key)
    .bind(&record.body_digest_sha256)
    .bind(receipt_jcs)
    .bind(now_ms)
    .execute(&mut *conn)
    .await
    .map_err(internal_err)?;

    sqlx::query(
        "INSERT INTO public.sys_outbox (
            event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms
        ) VALUES ($1, $2, 'sibling.deal.create_invoice', $3, 'PENDING', $4, $4)",
    )
    .bind(&input.event_id)
    .bind(ctx.org_id.as_str())
    .bind(receipt_jcs)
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
        "SELECT id, payload_sha256, status, result_json FROM public.cmd_receipt \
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
    let sha: String = row.try_get("payload_sha256").map_err(internal_err)?;
    let status: String = row.try_get("status").map_err(internal_err)?;
    let raw: Option<String> = row.try_get("result_json").map_err(internal_err)?;
    if receipt_id != existing.cmd_receipt_id
        || sha != existing.body_digest_sha256
        || status != "COMPLETED"
    {
        return Err(ProblemDetails::from_code(
            "aifina.sibling.receipt_mismatch",
            "Stored command receipt does not match basis record.",
        )
        .with_status(409));
    }
    let mut val: Value =
        serde_json::from_str(&raw.ok_or_else(|| internal_err("missing result_json"))?)
            .map_err(internal_err)?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert("idempotencyReplayed".into(), Value::Bool(true));
    }
    canonicalize_jcs_string(&val).map_err(internal_err)
}

fn build_receipt_jcs(
    record: &BasisRecord,
    input: &SiblingDraftTxInput,
    replayed: bool,
) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(&json!({
        "invoiceId": record.document_id,
        "aggregateId": record.document_id,
        "cmdReceiptId": record.cmd_receipt_id,
        "basisKeySha256": record.basis_key_sha256,
        "attemptKey": record.attempt_key,
        "bodyDigestSha256": record.body_digest_sha256,
        "operationId": record.operation_id,
        "dealUuid": record.deal_uuid,
        "snapshotRevision": record.snapshot_revision,
        "documentVersion": record.document_version,
        "status": record.status,
        "totalGross": {
            "minor": input.total_gross_minor.to_string(),
            "currency": input.currency,
        },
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
