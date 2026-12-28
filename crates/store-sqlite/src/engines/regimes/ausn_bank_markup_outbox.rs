//! AUSN `8%/20%` (min `3%`, SFR `69.11` `1/12`, protocol `1.3.3`) monthly settlement
//! and transactional outbox / post-commit `EgressPort` bank-markup dispatcher (`INV-NO-IO-IN-TX`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, TaxId,
    canonicalize_jcs_string,
};
use aifina_ports::{EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, OutboxEvent};
use serde_json::{Value, json};

use super::{
    AusnOutboxRelayStore, RuRegimesDriver, bad_in, ensure_unit_and_open, parse_money, parse_strict,
    query_table, req_str, require_ru_pack, run_pinned,
};
use crate::engines::vat::codec::{err_pd, mk_money};
use crate::engines::vat::sql_repo::Args;

/// Canonical transactional outbox topic for confirmed AUSN bank markup (`protocol 1.3.3`).
pub const AUSN_MARKUP_OUTBOX_TOPIC: &str = "ru.ausn.bank_markup.v1_3_3";

const AUSN_SPEC: &str = "T:id:id T:org_id:orgId T:filing_unit_id:filingUnitId T:period_month:periodMonth T:ausn_object:ausnObject T:bank_markup_deadline_on:bankMarkupDeadlineOn i:markup_submitted_at:markupSubmittedAt M:local_projected_tax_minor:localProjectedTax m:fns_calculated_tax_minor:fnsCalculatedTax M:sfr_injury_minor:sfrInjury T:payment_due_on:paymentDueOn T:status:status I:updated_at_ms:updatedAtMs";

pub(crate) async fn handle_ausn_settle<D: RuRegimesDriver>(
    drv: &mut D,
    raw: &str,
    idem: &str,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let mut batch = parse_strict(raw)?;
    let fu = TaxId::parse(req_str(&batch, "filing_unit_id")?).map_err(bad_in)?;
    let period = req_str(&batch, "period_month")?.to_owned();
    let submit = batch["submit_markup"].as_bool().unwrap_or(false);
    let sub_on = batch["submitted_on"]
        .as_str()
        .map(BusinessDate::parse)
        .transpose()
        .map_err(bad_in)?;
    ensure_unit_and_open(drv, &fu, Some(&period)).await?;

    let existing = drv.fetch_all(
        "SELECT id,status FROM ru_ausn_monthly_settlement WHERE org_id=$1 AND filing_unit_id=$2 AND period_month=$3",
        Args::default().ts(&[drv.org_id().as_str(), fu.as_str(), &period]).0,
    ).await?;
    let existing_id = match existing.first() {
        Some(r) if r.s("status")? != "DRAFT" => {
            return Err(err_pd(
                409,
                "aifina.tax.ausn_period_already_settled",
                period,
            ));
        }
        Some(r) => Some(r.s("id")?),
        None => None,
    };

    let pack = require_ru_pack(drv).await?;
    let deltas = run_pinned(drv, &pack, "RU_AUSN_MONTHLY", &mut batch, now).await?;
    let d0 = deltas.first().ok_or_else(|| bad_in("AUSN delta"))?;
    let d1 = deltas.get(1).ok_or_else(|| bad_in("SFR delta"))?;
    let meta: Value = serde_json::from_str(req_str(d0, "metadata")?).map_err(bad_in)?;
    let sfr_minor: i64 = req_str(d1, "taxMinor")?.parse().map_err(bad_in)?;
    let dl_s = req_str(&meta, "bank_markup_deadline_on")?;
    let pay_s = req_str(&meta, "payment_due_on")?;
    let proto = req_str(&meta, "protocol_version")?;
    let obj_s = req_str(&meta, "ausn_object")?;
    let dl = BusinessDate::parse(dl_s).map_err(bad_in)?;
    BusinessDate::parse(pay_s).map_err(bad_in)?;
    if submit && sub_on.is_some_and(|d| d > dl) {
        return Err(err_pd(422, "aifina.tax.ausn_markup_deadline_missed", dl_s));
    }

    let local_tax = parse_money(&meta, "local_projected_tax")?;
    let ccy = req_str(&meta["local_projected_tax"], "currency")?;
    let fns_m = batch
        .get("fns_calculated_tax")
        .filter(|v| !v.is_null())
        .map(|_| parse_money(&batch, "fns_calculated_tax"))
        .transpose()?;
    let (st_s, sub_at) = if submit {
        ("MARKUP_SUBMITTED", Some(now))
    } else if fns_m.is_some() {
        ("FNS_NOTIFIED", None)
    } else {
        ("DRAFT", None)
    };
    let sid = existing_id.unwrap_or_else(|| TaxId::generate().as_str().to_owned());
    let ks = [
        &sid[..],
        drv.org_id().as_str(),
        fu.as_str(),
        &period,
        obj_s,
        ccy,
        dl_s,
    ];
    let args = Args::default()
        .ts(&ks)
        .oi(sub_at)
        .i(local_tax)
        .oi(fns_m)
        .i(sfr_minor)
        .ts(&[pay_s, st_s])
        .i(now)
        .0;
    let up = "INSERT INTO ru_ausn_monthly_settlement (id,org_id,filing_unit_id,period_month,ausn_object,currency_code,bank_markup_deadline_on,markup_submitted_at,local_projected_tax_minor,fns_calculated_tax_minor,sfr_injury_minor,payment_due_on,status,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) ON CONFLICT (org_id,filing_unit_id,period_month) DO UPDATE SET ausn_object=excluded.ausn_object,bank_markup_deadline_on=excluded.bank_markup_deadline_on,markup_submitted_at=excluded.markup_submitted_at,local_projected_tax_minor=excluded.local_projected_tax_minor,fns_calculated_tax_minor=excluded.fns_calculated_tax_minor,sfr_injury_minor=excluded.sfr_injury_minor,payment_due_on=excluded.payment_due_on,status=excluded.status,updated_at_ms=excluded.updated_at_ms";
    drv.exec(up, args).await?;

    let mut summary = json!({ "aggregateId": sid, "settlementId": sid, "filingUnitId": fu.as_str(), "periodMonth": period, "ausnObject": obj_s, "status": st_s, "protocolVersion": proto, "bankMarkupDeadlineOn": dl_s, "paymentDueOn": pay_s, "localProjectedTax": mk_money(local_tax, ccy)?, "sfrInjury": mk_money(sfr_minor, ccy)?, "minTaxApplied": meta["min_tax_applied"] });
    let outbox_id = if submit {
        let ev_id: PrefixedUlid = CommandReceiptId::generate().into();
        let mut ev_body = summary.clone();
        ev_body["confirmedOpsCount"] = meta["confirmed_ops_count"].clone();
        ev_body["idempotencyKey"] = Value::String(idem.to_owned());
        ev_body["operations"] = batch["operations"].clone();
        let payload_jcs = canonicalize_jcs_string(&ev_body).map_err(bad_in)?;
        drv.enqueue_outbox(OutboxEvent {
            event_id: ev_id.clone(),
            org_id: drv.org_id().clone(),
            topic: AUSN_MARKUP_OUTBOX_TOPIC.into(),
            payload_jcs,
            occurred_at_utc_ms: now,
        })
        .await?;
        Some(ev_id.to_string())
    } else {
        None
    };
    summary["outboxEventId"] = outbox_id.map_or(Value::Null, Value::String);
    Ok(summary)
}

pub(crate) async fn query_ausn_settlements<D: RuRegimesDriver>(
    drv: &mut D,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let sql = "SELECT s.id,s.org_id,s.filing_unit_id,s.period_month,s.ausn_object,s.currency_code,s.bank_markup_deadline_on,s.markup_submitted_at,s.local_projected_tax_minor,s.fns_calculated_tax_minor,s.sfr_injury_minor,s.payment_due_on,s.status,s.updated_at_ms FROM ru_ausn_monthly_settlement s JOIN tax_filing_unit fu ON fu.org_id=s.org_id AND fu.id=s.filing_unit_id WHERE s.org_id=$1 AND fu.tenant_id=$2 AND ($3::text IS NULL OR s.filing_unit_id=$3) AND ($4::text IS NULL OR s.period_month=$4) ORDER BY s.period_month ASC, s.id ASC";
    let ks = ["filingUnitId", "periodMonth", "settlements"];
    query_table(drv, sql, f, ks, AUSN_SPEC).await
}

/// Asynchronous post-commit AUSN bank-markup outbox dispatcher (`protocol 1.3.3` via [`EgressPort`]).
pub struct AusnBankMarkupOutboxDispatcher {
    egress: Arc<dyn EgressPort>,
    connector_key: String,
    target_uri: String,
    tls_pin_sha256: Option<String>,
}

impl AusnBankMarkupOutboxDispatcher {
    /// Creates a dispatcher targeting an authorized AUSN bank endpoint over [`EgressPort`].
    #[must_use]
    pub fn new(
        egress: Arc<dyn EgressPort>,
        key: impl Into<String>,
        uri: impl Into<String>,
        pin: Option<String>,
    ) -> Self {
        Self {
            egress,
            connector_key: key.into(),
            target_uri: uri.into(),
            tls_pin_sha256: pin,
        }
    }

    /// Delivers a single committed [`OutboxEvent`] over [`EgressPort`] strictly outside any DB TX.
    pub async fn deliver_outbox_event(
        &self,
        ev: &OutboxEvent,
    ) -> Result<EgressResponse, ProblemDetails> {
        if ev.topic != AUSN_MARKUP_OUTBOX_TOPIC {
            return Err(bad_in("unexpected outbox topic"));
        }
        let proto = req_str(&parse_strict(&ev.payload_jcs)?, "protocolVersion")?.to_owned();
        let headers = BTreeMap::from([
            ("Content-Type".into(), "application/json".into()),
            ("X-Ausn-Protocol".into(), proto),
            ("Idempotency-Key".into(), ev.event_id.to_string()),
        ]);
        let req = EgressRequest {
            org_id: ev.org_id.clone(),
            connector_key: self.connector_key.clone(),
            method: EgressHttpMethod::Post,
            target_uri: self.target_uri.clone(),
            headers,
            body_bytes: Some(ev.payload_jcs.as_bytes().to_vec()),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: self.tls_pin_sha256.clone(),
        };
        let resp = self.egress.send_signed_or_pinned_request(&req).await?;
        if !(200..300).contains(&resp.status_code) {
            return Err(err_pd(
                502,
                "aifina.tax.ausn_egress_rejected",
                resp.status_code,
            ));
        }
        Ok(resp)
    }

    /// Relays committed `PENDING` AUSN markup outbox events for `org_id` and marks them `SENT`.
    pub async fn relay_pending<S: AusnOutboxRelayStore>(
        &self,
        store: &mut S,
        org_id: &OrgId,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
        let mut sent = Vec::new();
        for ev in store
            .load_pending_events(org_id, AUSN_MARKUP_OUTBOX_TOPIC)
            .await?
        {
            self.deliver_outbox_event(&ev).await?;
            store.mark_event_sent(org_id, &ev.event_id).await?;
            sent.push(ev.event_id);
        }
        Ok(sent)
    }
}
