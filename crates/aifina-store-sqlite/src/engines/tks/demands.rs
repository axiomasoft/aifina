//! Verified provider pages. The command carries only a digest. The authenticated page
//! lives in the poller's task until the receipt transaction commits.
mod items;
use super::{
    delivery::Operators,
    demand_504_builder::{DemandArticle, demand_deadlines},
    invalid,
};
use aifina_core::{
    BusinessDate, OrgId, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_bytes,
    canonicalize_jcs_string, jcs_sha256_hex, scan_json_strict,
};
use aifina_ports::{
    CommandBus, CommandEnvelope, EgressPort, QueryRequest, SemanticQuery, TksDocflowDelta,
    TksDocflowItem, TksDocflowState,
};
use aifina_tax::ports::TaxStorePort;
use ed25519_dalek::{Signature, VerifyingKey};
pub(super) use items::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn forbidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.tks.untrusted_evidence",
        "verified operator evidence required",
    )
    .with_status(403)
}
type Result<T> = std::result::Result<T, ProblemDetails>;
pub(super) const RECORD: &str = "ru.tks.record_page";
pub(super) const CURSOR: &str = "ru.tks.cursor";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Signed {
    payload: Value,
    signature_hex: String,
}
impl Operators {
    pub(super) fn authenticate(&self, issuer: &str, bytes: &[u8]) -> Result<Value> {
        scan_json_strict(bytes).map_err(|_| forbidden())?;
        let envelope: Value = serde_json::from_slice(bytes).map_err(|_| forbidden())?;
        if canonicalize_jcs_bytes(&envelope).map_err(invalid)? != bytes {
            return Err(forbidden());
        }
        let signed: Signed = serde_json::from_value(envelope).map_err(|_| forbidden())?;
        let mut pk = [0; 32];
        hex::decode_to_slice(
            self.verification_keys.get(issuer).ok_or_else(forbidden)?,
            &mut pk,
        )
        .map_err(|_| forbidden())?;
        let sig = hex::decode(signed.signature_hex).map_err(|_| forbidden())?;
        VerifyingKey::from_bytes(&pk)
            .map_err(|_| forbidden())?
            .verify_strict(
                &canonicalize_jcs_bytes(&signed.payload).map_err(invalid)?,
                &Signature::from_slice(&sig).map_err(|_| forbidden())?,
            )
            .map_err(|_| forbidden())?;
        Ok(signed.payload)
    }

    /// Fetch one page outside the writer. Workers resume the durable cursor, while
    /// explicit port calls may replay a previously acknowledged page.
    pub async fn poll(
        &self,
        ctx: &TenantCtx,
        commands: &dyn CommandBus,
        reads: &dyn SemanticQuery,
        egress: &dyn EgressPort,
        cursor: Option<&str>,
    ) -> Result<TksDocflowDelta> {
        let (provider, endpoint) = self.selected();
        let cursor = match cursor {
            Some(c) => c.to_owned(),
            None => reads
                .execute(
                    ctx,
                    QueryRequest {
                        view_key: CURSOR.into(),
                        filters: json!({"operator":provider}),
                        limit: 1,
                        cursor: None,
                    },
                )
                .await?
                .data
                .as_str()
                .ok_or_else(|| invalid("missing poll cursor"))?
                .to_owned(),
        };
        let body = json!({"operation":"pollDocflowAndDemands","cursorToken":cursor,"orgId":ctx.org_id,"operatorName":provider});
        let req = endpoint.request(
            &ctx.org_id,
            &jcs_sha256_hex(&body).map_err(invalid)?,
            provider,
            canonicalize_jcs_bytes(&body).map_err(invalid)?,
        )?;
        let reply = egress.send_signed_or_pinned_request(&req).await?;
        if reply.status_code != 200 {
            return Err(invalid("operator query failed"));
        }
        let payload = self.authenticate(provider, &reply.body_bytes)?;
        let digest = jcs_sha256_hex(&payload).map_err(invalid)?;
        let page: Page = serde_json::from_value(payload).map_err(invalid)?;
        if page.org_id != ctx.org_id
            || page.operator_name != provider
            || page.cursor_token != cursor
        {
            return Err(forbidden());
        }
        let delta = page.delta;
        if delta.items.is_empty() && page.details.is_empty() && delta.next_cursor_token == cursor {
            return Ok(delta);
        }
        if delta.next_cursor_token.trim().is_empty() || delta.next_cursor_token == cursor {
            return Err(invalid("invalid next cursor"));
        }
        let calendar = page
            .calendar
            .map(|v| {
                self.authenticate("CALENDAR", &canonicalize_jcs_bytes(&v).map_err(invalid)?)
                    .and_then(|v| serde_json::from_value::<Calendar>(v).map_err(invalid))
            })
            .transpose()?;
        let mut details = BTreeMap::new();
        for detail in page.details {
            if details
                .insert(detail.docflow_id.to_owned(), detail)
                .is_some()
            {
                return Err(invalid("duplicate flow detail"));
            }
        }
        let cmd = CommandEnvelope {
            command_key: RECORD.into(),
            payload: json!({"digest":digest}),
            idempotency_key: digest,
        };
        let verified = Verified {
            org: ctx.org_id.clone(),
            provider,
            cursor,
            delta: delta.clone(),
            details,
            calendar,
            digest: cmd.idempotency_key.to_owned(),
        };
        CURRENT
            .scope(std::sync::Arc::new(verified), commands.dispatch(ctx, cmd))
            .await?;
        Ok(delta)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Page {
    org_id: OrgId,
    operator_name: String,
    cursor_token: String,
    delta: TksDocflowDelta,
    details: Vec<Detail>,
    calendar: Option<Value>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Detail {
    docflow_id: String,
    demand_number: String,
    form_knd: String,
    authority_code: String,
    article: String,
    delivered_on: BusinessDate,
    received_on: BusinessDate,
    item_codes: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Calendar {
    first_date: BusinessDate,
    // One bit per consecutive civil date. Omitted holidays cannot shift the count.
    days: String,
}
impl Calendar {
    fn working(&self) -> Result<BTreeSet<BusinessDate>> {
        let mut dates = BTreeSet::new();
        let mut date = self.first_date;
        for bit in self.days.bytes() {
            match bit {
                b'1' => {
                    dates.insert(date);
                }
                b'0' => {}
                _ => return Err(invalid("calendar gap")),
            }
            date = date.checked_add_days(1).map_err(invalid)?;
        }
        Ok(dates)
    }
}
struct Verified {
    org: OrgId,
    provider: &'static str,
    cursor: String,
    delta: TksDocflowDelta,
    details: BTreeMap<String, Detail>,
    calendar: Option<Calendar>,
    digest: String,
}
tokio::task_local! { static CURRENT: std::sync::Arc<Verified>; }
pub(super) fn admit(ctx: &TenantCtx, payload: &Value) -> Result<()> {
    CURRENT
        .try_with(|v| v.org == ctx.org_id && payload == &json!({"digest":v.digest}))
        .unwrap_or(false)
        .then_some(())
        .ok_or_else(forbidden)
}

async fn last(db: &mut impl TaxStorePort, org: &str, topic: &str) -> Result<(String, i64)> {
    let rows = db
        .rows(
            "SELECT payload_jcs,CAST(created_at_ms AS TEXT) AS stamp FROM sys_outbox
        WHERE org_id=$1 AND topic=$2 ORDER BY created_at_ms DESC LIMIT 1",
            vec![org.into(), topic.into()],
        )
        .await?;
    match rows.first() {
        Some(row) => Ok((
            row["payload_jcs"].to_owned(),
            row["stamp"].parse().map_err(invalid)?,
        )),
        None => Ok(("\"\"".into(), 0)),
    }
}
pub(super) async fn cursor(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String> {
    let f: Value = serde_json::from_str(filters).map_err(invalid)?;
    let op = f["operator"]
        .as_str()
        .ok_or_else(|| invalid("missing operator"))?;
    Ok(
        last(db, ctx.org_id.as_str(), &format!("ru.tks.cursor.{op}"))
            .await?
            .0,
    )
}

pub(super) async fn record(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String> {
    admit(ctx, &serde_json::from_str(raw).map_err(invalid)?)?;
    let page = CURRENT.with(std::sync::Arc::clone);
    let org = ctx.org_id.as_str();
    let topic = format!("ru.tks.cursor.{}", page.provider);
    db.lock(org, &topic).await?;
    let (prior, stamp) = last(db, org, &topic).await?;
    let next = canonicalize_jcs_string(&page.delta.next_cursor_token).map_err(invalid)?;
    if prior != canonicalize_jcs_string(&page.cursor).map_err(invalid)?
        || !db
            .rows(
                "SELECT event_id FROM sys_outbox WHERE org_id=$1 AND topic=$2 AND payload_jcs=$3",
                vec![org.into(), topic.as_str().into(), next.as_str().into()],
            )
            .await?
            .is_empty()
    {
        return Err(ProblemDetails::from_code(
            "aifina.tks.cursor_conflict",
            "stale operator cursor",
        )
        .with_status(409));
    }
    let dates = page
        .calendar
        .as_ref()
        .map(Calendar::working)
        .transpose()?
        .unwrap_or_default();
    let mut flows = BTreeSet::new();
    for item in &page.delta.items {
        let key = &item.docflow_id;
        if key.trim().is_empty()
            || !flows.insert(key)
            || page.details.contains_key(key) != item.is_demand_knd_1165050
        {
            return Err(invalid("missing or duplicate flow evidence"));
        }
        let id = upsert(db, org, page.provider, item).await?;
        if let Some(detail) = page.details.get(key) {
            let calendar = page
                .calendar
                .as_ref()
                .ok_or_else(|| invalid("missing calendar"))?;
            if calendar.first_date > detail.delivered_on {
                return Err(invalid("incomplete calendar"));
            }
            detail.save(db, org, &id, &dates, now).await?;
        }
    }
    if page.details.keys().any(|k| !flows.contains(k)) {
        return Err(invalid("unrelated demand detail"));
    }
    let id = TaxId::generate();
    evidence(
        db,
        org,
        id.as_str(),
        &topic,
        &next,
        now.max(
            stamp
                .checked_add(1)
                .ok_or_else(|| invalid("cursor clock overflow"))?,
        ),
    )
    .await?;
    canonicalize_jcs_string(&json!({"aggregateId":id})).map_err(invalid)
}
async fn evidence(
    db: &mut impl TaxStorePort,
    org: &str,
    id: &str,
    topic: &str,
    payload: &str,
    now: i64,
) -> Result<()> {
    if db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
        VALUES($1,$2,$3,$4,'SENT',$5,$5)",vec![id.into(),org.into(),topic.into(),payload.into(),now.into()]).await?!=1 {
        return Err(invalid("missing inbound evidence"));
    }
    Ok(())
}

async fn upsert(
    db: &mut impl TaxStorePort,
    org: &str,
    provider: &str,
    item: &TksDocflowItem,
) -> Result<String> {
    let flow = item.docflow_id.as_str();
    let stamp = item
        .updated_at_epoch_seconds
        .checked_mul(1000)
        .filter(|s| *s > 0)
        .ok_or_else(|| invalid("invalid flow timestamp"))?;
    use TksDocflowState::*;
    let state = match item.state {
        Queued | Sent => return Err(invalid("local reservation state")),
        DeliveredOperator => "DELIVERED_OPERATOR",
        ReceivedFns => "RECEIVED_FNS",
        Accepted => "ACCEPTED",
        Rejected => "REJECTED",
        ClarificationRequested => "CLARIFICATION_REQUESTED",
    };
    db.lock(org, &format!("{provider}/{flow}")).await?;
    let rows = db
        .rows(
            "SELECT id,state,CAST(updated_at_ms AS TEXT) AS stamp FROM ru_tks_docflow
        WHERE org_id=$1 AND operator_name=$2 AND operator_docflow_id=$3",
            vec![org.into(), provider.into(), flow.into()],
        )
        .await?;
    if let Some(r) = rows.first() {
        let old = r["state"].as_str();
        let prior = r["stamp"].parse::<i64>().map_err(invalid)?;
        let progress = match old {
            "DELIVERED_OPERATOR" => true,
            "RECEIVED_FNS" => item.state != DeliveredOperator,
            "CLARIFICATION_REQUESTED" => {
                matches!(item.state, ClarificationRequested | Accepted | Rejected)
            }
            _ => old == state,
        };
        if !progress || stamp < prior || (stamp == prior && old != state) {
            return Err(invalid("contradictory operator state"));
        }
        if stamp > prior
            && db
                .execute(
                    "UPDATE ru_tks_docflow SET state=$3,updated_at_ms=$4 WHERE org_id=$1 AND id=$2",
                    vec![
                        org.into(),
                        r["id"].as_str().into(),
                        state.into(),
                        stamp.into(),
                    ],
                )
                .await?
                != 1
        {
            return Err(invalid("lost flow update"));
        }
        return Ok(r["id"].to_owned());
    }
    let id = TaxId::generate().to_string();
    if db.execute("INSERT INTO ru_tks_docflow(org_id,id,operator_name,operator_docflow_id,state,updated_at_ms)
        VALUES($1,$2,$3,$4,$5,$6)",vec![org.into(),id.as_str().into(),provider.into(),flow.into(),state.into(),stamp.into()]).await?!=1{return Err(invalid("missing flow"));}
    Ok(id)
}
