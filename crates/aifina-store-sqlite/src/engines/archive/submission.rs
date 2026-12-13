//! Queue an approved prepared inventory and record its files only after operator acknowledgement.
use super::*;
use aifina_core::TaxId;
use aifina_docs::storage::batch::value_batches;
use aifina_ports::MchdAttachment;

fn receipt_id(id: &TaxId) -> String {
    id.as_str().replacen("tax_", "evt_", 1)
}
fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "verified package signature and current signing authority required",
    )
    .with_status(403)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Prepared {
    prepared_by: aifina_core::ActorId,
    document_ids: Vec<DocumentId>,
    mandate_guid: Option<String>,
    demand_id: TaxId,
    pub(crate) authority_code: String,
    principal_inn: String,
    inventory_sha256: String,
    items: Vec<Submitted>,
    package_b64: String,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Submitted {
    artifact_id: PrefixedUlid,
    item_code: String,
    sha256: String,
}

pub(crate) async fn prepared(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &TaxId,
) -> Result<Option<Prepared>, ProblemDetails> {
    let rows=db.rows("SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND event_id=$2 AND topic='ru.tks.archive.prepared'",args(ctx,id.as_str())).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let p: Prepared = serde_json::from_str(text(row, "payload_jcs")?).map_err(invalid)?;
    if p.prepared_by != ctx.actor_id {
        return Err(denied());
    }
    let documents = p
        .document_ids
        .iter()
        .map(|doc| Ok([ctx.org_id.as_str().into(), doc.as_str().into()]));
    for batch in value_batches(documents) {
        let (values, args) = batch?;
        let expected = args.len() / 2;
        let sql = format!("WITH wanted(org,id) AS (VALUES {values})
            SELECT d.direction_id FROM wanted w JOIN doc_header d ON d.org_id=w.org AND d.id=w.id
            WHERE EXISTS (SELECT 1 FROM doc_archive_manifest m WHERE m.org_id=w.org AND m.document_id=w.id)");
        let rows = db.rows(&sql, args).await?;
        if rows.len() != expected || rows.iter().any(|r| !visible(ctx, r)) {
            return Err(missing());
        }
    }
    Ok(Some(p))
}
fn check_scope(codes: &str) -> Result<(), ProblemDetails> {
    let set: BTreeSet<String> = serde_json::from_str(codes).map_err(|_| denied())?;
    ["03", "21", "22"]
        .iter()
        .all(|code| set.contains(*code))
        .then_some(())
        .ok_or_else(denied)
}
use std::collections::BTreeSet;
impl Prepared {
    pub(crate) fn for_signing(&self, id: &TaxId) -> Result<String, ProblemDetails> {
        let bytes = STANDARD.decode(&self.package_b64).map_err(invalid)?;
        jcs(
            &json!({"aggregateId":id,"formKnd":"1184076","xmlB64":self.package_b64,"digestToSign":hex::encode(aifina_crypto_gost::streebog_256(&bytes))}),
        )
    }
    async fn notification(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        now: i64,
    ) -> Result<BusinessDate, ProblemDetails> {
        use crate::engines::{
            tax_demand_93nk_responder::response_deadlines, tks::demand_504_builder::DemandArticle,
        };
        let dates=db.rows("SELECT d.article,d.delivered_on,d.received_on,d.answer_due_on,d.receipt_due_on,c.cal_date
            FROM ru_tks_demand d JOIN core_organization o ON o.id=d.org_id
            JOIN ru_tks_docflow f ON f.org_id=d.org_id AND f.id=d.docflow_id
            LEFT JOIN ru_tax_submission_outbox t ON t.org_id=f.org_id AND t.id=f.submission_id
            JOIN ref_production_calendar c ON c.jurisdiction_id=o.country_jurisdiction_id
            WHERE d.org_id=$1 AND d.id=$2 AND COALESCE(d.fns_authority_code,t.fns_authority_code)=$3
            AND c.cal_date>d.delivered_on AND c.superseded_by_id IS NULL
            AND c.day_kind IN ('WORKING','WORKDAY','WORKING_DAY','SHORTENED','PRE_HOLIDAY')
            AND (c.cal_date<=d.answer_due_on OR c.cal_date<=d.receipt_due_on)",
            vec![ctx.org_id.as_str().into(), self.demand_id.as_str().into(),self.authority_code.as_str().into()]).await?;
        let row = dates.first().ok_or_else(missing)?;
        let date = |r: &Row, k: &str| BusinessDate::parse(text(r, k)?).map_err(invalid);
        let article = match text(row, "article")? {
            "93" => DemandArticle::Art93,
            "93.1" => DemandArticle::Art93_1,
            _ => return Err(missing()),
        };
        let days = dates
            .iter()
            .map(|d| date(d, "cal_date"))
            .collect::<Result<_, _>>()?;
        let received = date(row, "received_on")?;
        let deadlines = response_deadlines(date(row, "delivered_on")?, received, article, &days)?;
        let today = BusinessDate::from_utc_ms(now).map_err(invalid)?;
        if deadlines.demand.answer_due_on != date(row, "answer_due_on")?
            || deadlines.demand.receipt_due_on != date(row, "receipt_due_on")?
            || today < received
            || today > deadlines.demand.answer_due_on
        {
            return Err(invalid("outside the confirmed demand response period"));
        }
        Ok(deadlines.notification_due_on)
    }

    pub(crate) async fn submit(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        id: &TaxId,
        signature: &str,
        mandate: Option<MchdAttachment>,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        let org = ctx.org_id.as_str();
        db.lock(org, id.as_str()).await?;
        let package = STANDARD.decode(&self.package_b64).map_err(invalid)?;
        let digest = aifina_crypto_gost::streebog_256(&package);
        let rows=db.rows("SELECT s.inspection_jcs,s.mchd_id,m.mchd_guid,m.authority_jcs,c.status,c.request_id FROM doc_ukep_signature s LEFT JOIN doc_mchd_registry m ON m.org_id=s.org_id AND m.id=s.mchd_id AND m.representative_vault_id=s.signer_vault_id AND m.principal_inn=$6 AND m.valid_from_ms<=$5 AND m.valid_to_ms>=$5 AND s.t_sig_ms>=m.valid_from_ms LEFT JOIN doc_mchd_cache c ON c.org_id=m.org_id AND c.mchd_id=m.id AND c.id=(SELECT x.id FROM doc_mchd_cache x WHERE x.org_id=m.org_id AND x.mchd_id=m.id ORDER BY x.received_at_ms DESC,x.id DESC LIMIT 1)
        AND c.received_at_ms BETWEEN s.t_sig_ms AND $5 AND c.consumed_at_ms BETWEEN c.received_at_ms AND $5 AND c.cache_mode='SINGLE_USE' WHERE s.org_id=$1 AND s.actor_id=$2 AND s.cms_der=$3 AND s.payload_streebog256=$4 AND s.cades_level IN ('CADES_X_LONG_TYPE1','CADES_E_A') AND s.t_sig_ms BETWEEN $7 AND $5 LIMIT 2",vec![org.into(),ctx.actor_id.as_str().into(),Param::Bytes(STANDARD.decode(signature).map_err(invalid)?),Param::Bytes(digest.to_vec()),now.into(),self.principal_inn.as_str().into(),now.saturating_sub(300_000).into()]).await?;
        let [row] = rows.as_slice() else {
            return Err(denied());
        };
        let inspection: Value =
            serde_json::from_str(text(row, "inspection_jcs")?).map_err(invalid)?;
        if inspection["principalInn"] != self.principal_inn {
            return Err(denied());
        }
        match (inspection["requiresMandate"].as_bool(), &mandate) {
            (Some(false), None) if self.mandate_guid.is_none() && !row.contains_key("mchd_id") => {}
            (Some(true), Some(m))
                if self.mandate_guid.as_ref() == Some(&m.mchd_guid)
                    && m.format_version == "EMCHD_1_003"
                    && row.get("mchd_guid") == Some(&m.mchd_guid)
                    && row
                        .get("request_id")
                        .is_some_and(|id| inspection["mandateRequestId"] == *id)
                    && row.get("status").is_some_and(|s| s == "ACTIVE") =>
            {
                check_scope(text(row, "authority_jcs")?)?;
                let refs = [&m.xml_bytes, &m.signature_bytes]
                    .map(|b| format!("vault://sha256/{}", hex::encode(Sha256::digest(b))));
                if inspection["mandateFiles"] != json!(refs) {
                    return Err(denied());
                }
            }
            _ => return Err(denied()),
        }
        let due = self.notification(db, ctx, now).await?;
        let payload = jcs(
            &json!({"submissionId":id,"formKnd":"1184076","flowKind":"OUTBOUND_DOCNPNO_503","authorityCode":self.authority_code,"xmlB64":self.package_b64,"signatureB64":signature,"mchd":mandate}),
        )?;
        if db.execute("UPDATE sys_outbox SET topic=$3,status='PENDING',payload_jcs=$4 WHERE org_id=$1 AND event_id=$2 AND topic='ru.tks.archive.prepared'",vec![org.into(),id.as_str().into(),crate::engines::tks::submission_orchestrator::TOPIC.into(),payload.into()]).await? != 1 { return Err(missing()); }
        db.execute("INSERT INTO ru_tks_docflow(id,org_id,operator_name,operator_docflow_id,state,updated_at_ms) VALUES($1,$2,'ASTRAL_PLATFORM',$1,'QUEUED',$3)",vec![id.as_str().into(),org.into(),now.into()]).await?;
        // Reserve the committed inventory with its own status. Publish deduplication evidence at ACK.
        let record = jcs(
            &json!({"submissionId":id,"demandId":self.demand_id,"authorityCode":self.authority_code,"inventorySha256":self.inventory_sha256,"notificationDueOn":due,"items":self.items}),
        )?;
        db.execute(
            INSERT_OUTBOX,
            vec![
                receipt_id(id).into(),
                org.into(),
                "ru.tks.archive.receipt".into(),
                record.into(),
                "PENDING".into(),
                now.into(),
                now.into(),
            ],
        )
        .await?;
        jcs(&json!({"aggregateId":id,"status":"QUEUED"}))
    }
}
pub(crate) async fn acknowledge(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &TaxId,
    at: i64,
) -> Result<(), ProblemDetails> {
    let rows=db.rows("SELECT event_id,payload_jcs FROM sys_outbox WHERE org_id=$1 AND event_id=$2 AND topic='ru.tks.archive.receipt' AND status='PENDING'",args(ctx,&receipt_id(id))).await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Receipt {
        submission_id: TaxId,
        demand_id: TaxId,
        authority_code: String,
        inventory_sha256: String,
        notification_due_on: BusinessDate,
        items: Vec<Submitted>,
    }
    let r: Receipt = serde_json::from_str(text(row, "payload_jcs")?).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    if r.submission_id != *id || r.items.is_empty() {
        return Err(invalid("unrelated inventory receipt"));
    }
    if db.execute("INSERT INTO ru_tks_demand_archive_response(org_id,id,demand_id,fns_authority_code,form_knd,inventory_sha256,notification_due_on,submitted_at_ms) SELECT d.org_id,$2,d.id,$4,'1184076',$5,$6,$7 FROM ru_tks_demand d
        JOIN ru_tks_docflow f ON f.org_id=d.org_id AND f.id=d.docflow_id
        LEFT JOIN ru_tax_submission_outbox t ON t.org_id=f.org_id AND t.id=f.submission_id
        WHERE d.org_id=$1 AND d.id=$3 AND COALESCE(d.fns_authority_code,t.fns_authority_code)=$4",vec![org.into(),id.as_str().into(),r.demand_id.as_str().into(),r.authority_code.as_str().into(),Param::Bytes(hex::decode(r.inventory_sha256).map_err(invalid)?),r.notification_due_on.to_string().into(),at.into()]).await? != 1 {return Err(missing());}
    let items = r.items.into_iter().map(|i| {
        Ok([
            org.into(),
            new_id("itm")?.into(),
            id.as_str().into(),
            i.item_code.into(),
            i.artifact_id.as_str().into(),
            r.authority_code.as_str().into(),
            Param::Bytes(hex::decode(i.sha256).map_err(invalid)?),
        ])
    });
    for batch in value_batches(items) {
        let (values, args) = batch?;
        db.execute(&format!("INSERT INTO ru_tks_demand_archive_item(org_id,id,submission_id,item_code,artifact_id,fns_authority_code,artifact_sha256) VALUES {values}"),args).await?;
    }
    if db.execute(
        "UPDATE sys_outbox SET status='SENT' WHERE org_id=$1 AND event_id=$2 AND topic='ru.tks.archive.receipt' AND status='PENDING'",
        args(ctx, text(row, "event_id")?),
    )
    .await? != 1 {return Err(missing());}
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn archive_wiring_smoke_mandate_scope() {
        assert_eq!(
            super::check_scope(r#"["03","21"]"#).unwrap_err().status,
            403
        );
        assert!(super::check_scope(r#"["22","03","21"]"#).is_ok());
    }
}
