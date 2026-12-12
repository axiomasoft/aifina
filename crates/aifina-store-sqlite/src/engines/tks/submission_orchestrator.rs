//! Transactional submission and demand handlers shared by both production stores.
#[cfg(test)]
#[path = "tests/submission_authority.rs"]
mod submission_authority;

use super::{
    approval,
    demand_504_builder::{DemandAnswer, DemandItem, build_answer},
    invalid,
    mchd_envelope::MchdFormat,
};
use crate::engines::usn::{self, UsnStore};
use aifina_core::{ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use aifina_ports::TaxAgency;
use aifina_tax::{
    adapters::dispatch::{PackHost, verify_org},
    domain::pack::PackData,
    ports::TaxStorePort,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

/// A signed declaration or ENS ION request, never dispatched during the database transaction.
pub const SUBMIT: &str = "ru.tks.submit";
/// Build a response to an existing scoped demand.
pub const PACKAGE: &str = "ru.tks.build_package";
/// Transactional outbox channel consumed by the fenced delivery worker.
pub const TOPIC: &str = "ru.tks.signed_container";

/// Both stores register the same application commands.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        SUBMIT => Some(approval::ABILITY),
        PACKAGE | super::operator::ION => Some("tax.calculation.run"),
        aifina_config_payroll::payroll_statutory::COMPILE => {
            Some(aifina_config_payroll::payroll_statutory::ABILITY)
        }
        _ => usn::command_ability(key),
    }
}
/// Both stores register the same semantic projections.
pub fn query_ability(key: &str) -> Option<&'static str> {
    match key {
        "ru.tks.demands" | "ru.tks.pdo" | "ru.tks.outbox" | "ru.tks.export" | "ru.tks.prepare"
        | "ru.tks.ens" => Some("tax.register.read"),
        _ => usn::query_ability(key),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Attachment {
    format_version: String,
    mchd_guid: String,
    xml_b64: String,
    signature_b64: String,
}

impl Attachment {
    fn validated(self) -> Result<aifina_ports::MchdAttachment, ProblemDetails> {
        let (format, agency) = match self.format_version.as_str() {
            "FNS_5_02" => (MchdFormat::Fns502, TaxAgency::Fns),
            "FNS_5_03" => (MchdFormat::Fns503, TaxAgency::Fns),
            "EMCHD_1_003" => (MchdFormat::Emchd003, TaxAgency::Fns),
            _ => return Err(invalid("MChD must match the FNS recipient")),
        };
        format.attachment(
            agency,
            &self.mchd_guid,
            decode(&self.xml_b64)?,
            decode(&self.signature_b64)?,
        )
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SignedReturn {
    return_id: TaxId,
    submission_id: Option<TaxId>,
    authority_code: String,
    signature_b64: String,
    mchd: Option<Attachment>,
    #[serde(default, rename = "approvalIssuedAt")]
    _approval_issued_at: Option<i64>,
}
fn decode(s: &str) -> Result<Vec<u8>, ProblemDetails> {
    STANDARD.decode(s).map_err(invalid)
}
// Reject detached signatures over different bytes before queuing. Full chain verification
// remains in the certified provider after the transaction.
fn require_content_binding(
    bytes: &[u8],
    signature: &[u8],
    detail: &str,
) -> Result<[u8; 32], ProblemDetails> {
    let cms = aifina_crypto_gost::inspect_cms_der(signature)?;
    let digest = aifina_crypto_gost::streebog_256(bytes);
    if cms.digest_oid != "1.2.643.7.1.1.2.2"
        || !cms.has_signing_cert_v2
        || cms.content_digest_hex != hex::encode(digest)
    {
        return Err(invalid(detail));
    }
    Ok(digest)
}

// Only the signing engine can attest scope and parent checks for this exact payload.
// Check the latest lookup before filtering status so a revocation cannot expose an older grant.
async fn require_authority(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    digest: &[u8; 32],
    signature: &[u8],
    mandate: Option<&aifina_ports::MchdAttachment>,
    now: i64,
) -> Result<(), ProblemDetails> {
    use aifina_tax::ports::Param;
    let denied = || {
        ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "current mandate bound to the signed return required",
        )
        .with_status(403)
    };
    let rows = db
        .rows(
            "SELECT s.inspection_jcs,s.actor_id,s.mchd_id,m.mchd_guid,m.principal_inn,c.status,c.request_id
         FROM doc_ukep_signature s
         LEFT JOIN doc_mchd_registry m ON m.org_id=s.org_id AND m.id=s.mchd_id
           AND m.representative_vault_id=s.signer_vault_id
           AND s.t_sig_ms BETWEEN m.valid_from_ms AND m.valid_to_ms
           AND $4 BETWEEN m.valid_from_ms AND m.valid_to_ms AND s.t_sig_ms <= $4
         LEFT JOIN doc_mchd_cache c ON c.org_id=m.org_id AND c.mchd_id=m.id
           AND c.id=(SELECT x.id FROM doc_mchd_cache x WHERE x.org_id=m.org_id AND x.mchd_id=m.id
                     ORDER BY x.received_at_ms DESC,x.id DESC LIMIT 1)
           AND c.received_at_ms BETWEEN $5 AND $4 AND c.received_at_ms >= s.t_sig_ms
           AND c.consumed_at_ms BETWEEN c.received_at_ms AND $4 AND c.cache_mode='SINGLE_USE'
         WHERE s.org_id=$1 AND s.payload_streebog256=$2 AND s.cms_der=$3 LIMIT 2",
            vec![
                ctx.org_id.as_str().into(),
                Param::Bytes(digest.to_vec()),
                Param::Bytes(signature.to_vec()),
                now.into(),
                now.saturating_sub(999).into(),
            ],
        )
        .await?;
    // Direct external signatures have no local signing record. Never allow stripping
    // the attachment from a registered representative's signature.
    if rows.is_empty() && mandate.is_none() {
        return Ok(());
    }
    let [row] = rows.as_slice() else {
        return Err(denied());
    };
    if row["actor_id"] != ctx.actor_id.as_str() {
        return Err(denied());
    }
    let proof: serde_json::Value =
        serde_json::from_str(&row["inspection_jcs"]).map_err(|_| denied())?;
    match (proof["requiresMandate"].as_bool(), mandate) {
        (Some(false), None) if !row.contains_key("mchd_id") => Ok(()),
        (Some(true), Some(m))
            if row.get("mchd_guid") == Some(&m.mchd_guid)
                && row
                    .get("request_id")
                    .is_some_and(|id| proof["mandateRequestId"] == *id)
                && row.get("status").is_some_and(|s| s == "ACTIVE")
                && row
                    .get("principal_inn")
                    .is_some_and(|inn| !inn.is_empty() && proof["principalInn"] == *inn) =>
        {
            let refs = [&m.xml_bytes, &m.signature_bytes]
                .map(|b| format!("vault://sha256/{}", hex::encode(Sha256::digest(b))));
            (proof["mandateFiles"] == json!(refs))
                .then_some(())
                .ok_or_else(denied)
        }
        _ => Err(denied()),
    }
}
fn malformed(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()).with_status(400)
}

#[derive(Deserialize)]
struct Snapshot {
    form_code: String,
    status: String,
    refusals: String,
    content_sha256: String,
    xml_hex: String,
    xsd_sha256: String,
    pack_data: String,
}
async fn load(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &TaxId,
    xml_hex: &str,
) -> Result<(Snapshot, Vec<u8>), ProblemDetails> {
    let sql=format!("SELECT s.form_code,s.status,CAST(s.cel_critical_refusal_count AS TEXT) AS refusals,s.xsd_sha256,f.content_sha256,{xml_hex} AS xml_hex,CAST(p.pack_data_jcs AS TEXT) AS pack_data
        FROM tax_return_snapshot s JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id
        JOIN tax_pack_install p ON p.org_id=s.org_id AND p.id=s.pack_id
        WHERE s.org_id=$1 AND p.tenant_id=$2 AND s.id=$3");
    let rows = db
        .rows(
            &sql,
            vec![
                ctx.org_id.as_str().into(),
                ctx.tenant_id.as_str().into(),
                id.as_str().into(),
            ],
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Err(invalid("one scoped declaration file required"));
    };
    let snapshot: Snapshot = serde_json::from_value(json!(row)).map_err(invalid)?;
    if snapshot.refusals != "0" || snapshot.status != "READY_FOR_SIGN" {
        return Err(aifina_core::problem_from_code(
            "aifina.tax.ks_critical_refusal",
            "snapshot is not ready for signature",
        )
        .with_status(422));
    }
    let xml = hex::decode(&snapshot.xml_hex).map_err(invalid)?;
    if hex::encode(Sha256::digest(&xml)) != snapshot.content_sha256 {
        return Err(invalid("return file digest mismatch"));
    }
    Ok((snapshot, xml))
}

/// Dispatch inside the caller's receipt transaction; legacy tax operations retain their original handler.
#[expect(
    clippy::too_many_arguments,
    reason = "Both storage backends supply their binary projection inside the existing command transaction"
)]
pub async fn command(
    db: &mut impl UsnStore,
    host: &impl PackHost,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    idem: &str,
    now: i64,
    xml_hex: &str,
) -> Result<String, ProblemDetails> {
    if key == aifina_config_payroll::payroll_statutory::COMPILE {
        return aifina_config_payroll::payroll_statutory::compile(db, host, ctx, raw, now).await;
    }
    if key != SUBMIT && key != PACKAGE && key != super::operator::ION {
        return usn::command(db, host, ctx, key, raw, idem, now).await;
    }
    verify_org(db, ctx).await?;
    if key == super::operator::ION {
        super::operator::verified_ion(raw)?;
        let id = TaxId::generate();
        db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,'ru.tks.ion',$3,'SENT',$4,$4)" ,vec![id.as_str().into(),ctx.org_id.as_str().into(),raw.into(),now.into()]).await?;
        return canonicalize_jcs_string(&json!({"aggregateId":id})).map_err(invalid);
    }
    if key == PACKAGE {
        return package(db, ctx, raw).await;
    }
    approval::check(
        key,
        ctx,
        &serde_json::from_str(raw).map_err(malformed)?,
        now / 1000,
    )?;
    let req: SignedReturn = serde_json::from_str(raw).map_err(malformed)?;
    if req.authority_code.len() != 4 || !req.authority_code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("four-digit authority required"));
    }
    if let Some(archive) =
        crate::engines::archive::submission::prepared(db, ctx, &req.return_id).await?
    {
        if req.authority_code != archive.authority_code
            || req
                .submission_id
                .as_ref()
                .is_some_and(|id| id != &req.return_id)
        {
            return Err(invalid("prepared submission identity mismatch"));
        }
        return archive
            .submit(
                db,
                ctx,
                &req.return_id,
                &req.signature_b64,
                req.mchd.map(Attachment::validated).transpose()?,
                now,
            )
            .await;
    }
    let (snap, xml) = load(db, ctx, &req.return_id, xml_hex).await?;
    let data: PackData = serde_json::from_str(&snap.pack_data).map_err(invalid)?;
    let form = data
        .forms
        .get(&snap.form_code)
        .ok_or_else(|| invalid("missing signed form mapping"))?;
    let xsd = data
        .schemas
        .get(&form.schema)
        .ok_or_else(|| invalid("missing pinned XSD"))?;
    if hex::encode(Sha256::digest(xsd.as_bytes())) != snap.xsd_sha256 {
        return Err(invalid("signed XSD digest mismatch"));
    }
    host.validate(&form.schema, xsd, &xml)?;
    let signature = decode(&req.signature_b64)?;
    let digest = require_content_binding(
        &xml,
        &signature,
        "CAdES-BES must bind the exact validated return",
    )?;
    let mchd = req.mchd.map(Attachment::validated).transpose()?;
    require_authority(db, ctx, &digest, &signature, mchd.as_ref(), now).await?;
    if let Some(mandate) = &mchd {
        require_content_binding(
            &mandate.xml_bytes,
            &mandate.signature_bytes,
            "CAdES-BES must bind the exact mandate",
        )?;
    }
    let id = req.submission_id.unwrap_or_else(TaxId::generate);
    let org = ctx.org_id.as_str();
    let knd = snap
        .form_code
        .strip_prefix("KND")
        .unwrap_or(&snap.form_code);
    let payload=canonicalize_jcs_string(&json!({"submissionId":id,"formKnd":knd,"authorityCode":req.authority_code,"xmlB64":STANDARD.encode(xml),"signatureB64":req.signature_b64,"mchd":mchd})).map_err(invalid)?;
    db.execute("INSERT INTO ru_tax_submission_outbox(id,org_id,snapshot_id,fns_authority_code,form_knd,artifact_sha256,created_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7)",vec![id.as_str().into(),org.into(),req.return_id.as_str().into(),req.authority_code.into(),knd.into(),snap.content_sha256.into(),now.into()]).await?;
    db.execute("INSERT INTO ru_tks_docflow(id,org_id,submission_id,operator_name,operator_docflow_id,state,updated_at_ms) VALUES($1,$2,$1,'ASTRAL_PLATFORM',$1,'QUEUED',$3)",vec![id.as_str().into(),org.into(),now.into()]).await?;
    db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)",vec![id.as_str().into(),org.into(),TOPIC.into(),payload.into(),now.into()]).await?;
    canonicalize_jcs_string(&json!({"aggregateId":id,"status":"QUEUED"})).map_err(invalid)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AnswerItem {
    item_code: String,
    explanation: String,
    tax_understated: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Package {
    demand_id: TaxId,
    correction_number: u32,
    items: Vec<AnswerItem>,
}
async fn package(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: Package = serde_json::from_str(raw).map_err(malformed)?;
    if db
        .rows(
            "SELECT id FROM ru_tks_demand WHERE org_id=$1 AND id=$2 AND article='88.3'",
            vec![ctx.org_id.as_str().into(), req.demand_id.as_str().into()],
        )
        .await?
        .is_empty()
    {
        return Err(invalid("unknown demand"));
    }
    let items = req
        .items
        .iter()
        .map(|i| DemandItem {
            item_code: &i.item_code,
            explanation: &i.explanation,
            tax_understated: i.tax_understated,
        })
        .collect::<Vec<_>>();
    let mut result = json!({"aggregateId":req.demand_id});
    match build_answer(req.demand_id.as_prefixed(), req.correction_number, &items)? {
        DemandAnswer::Explanation(xml) => result["xmlB64"] = json!(STANDARD.encode(xml)),
        DemandAnswer::AmendedReturn(n) => result["correctionNumber"] = json!(n),
    }
    canonicalize_jcs_string(&result).map_err(invalid)
}

/// Render the sealed file or project tenant-scoped outbox and demand rows.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    filters: &str,
    now: i64,
    xml_hex: &str,
) -> Result<String, ProblemDetails> {
    if !key.starts_with("ru.tks.") {
        return usn::query(db, ctx, key, filters, now).await;
    }
    verify_org(db, ctx).await?;
    let sql = match key {
        "ru.tks.pdo" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Filter {
                submission_id: TaxId,
            }
            let f: Filter = serde_json::from_str(filters).map_err(invalid)?;
            let rows=db.rows("SELECT id,operator_name,operator_docflow_id,CAST(updated_at_ms AS TEXT) AS stamp FROM ru_tks_docflow WHERE org_id=$1 AND id=$2 AND state='DELIVERED_OPERATOR'",vec![ctx.org_id.as_str().into(),f.submission_id.as_str().into()]).await?;
            let [r] = rows.as_slice() else {
                return Err(invalid("PDO is not yet available"));
            };
            return canonicalize_jcs_string(&json!({"submissionId":f.submission_id,"operatorName":r.get("operator_name"),"docflowId":r.get("operator_docflow_id"),"acceptedAtEpochSeconds":r.get("stamp").ok_or_else(||invalid("missing PDO time"))?.parse::<i64>().map_err(invalid)?/1000})).map_err(invalid);
        }
        "ru.tks.outbox" => {
            "SELECT o.id,o.snapshot_id,o.artifact_sha256,d.state,d.operator_name,d.operator_docflow_id FROM ru_tax_submission_outbox o JOIN ru_tks_docflow d ON d.org_id=o.org_id AND d.submission_id=o.id WHERE o.org_id=$1 UNION ALL SELECT d.id,NULL,NULL,d.state,d.operator_name,d.operator_docflow_id FROM ru_tks_docflow d JOIN sys_outbox e ON e.org_id=d.org_id AND e.event_id=d.id WHERE d.org_id=$1 AND d.submission_id IS NULL AND e.topic='ru.tks.signed_container' ORDER BY 1"
        }
        "ru.tks.ens" => {
            let rows=db.rows("SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='ru.tks.ion' ORDER BY occurred_at_ms,event_id",vec![ctx.org_id.as_str().into()]).await?;
            let replies = rows
                .iter()
                .map(|r| {
                    serde_json::from_str::<aifina_ports::EnsIonResponseXml>(
                        r.get("payload_jcs")
                            .ok_or_else(|| invalid("missing ION reply"))?,
                    )
                    .map_err(invalid)
                })
                .collect::<Result<Vec<_>, _>>()?;
            return canonicalize_jcs_string(&replies).map_err(invalid);
        }
        "ru.tks.demands" => {
            "SELECT id,docflow_id,demand_number,article,CAST(receipt_due_on AS TEXT) AS receipt_due_on,CAST(answer_due_on AS TEXT) AS answer_due_on FROM ru_tks_demand WHERE org_id=$1 ORDER BY answer_due_on,id"
        }
        "ru.tks.prepare" | "ru.tks.export" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Target {
                return_id: TaxId,
            }
            let target: Target = serde_json::from_str(filters).map_err(malformed)?;
            if key == "ru.tks.prepare"
                && let Some(p) =
                    crate::engines::archive::submission::prepared(db, ctx, &target.return_id)
                        .await?
            {
                return p.for_signing(&target.return_id);
            }
            let (s, xml) = load(db, ctx, &target.return_id, xml_hex).await?;
            let mut result = json!({"aggregateId":target.return_id,"xmlB64":STANDARD.encode(&xml),"formKnd":s.form_code.trim_start_matches("KND"),"digestToSign":hex::encode(aifina_crypto_gost::streebog_256(&xml))});
            if key == "ru.tks.export" {
                result["pdfB64"] = json!(
                    STANDARD.encode(
                        aifina_render::statutory_pdf417::export_xml(
                            target.return_id.as_str(),
                            &s.content_sha256,
                            xml
                        )
                        .map_err(invalid)?
                    )
                );
            }
            return canonicalize_jcs_string(&result).map_err(invalid);
        }
        _ => return Err(invalid("unknown TKS projection")),
    };
    canonicalize_jcs_string(&db.rows(sql, vec![ctx.org_id.as_str().into()]).await?).map_err(invalid)
}
