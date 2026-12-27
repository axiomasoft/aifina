//! Shared Dual-DB transition applying confirmed external TKS receipt events onto `0020`
//! (`ru_tks_receipt_event` and `ru_tks_receipt_discrepancy`) without losing prior stages,
//! duplicating identical messages, or attaching foreign/mismatched receipts (`J25d`).

use super::{demands::forbidden, invalid};
use aifina_authz::{PersonaId, ability_catalog::lookup_ability};
use aifina_core::{ActorKind, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::sql::SqlParam;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

#[cfg(test)]
#[path = "tests/receipt_events.rs"]
mod tests;

fn opt_text(s: Option<&str>) -> SqlParam {
    SqlParam::OptText(s.map(str::to_owned))
}

/// Verified inbound receipt origin (`LOCAL_RESERVATION` and `LEGACY_BACKFILL` are excluded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptSource {
    /// Authenticated operator push callback.
    OperatorCallback,
    /// Authenticated operator polling response.
    OperatorPoll,
}

impl ReceiptSource {
    const fn as_str(self) -> &'static str {
        match self {
            Self::OperatorCallback => "OPERATOR_CALLBACK",
            Self::OperatorPoll => "OPERATOR_POLL",
        }
    }
}

/// External receipt stage (`QUEUED`/`SENT` local reservation states cannot be confirmed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStage {
    /// Accepted by the EDI/TKS operator intermediary.
    DeliveredOperator,
    /// Received by the tax authority.
    ReceivedFns,
    /// Authority requested clarification/explanation.
    ClarificationRequested,
    /// Final acceptance by the tax authority.
    Accepted,
    /// Final rejection by the tax authority (requires `reason_code`).
    Rejected,
}

impl ReceiptStage {
    /// Canonical uppercase stage token stored in `ru_tks_docflow` and `ru_tks_receipt_event`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeliveredOperator => "DELIVERED_OPERATOR",
            Self::ReceivedFns => "RECEIVED_FNS",
            Self::ClarificationRequested => "CLARIFICATION_REQUESTED",
            Self::Accepted => "ACCEPTED",
            Self::Rejected => "REJECTED",
        }
    }

    const fn is_terminal(self) -> bool {
        matches!(self, Self::Accepted | Self::Rejected)
    }

    fn rank(s: &str) -> u8 {
        match s {
            "QUEUED" => 0,
            "SENT" => 1,
            "DELIVERED_OPERATOR" => 2,
            "RECEIVED_FNS" => 3,
            "CLARIFICATION_REQUESTED" => 4,
            "ACCEPTED" | "REJECTED" => 5,
            _ => 0,
        }
    }
}

/// Incoming verified receipt observation bound to org, submission, version, recipient, and message.
#[derive(Debug, Clone)]
pub struct IncomingReceiptEvent {
    /// Organization reported by the operator receipt.
    pub org_id: String,
    /// Linked outgoing submission identifier (`S2`/`S3`), if tied to a filing.
    pub submission_id: Option<String>,
    /// Linked tax return snapshot identifier (`R2`/`R3`), if tied to a filing.
    pub snapshot_id: Option<String>,
    /// Recipient 4-char authority code.
    pub fns_authority_code: Option<String>,
    /// Operator identifier.
    pub operator_name: String,
    /// Operator docflow identifier.
    pub operator_docflow_id: String,
    /// Unique external message identifier within `(org_id, operator_name, operator_docflow_id)`.
    pub message_id: String,
    /// Observed stage.
    pub stage: ReceiptStage,
    /// Verified external origin.
    pub source: ReceiptSource,
    /// Lowercase 64-char SHA-256 hex digest of verified operator receipt evidence.
    pub evidence_sha256: String,
    /// Durable reference to the verified operator receipt artifact.
    pub evidence_ref: String,
    /// Optional reason code (mandatory for [`ReceiptStage::Rejected`]).
    pub reason_code: Option<String>,
    /// Original attempt key (e.g. Q2) kept on discrepancy records for authorized reconciliation.
    pub original_attempt_key: Option<String>,
    /// Timestamp when the event occurred at the operator (epoch ms).
    pub occurred_at_ms: i64,
    /// Local recording timestamp (epoch ms).
    pub recorded_at_ms: i64,
}

/// Optional read cursor committed atomically with the receipt event in the same transaction.
#[derive(Debug, Clone)]
pub struct CursorAdvance {
    /// Cursor topic stored in `sys_outbox`.
    pub topic: String,
    /// Next cursor token string.
    pub next_cursor_token: String,
    /// Timestamp stored on the cursor row (epoch ms).
    pub occurred_at_ms: i64,
}

/// Outcome of applying an incoming receipt event to a docflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptApplyOutcome {
    /// Event persisted; `advanced_docflow` indicates whether `ru_tks_docflow.state` moved forward.
    Applied {
        /// Newly created `tkr_...` event id.
        event_id: String,
        /// Target docflow id.
        docflow_id: String,
        /// Applied stage token.
        stage: String,
        /// Whether `ru_tks_docflow.state` advanced.
        advanced_docflow: bool,
    },
    /// Exact same `message_id` and payload were already recorded (no-op).
    DuplicateReplay {
        /// Existing `tkr_...` event id.
        existing_event_id: String,
        /// Target docflow id.
        docflow_id: String,
    },
    /// Event rejected from changing the outcome and logged to `ru_tks_receipt_discrepancy`.
    DiscrepancyRecorded {
        /// Newly created or existing `tkd_...` discrepancy id.
        discrepancy_id: String,
        /// Discrepancy kind token.
        kind: String,
        /// Target docflow id, if resolved inside `ctx.org_id`.
        docflow_id: Option<String>,
        /// Previously confirmed terminal stage preserved unchanged, if any.
        preserved_terminal: Option<String>,
    },
}

fn require_reconcile_access(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.actor_kind == ActorKind::Ai {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "AI agents cannot record external receipt evidence",
        )
        .with_status(403));
    }
    let persona = if ctx.active_role_id == "standalone_owner" {
        Some(PersonaId::ChiefAccountant)
    } else {
        PersonaId::parse(&ctx.active_role_id)
    };
    let allowed = persona.is_some_and(|p| {
        let spec = p.spec();
        !spec.read_only
            && lookup_ability("tax.register.read")
                .is_some_and(|ability| spec.ability_mask.contains_bit(ability.bit_index))
    });
    if !allowed {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "non-read-only tax.register.read required to reconcile receipts",
        )
        .with_status(403));
    }
    Ok(())
}

fn is_lower_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn new_prefixed(prefix: &str) -> Result<String, ProblemDetails> {
    let raw = aifina_core::TaxId::generate().to_string();
    let suffix = raw
        .split_once('_')
        .map(|(_, s)| s)
        .ok_or_else(|| invalid("invalid generated ulid"))?;
    let id = format!("{prefix}_{suffix}");
    let _ = PrefixedUlid::parse(&id).map_err(invalid)?;
    Ok(id)
}

#[expect(
    clippy::too_many_arguments,
    reason = "single helper inserts one discrepancy record without losing context fields"
)]
async fn save_discrepancy(
    db: &mut impl TaxStorePort,
    org: &str,
    docflow_id: Option<&str>,
    submission_id: Option<&str>,
    event: &IncomingReceiptEvent,
    kind: &str,
    existing_terminal: Option<&str>,
    detail: &str,
) -> Result<ReceiptApplyOutcome, ProblemDetails> {
    let existing = db
        .rows(
            "SELECT id FROM ru_tks_receipt_discrepancy \
             WHERE org_id=$1 AND operator_name=$2 AND operator_docflow_id=$3 \
               AND message_id=$4 AND discrepancy_kind=$5",
            vec![
                org.into(),
                event.operator_name.as_str().into(),
                event.operator_docflow_id.as_str().into(),
                event.message_id.as_str().into(),
                kind.into(),
            ],
        )
        .await?;
    let discrepancy_id = if let Some(row) = existing.first() {
        row["id"].clone()
    } else {
        let id = new_prefixed("tkd")?;
        let sha = is_lower_sha256(&event.evidence_sha256).then_some(event.evidence_sha256.as_str());
        db.execute(
            "INSERT INTO ru_tks_receipt_discrepancy (\
                id,org_id,docflow_id,submission_id,original_attempt_key,\
                operator_name,operator_docflow_id,message_id,discrepancy_kind,\
                existing_terminal_stage,incoming_stage,incoming_evidence_sha256,\
                detail,recorded_at_ms\
             ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
            vec![
                id.as_str().into(),
                org.into(),
                opt_text(docflow_id),
                opt_text(submission_id),
                opt_text(event.original_attempt_key.as_deref()),
                event.operator_name.as_str().into(),
                event.operator_docflow_id.as_str().into(),
                event.message_id.as_str().into(),
                kind.into(),
                opt_text(existing_terminal),
                event.stage.as_str().into(),
                opt_text(sha),
                detail.into(),
                event.recorded_at_ms.into(),
            ],
        )
        .await?;
        id
    };
    Ok(ReceiptApplyOutcome::DiscrepancyRecorded {
        discrepancy_id,
        kind: kind.to_owned(),
        docflow_id: docflow_id.map(str::to_owned),
        preserved_terminal: existing_terminal.map(str::to_owned),
    })
}

/// Validates and atomically applies a confirmed external receipt event inside the caller's
/// transaction (`ru_tks_receipt_event`, monotonic `ru_tks_docflow` advance, optional read cursor).
/// Mismatches, stale post-terminal stages, and conflicting terminals are preserved in
/// `ru_tks_receipt_discrepancy` without altering any confirmed outcome.
pub async fn apply_confirmed_receipt_event(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    event: &IncomingReceiptEvent,
    cursor_update: Option<&CursorAdvance>,
) -> Result<ReceiptApplyOutcome, ProblemDetails> {
    require_reconcile_access(ctx)?;
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    if event.operator_name.trim().is_empty()
        || event.operator_docflow_id.trim().is_empty()
        || event.message_id.trim().is_empty()
    {
        return Err(invalid("operator, docflow, and message id are required"));
    }
    if event.occurred_at_ms < 0 || event.recorded_at_ms < 0 {
        return Err(invalid("invalid receipt timestamp"));
    }
    db.lock(
        org,
        &format!("{}/{}", event.operator_name, event.operator_docflow_id),
    )
    .await?;

    // Cross-organization receipt must never attach to any docflow, even on matching numbers.
    if event.org_id != org {
        return save_discrepancy(
            db,
            org,
            None,
            None,
            event,
            "TENANT_MISMATCH",
            None,
            "receipt organization does not match caller organization",
        )
        .await;
    }

    // Missing cryptographic digest, reference, or rejection reason keeps outcome unchanged.
    if !is_lower_sha256(&event.evidence_sha256)
        || event.evidence_ref.trim().is_empty()
        || (event.stage == ReceiptStage::Rejected
            && event
                .reason_code
                .as_deref()
                .is_none_or(|r| r.trim().is_empty()))
    {
        return save_discrepancy(
            db,
            org,
            None,
            None,
            event,
            "MISSING_EVIDENCE",
            None,
            "confirmed receipt requires digest, reference, and rejection reason",
        )
        .await;
    }

    let dup_rows = db
        .rows(
            "SELECT id,docflow_id,stage,evidence_status,evidence_sha256,evidence_ref,snapshot_id,fns_authority_code \
             FROM ru_tks_receipt_event \
             WHERE org_id=$1 AND operator_name=$2 AND operator_docflow_id=$3 AND message_id=$4",
            vec![
                org.into(),
                event.operator_name.as_str().into(),
                event.operator_docflow_id.as_str().into(),
                event.message_id.as_str().into(),
            ],
        )
        .await?;
    if let Some(row) = dup_rows.first() {
        let same = row.get("stage").map(String::as_str) == Some(event.stage.as_str())
            && row.get("evidence_status").map(String::as_str) == Some("CONFIRMED_EVIDENCE")
            && row.get("evidence_sha256").map(String::as_str)
                == Some(event.evidence_sha256.as_str())
            && row.get("evidence_ref").map(String::as_str) == Some(event.evidence_ref.as_str())
            && row.get("snapshot_id").map(String::as_str) == event.snapshot_id.as_deref()
            && row.get("fns_authority_code").map(String::as_str)
                == event.fns_authority_code.as_deref();
        if same {
            return Ok(ReceiptApplyOutcome::DuplicateReplay {
                existing_event_id: row["id"].clone(),
                docflow_id: row["docflow_id"].clone(),
            });
        }
        return save_discrepancy(
            db,
            org,
            row.get("docflow_id").map(String::as_str),
            event.submission_id.as_deref(),
            event,
            "DUPLICATE_PAYLOAD_DIFF",
            None,
            "duplicate message_id arrived with altered receipt fields",
        )
        .await;
    }

    let flow_rows = db
        .rows(
            "SELECT id,submission_id,state,CAST(updated_at_ms AS TEXT) AS stamp \
             FROM ru_tks_docflow \
             WHERE org_id=$1 AND operator_name=$2 AND operator_docflow_id=$3",
            vec![
                org.into(),
                event.operator_name.as_str().into(),
                event.operator_docflow_id.as_str().into(),
            ],
        )
        .await?;
    let Some(flow) = flow_rows.first() else {
        return Err(forbidden());
    };
    let docflow_id = flow["id"].as_str();
    let stored_sub = flow
        .get("submission_id")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    let stored_state = flow["state"].as_str();
    let stored_stamp = flow["stamp"].parse::<i64>().map_err(invalid)?;

    let term_rows = db
        .rows(
            "SELECT stage FROM ru_tks_receipt_event \
             WHERE org_id=$1 AND docflow_id=$2 AND evidence_status='CONFIRMED_EVIDENCE' \
               AND stage IN ('ACCEPTED','REJECTED') \
             ORDER BY occurred_at_ms ASC, recorded_at_ms ASC, id ASC LIMIT 1",
            vec![org.into(), docflow_id.into()],
        )
        .await?;
    let existing_terminal = term_rows
        .first()
        .and_then(|r| r.get("stage").map(String::as_str));

    if let Some(sub_id) = stored_sub {
        if event.submission_id.as_deref() != Some(sub_id) {
            return save_discrepancy(
                db,
                org,
                Some(docflow_id),
                Some(sub_id),
                event,
                "RECIPIENT_MISMATCH",
                existing_terminal,
                "receipt submission_id does not match docflow submission binding",
            )
            .await;
        }
        let sub_rows = db
            .rows(
                "SELECT snapshot_id,fns_authority_code FROM ru_tax_submission_outbox \
                 WHERE org_id=$1 AND id=$2",
                vec![org.into(), sub_id.into()],
            )
            .await?;
        let Some(sub) = sub_rows.first() else {
            return Err(invalid("linked submission missing"));
        };
        if event.fns_authority_code.as_deref() != Some(sub["fns_authority_code"].as_str()) {
            return save_discrepancy(
                db,
                org,
                Some(docflow_id),
                Some(sub_id),
                event,
                "RECIPIENT_MISMATCH",
                existing_terminal,
                "receipt recipient authority does not match submission",
            )
            .await;
        }
        if event.snapshot_id.as_deref() != Some(sub["snapshot_id"].as_str()) {
            return save_discrepancy(
                db,
                org,
                Some(docflow_id),
                Some(sub_id),
                event,
                "SNAPSHOT_MISMATCH",
                existing_terminal,
                "receipt snapshot version does not match submission",
            )
            .await;
        }
    }

    if let Some(term) = existing_terminal {
        if event.stage.is_terminal() && event.stage.as_str() != term {
            return save_discrepancy(
                db,
                org,
                Some(docflow_id),
                stored_sub,
                event,
                "CONFLICTING_TERMINAL",
                Some(term),
                "contradictory terminal receipt received after confirmed outcome",
            )
            .await;
        }
        if !event.stage.is_terminal() {
            return save_discrepancy(
                db,
                org,
                Some(docflow_id),
                stored_sub,
                event,
                "STALE_STAGE_AFTER_TERMINAL",
                Some(term),
                "non-terminal notification arrived after confirmed terminal outcome",
            )
            .await;
        }
    }

    let event_id = new_prefixed("tkr")?;
    db.execute(
        "INSERT INTO ru_tks_receipt_event (\
            id,org_id,docflow_id,submission_id,snapshot_id,fns_authority_code,\
            operator_name,operator_docflow_id,message_id,stage,\
            evidence_status,schema_version,evidence_sha256,evidence_ref,\
            source_kind,reason_code,occurred_at_ms,recorded_at_ms\
         ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'CONFIRMED_EVIDENCE',2,$11,$12,$13,$14,$15,$16)",
        vec![
            event_id.as_str().into(),
            org.into(),
            docflow_id.into(),
            opt_text(event.submission_id.as_deref()),
            opt_text(event.snapshot_id.as_deref()),
            opt_text(event.fns_authority_code.as_deref()),
            event.operator_name.as_str().into(),
            event.operator_docflow_id.as_str().into(),
            event.message_id.as_str().into(),
            event.stage.as_str().into(),
            event.evidence_sha256.as_str().into(),
            event.evidence_ref.as_str().into(),
            event.source.as_str().into(),
            opt_text(event.reason_code.as_deref()),
            event.occurred_at_ms.into(),
            event.recorded_at_ms.into(),
        ],
    )
    .await?;

    let should_advance = existing_terminal.is_none()
        && ReceiptStage::rank(event.stage.as_str()) > ReceiptStage::rank(stored_state);
    if should_advance {
        let next_stamp = stored_stamp.max(event.occurred_at_ms);
        if db
            .execute(
                "UPDATE ru_tks_docflow SET state=$3,updated_at_ms=$4 WHERE org_id=$1 AND id=$2",
                vec![
                    org.into(),
                    docflow_id.into(),
                    event.stage.as_str().into(),
                    next_stamp.into(),
                ],
            )
            .await?
            != 1
        {
            return Err(invalid("lost docflow update"));
        }
    }

    if let Some(cur) = cursor_update {
        let cur_id = new_prefixed("tax")?;
        let payload = canonicalize_jcs_string(&cur.next_cursor_token).map_err(invalid)?;
        db.execute(
            "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) \
             VALUES($1,$2,$3,$4,'SENT',$5,$5)",
            vec![
                cur_id.as_str().into(),
                org.into(),
                cur.topic.as_str().into(),
                payload.into(),
                cur.occurred_at_ms.into(),
            ],
        )
        .await?;
    }

    Ok(ReceiptApplyOutcome::Applied {
        event_id,
        docflow_id: docflow_id.to_owned(),
        stage: event.stage.as_str().to_owned(),
        advanced_docflow: should_advance,
    })
}
