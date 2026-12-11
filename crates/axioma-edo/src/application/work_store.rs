//! Dual-DB EDO work store over [`DualDbSqlTx`] (`edo_mailbox`, `edo_envelope`, `sync_outbox`).

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, DualDbSqlTx, SqlParam};
use serde_json::json;

pub use crate::application::work_types::{
    CommitPullPageInput, MailboxRecord, StageOutboundInput, StoredEnvelopeSummary,
};
use crate::application::work_types::{decode_envelope_row, decode_mailbox_row};
use crate::domain::{
    EdoDeliveryEffect, EnvelopeDirection, EnvelopeState, Mailbox, OperatorCode, conflict, invalid,
    jcs,
};
use crate::ports::{EdoWorkChange, EdoWorkItem};

/// Canonical outbox item type for EDO delivery work items.
pub const EDO_WORK_ITEM_TYPE: &str = "edo.delivery.work";
/// Canonical cross-vertical fact topic emitted when an inbound EDO document enters custody.
pub const EDO_DOCUMENT_RECEIVED_FACT: &str = "urn:axioma:fact:edo.document.received@v1";

/// Two-short-TX storage boundary implemented by PostgreSQL 19 (`TenantTx`) and SQLite3MC (`LocalImmediateTx`).
pub trait EdoWorkStore: Send + Sync {
    /// Runs one short storage transaction (`Load` before I/O, or `Finish` after custody replication).
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        delivery_key: &'a str,
        change: EdoWorkChange,
    ) -> BoxFuture<'a, Result<Option<EdoWorkItem>, ProblemDetails>>;
}

/// Verifies organization-wide visibility (`visible_direction_ids == "*"`) and org ownership.
pub async fn ensure_mailbox_scope(
    tx: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
) -> Result<(), ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "axioma.authz.access_denied",
            "EDO mailbox operations require organization-wide visibility",
        )
        .with_status(403));
    }
    tx.verify_org(ctx).await
}

/// Registers or updates an organization mailbox in `edo_mailbox`, returning its [`PrefixedUlid`].
pub async fn upsert_mailbox(
    tx: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    mailbox: &Mailbox,
    endpoint_uri: Option<&str>,
    overlap_window_seconds: u32,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    ensure_mailbox_scope(tx, ctx).await?;
    let org = ctx.org_id.as_str();
    let op = mailbox.operator_code.normalized();
    let box_id = mailbox.box_id.as_str();
    if op.is_empty() || box_id.trim().is_empty() {
        return Err(invalid("operator_code and box_id must not be empty"));
    }
    let fresh_id = PrefixedUlid::generate("mbx").map_err(invalid)?;
    let rows = tx
        .query_rows(
            "INSERT INTO edo_mailbox(org_id,id,operator_code,box_id,endpoint_uri,overlap_window_seconds,status,updated_at_ms) \
             VALUES($1,$2,$3,$4,$5,$6,'ACTIVE',$7) \
             ON CONFLICT(org_id,operator_code,box_id) \
             DO UPDATE SET endpoint_uri=COALESCE(excluded.endpoint_uri,edo_mailbox.endpoint_uri), \
             overlap_window_seconds=excluded.overlap_window_seconds, updated_at_ms=excluded.updated_at_ms \
             RETURNING id",
            vec![
                SqlParam::from(org),
                SqlParam::from(fresh_id.as_str()),
                SqlParam::from(op),
                SqlParam::from(box_id),
                SqlParam::from(endpoint_uri.map(str::to_owned)),
                SqlParam::from(i64::from(overlap_window_seconds)),
                SqlParam::from(now_ms),
            ],
        )
        .await?;
    let id_str = rows
        .first()
        .ok_or_else(|| invalid("edo_mailbox upsert returned no row"))?
        .s("id")?;
    PrefixedUlid::parse(&id_str).map_err(invalid)
}

/// Loads the committed mailbox record and current cursor from `edo_mailbox`.
pub async fn load_mailbox_cursor(
    tx: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    mailbox: &Mailbox,
) -> Result<Option<MailboxRecord>, ProblemDetails> {
    ensure_mailbox_scope(tx, ctx).await?;
    let rows = tx
        .query_rows(
            "SELECT id,operator_code,box_id,endpoint_uri,cursor_jcs,overlap_window_seconds,status \
             FROM edo_mailbox WHERE org_id=$1 AND operator_code=$2 AND box_id=$3 AND is_deleted=0",
            vec![
                SqlParam::from(ctx.org_id.as_str()),
                SqlParam::from(mailbox.operator_code.normalized()),
                SqlParam::from(mailbox.box_id.as_str()),
            ],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    decode_mailbox_row(row).map(Some)
}

/// TX 1: stages an outbound envelope (`QUEUED`) and appends a delivery item into `sync_outbox`.
pub async fn stage_outbound_envelope(
    tx: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    input: &StageOutboundInput<'_>,
) -> Result<PrefixedUlid, ProblemDetails> {
    ensure_mailbox_scope(tx, ctx).await?;
    let org = ctx.org_id.as_str();
    let mailbox_id = upsert_mailbox(tx, ctx, input.mailbox, None, 60, input.now_ms).await?;
    let env_id = PrefixedUlid::generate("env").map_err(invalid)?;
    let refs_jcs = jcs(&input.custody_refs)?;

    tx.execute(
        "INSERT INTO edo_envelope(org_id,id,mailbox_id,operator_code,box_id,document_id,direction,counterparty_participant_id,state,custody_refs_jcs,updated_at_ms) \
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        vec![
            SqlParam::from(org),
            SqlParam::from(env_id.as_str()),
            SqlParam::from(mailbox_id.as_str()),
            SqlParam::from(input.mailbox.operator_code.normalized()),
            SqlParam::from(input.mailbox.box_id.as_str()),
            SqlParam::from(input.document_id.map(|d| d.as_str().to_owned())),
            SqlParam::from(EnvelopeDirection::Outbound.as_str()),
            SqlParam::from(input.counterparty_participant_id),
            SqlParam::from(EnvelopeState::Queued.as_str()),
            SqlParam::Json(refs_jcs),
            SqlParam::from(input.now_ms),
        ],
    )
    .await?;

    let outbox_id = PrefixedUlid::generate("obx").map_err(invalid)?;
    tx.execute(
        "INSERT INTO sync_outbox(org_id,id,idempotency_key,item_type,aggregate_id,logical_version,payload,policy,status,attempt_count,next_attempt_at) \
         VALUES($1,$2,$3,$4,$5,1,$6,'AT_LEAST_ONCE','PENDING',0,$7)",
        vec![
            SqlParam::from(org),
            SqlParam::from(outbox_id.as_str()),
            SqlParam::from(input.delivery_key),
            SqlParam::from(EDO_WORK_ITEM_TYPE),
            SqlParam::from(env_id.as_str()),
            SqlParam::Json(jcs(input.effect)?),
            SqlParam::from(input.now_ms),
        ],
    )
    .await?;
    Ok(env_id)
}

/// TX 2: CAS-verifies `edo_mailbox.cursor_jcs`, upserts custody-backed envelopes, advances cursor,
/// and emits canonical `urn:axioma:fact:edo.document.received@v1` facts into `sync_outbox`.
pub async fn commit_pull_page(
    tx: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    input: &CommitPullPageInput<'_>,
) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
    ensure_mailbox_scope(tx, ctx).await?;
    let org = ctx.org_id.as_str();
    let op = input.mailbox.operator_code.normalized();
    let box_id = input.mailbox.box_id.as_str();
    tx.lock_entity(org, &jcs(input.mailbox)?).await?;

    let mbx = match load_mailbox_cursor(tx, ctx, input.mailbox).await? {
        Some(record) => record,
        None => {
            let id = upsert_mailbox(tx, ctx, input.mailbox, None, 60, input.now_ms).await?;
            MailboxRecord {
                id,
                operator_code: OperatorCode(op.clone()),
                box_id: input.mailbox.box_id.clone(),
                endpoint_uri: None,
                cursor_jcs: None,
                overlap_window_seconds: 60,
                status: "ACTIVE".to_owned(),
            }
        }
    };

    if input.next_cursor.is_some() && mbx.cursor_jcs.as_deref() != input.expected_cursor {
        return Err(conflict("mailbox cursor advanced concurrently"));
    }

    let mut saved_ids = Vec::with_capacity(input.envelopes.len());
    for pulled in input.envelopes {
        let fresh_id = PrefixedUlid::generate("env").map_err(invalid)?;
        let merged_refs_jcs = jcs(&pulled.custody_refs)?;
        let rows = tx
            .query_rows(
                "INSERT INTO edo_envelope(org_id,id,mailbox_id,operator_code,box_id,document_id,direction,counterparty_participant_id,message_id,entity_id,state,custody_refs_jcs,metadata_jcs,updated_at_ms) \
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) \
                 ON CONFLICT(org_id,operator_code,box_id,message_id,entity_id) \
                 DO UPDATE SET state=excluded.state, custody_refs_jcs=excluded.custody_refs_jcs, updated_at_ms=excluded.updated_at_ms \
                 RETURNING id",
                vec![
                    SqlParam::from(org),
                    SqlParam::from(fresh_id.as_str()),
                    SqlParam::from(mbx.id.as_str()),
                    SqlParam::from(op.as_str()),
                    SqlParam::from(box_id),
                    SqlParam::from(pulled.document_id.as_ref().map(|d| d.as_str().to_owned())),
                    SqlParam::from(EnvelopeDirection::Inbound.as_str()),
                    SqlParam::from(pulled.counterparty_participant_id.as_str()),
                    SqlParam::from(pulled.message_id.as_str()),
                    SqlParam::from(pulled.entity_id.as_str()),
                    SqlParam::from(pulled.state.as_str()),
                    SqlParam::Json(merged_refs_jcs),
                    SqlParam::from(pulled.metadata_jcs.clone()),
                    SqlParam::from(input.now_ms),
                ],
            )
            .await?;
        let env_id_str = rows
            .first()
            .ok_or_else(|| invalid("edo_envelope upsert returned no row"))?
            .s("id")?;
        let env_id = PrefixedUlid::parse(&env_id_str).map_err(invalid)?;

        let fact_payload = jcs(&json!({
            "topic": EDO_DOCUMENT_RECEIVED_FACT,
            "orgId": org,
            "envelopeId": env_id.as_str(),
            "operatorCode": op.as_str(),
            "boxId": box_id,
            "messageId": pulled.message_id.as_str(),
            "entityId": pulled.entity_id.as_str(),
            "state": pulled.state.as_str(),
            "custodyRefs": pulled.custody_refs,
            "occurredAtEpochSeconds": pulled.occurred_at_epoch_seconds
        }))?;
        let fact_id = PrefixedUlid::generate("obx").map_err(invalid)?;
        let fact_key = format!(
            "edo-received:{}:{}:{}",
            op, pulled.message_id, pulled.entity_id
        );
        tx.execute(
            "INSERT INTO sync_outbox(org_id,id,idempotency_key,item_type,aggregate_id,logical_version,payload,policy,status,attempt_count,next_attempt_at) \
             VALUES($1,$2,$3,$4,$5,1,$6,'AT_LEAST_ONCE','PENDING',0,$7)",
            vec![
                SqlParam::from(org),
                SqlParam::from(fact_id.as_str()),
                SqlParam::from(fact_key),
                SqlParam::from(EDO_DOCUMENT_RECEIVED_FACT),
                SqlParam::from(env_id.as_str()),
                SqlParam::Json(fact_payload),
                SqlParam::from(input.now_ms),
            ],
        )
        .await?;
        saved_ids.push(env_id);
    }

    if let Some(next_token) = input.next_cursor {
        tx.execute(
            "UPDATE edo_mailbox SET cursor_jcs=$3, updated_at_ms=$4 WHERE org_id=$1 AND id=$2",
            vec![
                SqlParam::from(org),
                SqlParam::from(mbx.id.as_str()),
                SqlParam::Json(next_token.to_owned()),
                SqlParam::from(input.now_ms),
            ],
        )
        .await?;
    }
    Ok(saved_ids)
}

/// Transitions an envelope's FSM state under an org-scoped lock, rejecting illegal transitions.
pub async fn transition_envelope_state(
    tx: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    envelope_id: &PrefixedUlid,
    next: EnvelopeState,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    ensure_mailbox_scope(tx, ctx).await?;
    let org = ctx.org_id.as_str();
    tx.lock_entity(org, envelope_id.as_str()).await?;
    let rows = tx
        .query_rows(
            "SELECT state FROM edo_envelope WHERE org_id=$1 AND id=$2 AND is_deleted=0",
            vec![SqlParam::from(org), SqlParam::from(envelope_id.as_str())],
        )
        .await?;
    let current_str = rows
        .first()
        .ok_or_else(|| {
            ProblemDetails::from_code("axioma.edo.not_found", "envelope absent").with_status(404)
        })?
        .s("state")?;
    let current = EnvelopeState::parse(&current_str)?;
    if !current.can_transition_to(next) {
        return Err(conflict(format!(
            "illegal envelope transition {} -> {}",
            current.as_str(),
            next.as_str()
        )));
    }
    tx.execute(
        "UPDATE edo_envelope SET state=$3, updated_at_ms=$4 WHERE org_id=$1 AND id=$2",
        vec![
            SqlParam::from(org),
            SqlParam::from(envelope_id.as_str()),
            SqlParam::from(next.as_str()),
            SqlParam::from(now_ms),
        ],
    )
    .await?;
    Ok(())
}

/// Lists the most recent organization envelopes from `edo_envelope`.
pub async fn list_envelopes(
    tx: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    limit: u32,
) -> Result<Vec<StoredEnvelopeSummary>, ProblemDetails> {
    ensure_mailbox_scope(tx, ctx).await?;
    let capped = i64::from(limit.clamp(1, 500));
    let rows = tx
        .query_rows(
            "SELECT id,mailbox_id,operator_code,box_id,document_id,direction,counterparty_participant_id,message_id,entity_id,state,custody_refs_jcs,updated_at_ms \
             FROM edo_envelope WHERE org_id=$1 AND is_deleted=0 ORDER BY id DESC LIMIT $2",
            vec![SqlParam::from(ctx.org_id.as_str()), SqlParam::from(capped)],
        )
        .await?;
    rows.iter().map(decode_envelope_row).collect()
}

/// Single-source Dual-DB transition helper applying [`EdoWorkChange`] inside an active [`DualDbSqlTx`].
pub struct DualDbEdoWorkStore;

impl DualDbEdoWorkStore {
    /// Executes TX 1 (`Load`) or TX 2 (`Finish`) against `sync_outbox`, `edo_mailbox`, and `edo_envelope`.
    pub async fn apply_in_tx(
        tx: &mut impl DualDbSqlTx,
        ctx: &TenantCtx,
        delivery_key: &str,
        change: EdoWorkChange,
    ) -> Result<Option<EdoWorkItem>, ProblemDetails> {
        ensure_mailbox_scope(tx, ctx).await?;
        let org = ctx.org_id.as_str();
        tx.lock_entity(org, delivery_key).await?;
        let rows = tx
            .query_rows(
                "SELECT id,payload FROM sync_outbox WHERE org_id=$1 AND idempotency_key=$2 AND item_type=$3 AND status='PENDING'",
                vec![
                    SqlParam::from(org),
                    SqlParam::from(delivery_key),
                    SqlParam::from(EDO_WORK_ITEM_TYPE),
                ],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let work_id = PrefixedUlid::parse(&row.s("id")?).map_err(invalid)?;
        let effect: EdoDeliveryEffect =
            serde_json::from_str(&row.s("payload")?).map_err(invalid)?;
        let mailbox_record = load_mailbox_cursor(tx, ctx, &effect.mailbox).await?;
        let cursor = mailbox_record.and_then(|m| m.cursor_jcs);

        match change {
            EdoWorkChange::Load => Ok(Some(EdoWorkItem {
                id: work_id,
                effect,
                cursor,
            })),
            EdoWorkChange::Finish {
                expected_cursor,
                next_cursor,
                envelopes,
                has_more,
                now_ms,
            } => {
                commit_pull_page(
                    tx,
                    ctx,
                    &CommitPullPageInput {
                        mailbox: &effect.mailbox,
                        expected_cursor: expected_cursor.as_deref(),
                        next_cursor: next_cursor.as_deref(),
                        envelopes: &envelopes,
                        now_ms,
                    },
                )
                .await?;
                if !has_more {
                    tx.execute(
                        "UPDATE sync_outbox SET status='SENT' WHERE org_id=$1 AND id=$2",
                        vec![SqlParam::from(org), SqlParam::from(work_id.as_str())],
                    )
                    .await?;
                }
                Ok(None)
            }
        }
    }
}
