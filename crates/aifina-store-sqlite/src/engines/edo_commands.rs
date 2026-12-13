//! Mailbox commands and worker transitions on the caller's existing tenant transaction.
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    BoxFuture, QueryPage,
    edo::{EdoBoxId, EdoEnvelopeRef, UniversalMessageCode},
};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Queue a mailbox pull.
pub const SYNC: &str = "edo.sync.trigger";
/// Queue a technological receipt.
pub const REPLY: &str = "edo.envelope.universal_message";
/// Organization envelope projection.
pub const ENVELOPES: &str = "edo.envelopes";
/// Required capability at direct dispatch and HTTP admission.
pub fn command_ability(key: &str) -> Option<&'static str> {
    matches!(key, SYNC | REPLY).then_some("edo.envelope.stage_reply")
}
/// Required capability for mailbox reads.
pub fn query_ability(key: &str) -> Option<&'static str> {
    (key == ENVELOPES).then_some("edo.envelope.read")
}
pub(crate) fn invalid(error: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.edo.invalid", error.to_string()).with_status(422)
}
pub(crate) fn jcs<T: Serialize>(v: &T) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(v).map_err(invalid)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum Operator {
    Diadoc,
    Saby,
    GisEpd,
    OfflineZip,
}
impl Operator {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Diadoc => "DIADOC",
            Self::Saby => "SABY",
            Self::GisEpd => "GIS_EPD",
            Self::OfflineZip => "OFFLINE_ZIP",
        }
    }
}
pub(crate) fn stored_envelope(row: &std::collections::BTreeMap<String, String>) -> EdoEnvelopeRef {
    EdoEnvelopeRef {
        box_id: EdoBoxId(row["box_id"].clone()),
        message_id: row["message_id"].clone(),
        entity_id: row["entity_id"].clone(),
    }
}

/// Operator mailbox within an authenticated organization.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mailbox {
    pub(crate) operator_code: Operator,
    pub(crate) box_id: EdoBoxId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplyRequest {
    envelope_id: DocumentId,
    code: UniversalMessageCode,
    reason_text: Option<String>,
    legacy_receipt: Option<[aifina_ports::CustodyBlobRef; 2]>,
}
#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Effect {
    pub mailbox: Mailbox,
    pub legacy_receipt: Option<[aifina_ports::CustodyBlobRef; 2]>,
    pub reply: Option<(EdoEnvelopeRef, UniversalMessageCode, Option<String>)>,
}
/// Pending command and committed mailbox checkpoint.
pub struct Work {
    pub(crate) id: PrefixedUlid,
    pub(crate) effect: Effect,
    pub(crate) cursor: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// An incoming entity after all artifacts have entered custody.
pub struct Envelope {
    pub(crate) document_id: Option<DocumentId>,
    pub(crate) participant: String,
    pub(crate) message_id: String,
    pub(crate) entity_id: String,
    pub(crate) state: String,
    pub(crate) custody_refs: Vec<String>,
}
#[derive(Clone)]
/// Worker transaction boundary.
pub enum Change {
    /// Load the committed effect and cursor.
    Load,
    /// Commit a complete replicated page or acknowledge dispatch.
    Finish {
        /// Cursor read before egress.
        expected: Option<String>,
        /// Checkpoint after successful replication.
        next: Option<String>,
        /// Entities whose artifacts are durable.
        events: Vec<Envelope>,
        /// Keep the delivery pending for another page.
        more: bool,
    },
}
/// Fenced PG or standalone writer.
pub trait EdoWorkStore: Send + Sync {
    /// Run one short storage transaction.
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        change: Change,
    ) -> BoxFuture<'a, Result<Option<Work>, ProblemDetails>>;
}
pub(crate) async fn mailbox_scope(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    denied: impl FnOnce() -> ProblemDetails,
) -> Result<(), ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(denied());
    }
    verify_org(db, ctx).await
}

async fn scope(db: &mut impl TaxStorePort, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    mailbox_scope(db, ctx, || {
        ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "mailbox requires organization-wide visibility",
        )
        .with_status(403)
    })
    .await
}
/// Stage delivery alongside the command receipt.
pub async fn enqueue(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    delivery_key: &str,
) -> Result<String, ProblemDetails> {
    scope(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let effect = match key {
        SYNC => Effect {
            mailbox: Mailbox::deserialize(payload).map_err(invalid)?,
            legacy_receipt: None,
            reply: None,
        },
        REPLY => {
            let r = ReplyRequest::deserialize(payload).map_err(invalid)?;
            let rows=db.rows("SELECT operator_code,box_id,message_id,entity_id FROM doc_edo_envelope WHERE org_id=$1 AND id=$2 AND entity_id IS NOT NULL",vec![org.into(),r.envelope_id.as_str().into()]).await?;
            let row = rows.first().ok_or_else(|| {
                ProblemDetails::from_code("aifina.edo.not_found", "envelope absent")
                    .with_status(404)
            })?;
            let target = stored_envelope(row);
            let mailbox = Mailbox {
                operator_code: serde_json::from_value(json!(row["operator_code"]))
                    .map_err(invalid)?,
                box_id: target.box_id.clone(),
            };
            Effect {
                mailbox,
                legacy_receipt: r.legacy_receipt,
                reply: Some((target, r.code, r.reason_text)),
            }
        }
        _ => return Err(invalid("unknown EDO command")),
    };
    if effect.mailbox.box_id.0.trim().is_empty() {
        return Err(invalid("empty mailbox"));
    }
    let id = ctx.correlation_id.as_str();
    db.execute("INSERT INTO doc_edo_delivery(org_id,id,delivery_key,effect_jcs,state) VALUES($1,$2,$3,$4,'PENDING')",vec![org.into(),id.into(),delivery_key.into(),jcs(&effect)?.into()]).await?;
    jcs(&json!({"aggregateId":id,"status":"QUEUED"}))
}
fn custody_refs(raw: Option<&str>) -> Result<Vec<String>, ProblemDetails> {
    serde_json::from_str(raw.unwrap_or("[]")).map_err(invalid)
}
/// Read the newest one hundred organization envelopes.
pub async fn envelopes(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<QueryPage, ProblemDetails> {
    scope(db, ctx).await?;
    let rows=db.rows("SELECT e.id,e.operator_code,e.box_id,e.document_id,e.counterparty_participant_id,e.message_id,e.entity_id,a.edo_state,a.custody_refs_jcs FROM doc_edo_envelope e LEFT JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id WHERE e.org_id=$1 ORDER BY e.id DESC LIMIT 100",vec![ctx.org_id.as_str().into()]).await?;
    let mut result = Vec::new();
    for mut row in rows {
        let refs = custody_refs(row.remove("custody_refs_jcs").as_deref())?;
        let mut item = json!(row);
        item["custodyRefs"] = json!(refs);
        result.push(item);
    }
    Ok(QueryPage {
        data: json!(result),
        next_cursor: None,
    })
}

/// Apply a worker transition under the caller’s writer fence.
pub async fn transition(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    change: Change,
) -> Result<Option<Work>, ProblemDetails> {
    scope(db, ctx).await?;
    let org = ctx.org_id.as_str();
    db.lock(org, key).await?;
    let rows=db.rows("SELECT id,effect_jcs FROM doc_edo_delivery WHERE org_id=$1 AND delivery_key=$2 AND state='PENDING'",vec![org.into(),key.into()]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let effect: Effect = serde_json::from_str(&row["effect_jcs"]).map_err(invalid)?;
    let id = PrefixedUlid::parse_with_prefix("cmd", &row["id"]).map_err(invalid)?;
    let mb = &effect.mailbox;
    let operator = mb.operator_code.code();
    let box_id = mb.box_id.0.as_str();
    db.lock(org, &jcs(mb)?).await?;
    let mailbox_args = vec![org.into(), operator.into(), box_id.into()];
    let cursor=db.rows("SELECT cursor_token FROM doc_edo_sync_cursor WHERE org_id=$1 AND operator_code=$2 AND box_id=$3",mailbox_args).await?.first().map(|r|r["cursor_token"].clone());
    let Change::Finish {
        expected,
        next,
        events,
        more,
    } = change
    else {
        return Ok(Some(Work { id, effect, cursor }));
    };
    if next.is_some() && cursor != expected {
        return Err(ProblemDetails::from_code(
            "aifina.edo.cursor_changed",
            "mailbox advanced concurrently",
        )
        .with_status(409));
    }
    for mut event in events {
        if event.state == "IN_RECEIVED_RAW"
            && !event.custody_refs.is_empty()
            && let Some(document) = &event.document_id
        {
            let previous = db
                .rows(
                    "SELECT document_id FROM doc_edo_envelope WHERE org_id=$1 AND operator_code=$2
                 AND box_id=$3 AND message_id=$4 AND entity_id=$5",
                    vec![
                        org.into(),
                        operator.into(),
                        box_id.into(),
                        event.message_id.as_str().into(),
                        event.entity_id.as_str().into(),
                    ],
                )
                .await?;
            let linked = previous
                .first()
                .and_then(|r| r.get("document_id"))
                .map(String::as_str);
            if let Some((target, _)) =
                super::ocr::storage::identify(db, ctx, document, None, linked).await?
            {
                event.document_id = Some(target);
            }
        }
        let env = DocumentId::generate();
        let saved=db.rows("INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id) VALUES($1,$2,$3,$4,NULLIF($5,''),$6,$7,$8) ON CONFLICT(org_id,operator_code,box_id,message_id,entity_id) DO UPDATE SET entity_id=excluded.entity_id RETURNING id,document_id",vec![org.into(),env.as_str().into(),operator.into(),box_id.into(),event.document_id.as_ref().map(DocumentId::as_str).unwrap_or_default().into(),event.participant.into(),event.message_id.into(),event.entity_id.into()]).await?;
        let saved = saved.first().ok_or_else(|| invalid("missing envelope"))?;
        let id = saved
            .get("id")
            .ok_or_else(|| invalid("missing envelope identity"))?;
        if event
            .document_id
            .as_ref()
            .is_some_and(|doc| saved.get("document_id").map(String::as_str) != Some(doc.as_str()))
        {
            return Err(invalid("mailbox entity already bound to another document"));
        }
        let previous = db
            .rows(
                "SELECT custody_refs_jcs FROM doc_edo_artifact WHERE org_id=$1 AND id=$2",
                vec![org.into(), id.as_str().into()],
            )
            .await?;
        let mut refs = custody_refs(previous.first().map(|r| r["custody_refs_jcs"].as_str()))?;
        for blob in event.custody_refs {
            if !refs.contains(&blob) {
                refs.push(blob)
            }
        }
        db.execute("INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES($1,$2,$3,$4) ON CONFLICT(org_id,id) DO UPDATE SET edo_state=excluded.edo_state,custody_refs_jcs=excluded.custody_refs_jcs",vec![org.into(),id.as_str().into(),event.state.into(),jcs(&refs)?.into()]).await?;
    }
    if let Some(token) = next {
        db.execute("INSERT INTO doc_edo_sync_cursor(org_id,id,operator_code,box_id,cursor_token) VALUES($1,$2,$3,$4,$5) ON CONFLICT(org_id,operator_code,box_id) DO UPDATE SET cursor_token=excluded.cursor_token",vec![org.into(),DocumentId::generate().as_str().into(),operator.into(),box_id.into(),token.into()]).await?;
    }
    if !more {
        db.execute(
            "UPDATE doc_edo_delivery SET state='DONE' WHERE org_id=$1 AND id=$2",
            vec![org.into(), id.as_str().into()],
        )
        .await?;
    }
    Ok(None)
}
