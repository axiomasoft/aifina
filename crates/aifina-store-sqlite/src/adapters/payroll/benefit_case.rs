//! Apply authenticated insurance case messages on the admitted payroll writer.
use super::{
    accrual,
    adjustment::{Result, bind, conflict, field, invalid, one},
    delivery_claim,
};
use aifina_core::{BusinessDate, PrefixedUlid, TenantCtx, canonicalize_jcs_string};
use aifina_pack_ru_connector::{
    payroll_adjustment::{AdjustmentTransaction, require_slot},
    sedo::{self, CaseState, Message, Phase},
};
use aifina_ports::ports::payroll::{
    PayrollCommandHandler, PayrollRepo, PayrollRepoAnswer, PayrollRepoQuery,
};
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{DualDbSqlTx, TaxStorePort},
};
use hex::FromHex;
use serde_json::{Value, json};

/// Command key for authenticated statutory insurance case events.
pub const EVENT: &str = "payroll.benefit.event";
/// Command key for signed statutory benefit replies.
pub const REPLY: &str = "payroll.benefit.reply";
const CASE: &str = "SELECT id,external_eln_id,employment_id,person_id,direction_id,status,deadline,
    CASE WHEN certified THEN '1' ELSE '0' END AS certified,
    CASE WHEN awaiting_earnings THEN '1' ELSE '0' END AS awaiting
    FROM pay_sedo_eln_case WHERE org_id=$1 AND ";

/// Applies an authenticated SEDO insurance case event or signed reply on either payroll writer.
pub async fn run(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    handler: &dyn PayrollCommandHandler,
    key: &str,
    p: &Value,
    now: i64,
) -> Result<String> {
    let org = ctx.org_id.as_str();
    let deny = aifina_pack_ru_connector::tks::approval::forbidden;
    let signed = delivery_claim::Admission::check(ctx, p, key == REPLY)?;
    if !ctx.read_sensitive {
        return Err(deny());
    }
    // Benefit correspondence and statutory HR orders share the same personnel capability.
    handler.authorize_egress(ctx, "hr.efs1.submit_signed")?;
    verify_org(&mut repo.data(), ctx).await?;
    if !matches!(
        repo.payroll().query(PayrollRepoQuery::LoadEngineMode).await?,
        PayrollRepoAnswer::EngineMode(m) if m == "ZUP_FULL"
    ) {
        return Err(deny());
    }
    require_slot(repo, org).await?;
    let (selector, reference) = if signed.is_some() {
        ("id", field(p, "caseId")?)
    } else {
        ("external_eln_id", field(p, "externalCaseId")?)
    };
    let msg = field(p, "messageId")?;
    if let Some(reply) = &signed
        && reply.outbox().0.as_str() != msg
    {
        return Err(deny());
    }
    repo.lock_period_close().await?;
    let mut db = repo.data();
    db.lock(org, msg).await?;
    db.lock(org, reference).await?;
    let scope = ctx.visible_direction_ids.as_str();
    let visible = "($3='*' OR replace(','||$3||',', ','||direction_id||',', '')<>','||$3||',')";
    let cases = db
        .rows(
            &format!("{CASE}{selector}=$2 AND {visible}"),
            bind![org, reference, scope],
        )
        .await?;
    let row = cases.first();
    let employee = if signed.is_some() {
        row.ok_or_else(deny)?.clone()
    } else {
        let blind = field(p, "snilsHmacSha256Hex")?;
        if blind.len() != 64 || !blind.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("invalid blind index"));
        }
        one(db
            .rows(
                &format!(
                    "SELECT e.id AS employment_id,e.person_id,e.direction_id
            FROM hr_employment e JOIN hr_person h ON h.org_id=e.org_id AND h.id=e.person_id
            JOIN hr_pii_vault v ON v.org_id=h.org_id AND v.id=h.hr_pii_vault_id
            WHERE e.org_id=$1 AND v.snils_hmac_sha256_hex=$2 AND {visible}
            AND e.id=COALESCE(NULLIF($4,''),e.id)"
                ),
                bind![org, blind, scope, p["employmentId"].as_str().unwrap_or("")],
            )
            .await?)?
    };
    let (emp, person, dir) = (
        &employee["employment_id"],
        &employee["person_id"],
        &employee["direction_id"],
    );
    if row.is_some_and(|r| {
        r["employment_id"] != *emp || r["direction_id"] != *dir || r["person_id"] != *person
    }) {
        return Err(deny());
    }
    let id = match row {
        Some(r) => PrefixedUlid::parse(&r["id"]),
        None => PrefixedUlid::generate("eln"),
    }
    .map_err(invalid)?;
    let previous = row
        .map(|r| -> Result<CaseState> {
            Ok(CaseState {
                phase: serde_json::from_value(json!(r["status"])).map_err(invalid)?,
                deadline: r
                    .get("deadline")
                    .map(|v| v.parse())
                    .transpose()
                    .map_err(invalid)?,
                certified: r["certified"] == "1",
                awaiting_earnings: r["awaiting"] == "1",
            })
        })
        .transpose()?;
    let old=db.rows("SELECT case_id,digest FROM pay_sedo_message_log WHERE org_id=$1 AND external_message_id=$2 AND direction_id=$3",bind![org,msg,dir.as_str()]).await?;
    drop(db);
    if old.first().is_some_and(|r| r["case_id"] != id.as_str()) {
        return Err(conflict("message belongs to another case"));
    }
    let prior = old
        .first()
        .map(|r| <[u8; 32]>::from_hex(&r["digest"]))
        .transpose()
        .map_err(invalid)?;
    let kind = if signed.is_some() {
        "reply"
    } else {
        field(p, "event")?
    };
    let received = if signed.is_some() {
        BusinessDate::from_utc_ms(now)
    } else {
        BusinessDate::parse(field(p, "receivedOn")?)
    }
    .map_err(invalid)?;
    let calendar =
        if kind == "request" && prior.is_none() && previous.is_some_and(|s| s.deadline.is_none()) {
            working_days(repo, received).await?
        } else {
            Vec::new()
        };
    let message = match kind {
        "certificate.open" => Message::Certificate(Phase::Open),
        "certificate.close" => Message::Certificate(Phase::Certified),
        "certificate.cancel" => Message::Certificate(Phase::Cancelled),
        "request" => Message::Request(&calendar),
        "prefill" => Message::Prefill,
        "earnings.request" => Message::Earnings(true),
        "earnings.response" => Message::Earnings(false),
        "receipt" => Message::Receipt(
            p["accepted"]
                .as_bool()
                .ok_or_else(|| invalid("missing receipt verdict"))?,
        ),
        "reply" => Message::Reply(ctx, now.div_euclid(1000), signed.as_deref()),
        _ => return Err(conflict("unsupported insurance case event")),
    };
    let digest = repo.request_hash().to_owned();
    let transition = sedo::transition(
        &id,
        previous,
        message,
        (<[u8; 32]>::from_hex(&digest).map_err(invalid)?, prior),
        received,
    )?;
    let result = canonicalize_jcs_string(&json!({"caseId":id,"messageId":msg})).map_err(invalid)?;
    let Some(state) = transition.state else {
        return Ok(result);
    };
    if !repo
        .data()
        .rows("SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND period_id=$2 AND lock_status<>'OPEN'",bind![org,&received.to_string()[..7]])
        .await?
        .is_empty()
    {
        return Err(conflict("period closed"));
    }
    if let Some(closed) = transition.closed_case() {
        accrual::certificate(repo, ctx, closed, emp, dir, p, now).await?;
    }
    let mut db = repo.data();
    let status = serde_json::to_value(state.phase).map_err(invalid)?;
    let status = status
        .as_str()
        .ok_or_else(|| invalid("invalid case phase"))?;
    let deadline = state.deadline.map(|d| d.to_string()).unwrap_or_default();
    let external = row
        .map(|r| r["external_eln_id"].as_str())
        .unwrap_or(reference);
    let n=db.execute("INSERT INTO pay_sedo_eln_case(org_id,id,employment_id,direction_id,person_id,external_eln_id,status,certified,awaiting_earnings,revision,deadline)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,1,NULLIF($10,'')) ON CONFLICT(org_id,external_eln_id) DO UPDATE SET status=excluded.status,
        certified=excluded.certified,awaiting_earnings=excluded.awaiting_earnings,deadline=excluded.deadline,revision=pay_sedo_eln_case.revision+1
        WHERE pay_sedo_eln_case.id=excluded.id AND pay_sedo_eln_case.employment_id=excluded.employment_id AND pay_sedo_eln_case.direction_id=excluded.direction_id",
        bind![org,id.as_str(),emp.as_str(),dir.as_str(),person.as_str(),external,status,aifina_tax::ports::Param::Bool(state.certified),aifina_tax::ports::Param::Bool(state.awaiting_earnings),deadline.as_str()]).await?;
    if n != 1 {
        return Err(conflict("conflicting case scope"));
    }
    let log = PrefixedUlid::generate("msg").map_err(invalid)?;
    let effect = signed.as_ref().map(|s| s.outbox());
    let protocol = match effect {
        Some((_, body)) => serde_json::from_str::<Value>(body).map_err(invalid)?["messageType"]
            .as_str()
            .ok_or_else(|| invalid("missing signed message type"))?
            .to_owned(),
        None => field(p, "messageType")?.into(),
    };
    db.execute("INSERT INTO pay_sedo_message_log(org_id,id,employment_id,direction_id,case_id,external_message_id,message_type,digest,received_at,custody_ref,effect_key)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULLIF($11,''))",
        bind![org,log.as_str(),emp.as_str(),dir.as_str(),id.as_str(),msg,protocol,digest,now,field(p,"custodyRef")?,effect.map_or("",|(k,_)|k.as_str())]).await?;
    let notice = match kind {
        "certificate.open" => {
            let from = BusinessDate::parse(field(p, "absentFrom")?).map_err(invalid)?;
            let to = BusinessDate::parse(field(p, "absentThrough")?).map_err(invalid)?;
            aifina_core::DateRange::new(from, to).map_err(invalid)?;
            Some(("payroll.absence.booked", json!({"from":from,"through":to})))
        }
        "certificate.cancel" => Some(("payroll.absence.cancelled", json!({}))),
        _ if transition.notify => Some((
            "payroll.benefit.deadline",
            json!({"deadline":state.deadline}),
        )),
        _ => None,
    };
    if let Some((topic, mut event)) = notice {
        event["caseId"] = json!(id);
        event["employmentId"] = json!(emp);
        event["directionId"] = json!(dir);
        db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,$5,$5)",
        bind![log.as_str(),org,topic,canonicalize_jcs_string(&event).map_err(invalid)?,now]).await?;
    }
    if let Some((key, body)) = effect {
        db.execute("INSERT INTO sync_outbox(org_id,id,created_at,idempotency_key,item_type,aggregate_id,logical_version,payload,policy,status,attempt_count)
            VALUES($1,$2,$3,$2,'payroll.statutory.reply',$4,1,$5,'SIGNED','QUEUED',0)",bind![org,key.as_str(),now,id.as_str(),body]).await?;
    }
    Ok(result)
}

async fn working_days(
    repo: &mut impl AdjustmentTransaction,
    mut day: BusinessDate,
) -> Result<Vec<bool>> {
    let mut days = Vec::new();
    let mut work = 0;
    while work < 3 {
        day = day.checked_add_days(1).map_err(invalid)?;
        let PayrollRepoAnswer::Dates(off) = repo
            .payroll()
            .query(PayrollRepoQuery::LoadNonWorkingDates(day, day))
            .await?
        else {
            return Err(invalid("missing production calendar"));
        };
        let working = off.is_empty();
        days.push(working);
        work += u8::from(working);
    }
    Ok(days)
}
