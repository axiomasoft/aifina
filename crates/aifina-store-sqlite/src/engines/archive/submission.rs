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
        let package = STANDARD.decode(&self.package_b64).map_err(invalid)?;
        let digest = aifina_crypto_gost::streebog_256(&package);
        let rows=db.rows("SELECT s.inspection_jcs,m.mchd_guid,m.authority_jcs,c.status FROM doc_ukep_signature s LEFT JOIN doc_mchd_registry m ON m.org_id=s.org_id AND m.id=s.mchd_id AND m.representative_vault_id=s.signer_vault_id AND m.principal_inn=$6 AND m.valid_from_ms<=$5 AND m.valid_to_ms>=$5 LEFT JOIN doc_mchd_cache c ON c.org_id=m.org_id AND c.mchd_id=m.id AND c.received_at_ms BETWEEN $7 AND $5 WHERE s.org_id=$1 AND s.actor_id=$2 AND s.cms_der=$3 AND s.payload_streebog256=$4 AND s.cades_level IN ('CADES_X_LONG_TYPE1','CADES_E_A') AND s.t_sig_ms BETWEEN $7 AND $5 ORDER BY c.received_at_ms DESC,c.id DESC LIMIT 1",vec![org.into(),ctx.actor_id.as_str().into(),Param::Bytes(STANDARD.decode(signature).map_err(invalid)?),Param::Bytes(digest.to_vec()),now.into(),self.principal_inn.as_str().into(),now.saturating_sub(300_000).into()]).await?;
        let row = rows.first().ok_or_else(denied)?;
        let inspection: Value =
            serde_json::from_str(text(row, "inspection_jcs")?).map_err(invalid)?;
        if inspection["principalInn"] != self.principal_inn {
            return Err(denied());
        }
        match (inspection["requiresMandate"].as_bool(), &mandate) {
            (Some(false), None) if self.mandate_guid.is_none() => {}
            (Some(true), Some(m))
                if self.mandate_guid.as_ref() == Some(&m.mchd_guid)
                    && m.format_version == "EMCHD_1_003"
                    && row.get("mchd_guid") == Some(&m.mchd_guid)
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
        let calendar=db.rows("SELECT MIN(c.cal_date) AS due FROM ru_tks_demand d JOIN core_organization o ON o.id=d.org_id JOIN ref_production_calendar c ON c.jurisdiction_id=o.country_jurisdiction_id WHERE d.org_id=$1 AND d.id=$2 AND c.cal_date>d.received_on AND c.superseded_by_id IS NULL AND c.day_kind IN ('WORKING','WORKDAY','WORKING_DAY','SHORTENED','PRE_HOLIDAY')",args(ctx,self.demand_id.as_str())).await?;
        let due = text(calendar.first().ok_or_else(missing)?, "due")?;
        db.lock(org, id.as_str()).await?;
        let payload = jcs(
            &json!({"submissionId":id,"formKnd":"1184076","flowKind":"OUTBOUND_DOCNPNO_503","authorityCode":self.authority_code,"xmlB64":self.package_b64,"signatureB64":signature,"mchd":mandate}),
        )?;
        db.execute("INSERT INTO ru_tks_docflow(id,org_id,operator_name,operator_docflow_id,state,updated_at_ms) VALUES($1,$2,'ASTRAL_PLATFORM',$1,'QUEUED',$3)",vec![id.as_str().into(),org.into(),now.into()]).await?;
        db.execute("UPDATE sys_outbox SET topic=$3,status='PENDING',payload_jcs=$4 WHERE org_id=$1 AND event_id=$2 AND topic='ru.tks.archive.prepared'",vec![org.into(),id.as_str().into(),crate::engines::tks::submission_orchestrator::TOPIC.into(),payload.into()]).await?;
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
        demand_id: TaxId,
        authority_code: String,
        inventory_sha256: String,
        notification_due_on: BusinessDate,
        items: Vec<Submitted>,
    }
    let r: Receipt = serde_json::from_str(text(row, "payload_jcs")?).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    db.execute("INSERT INTO ru_tks_demand_archive_response(org_id,id,demand_id,fns_authority_code,form_knd,inventory_sha256,notification_due_on,submitted_at_ms) VALUES($1,$2,$3,$4,'1184076',$5,$6,$7)",vec![org.into(),id.as_str().into(),r.demand_id.as_str().into(),r.authority_code.as_str().into(),Param::Bytes(hex::decode(r.inventory_sha256).map_err(invalid)?),r.notification_due_on.to_string().into(),at.into()]).await?;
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
    db.execute(
        "UPDATE sys_outbox SET status='SENT' WHERE org_id=$1 AND event_id=$2",
        args(ctx, text(row, "event_id")?),
    )
    .await?;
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
