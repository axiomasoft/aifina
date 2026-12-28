//! Transactional submission and demand handlers shared by both production stores.
#[cfg(test)]
#[path = "tests/export_scope.rs"]
mod export_scope;
#[cfg(test)]
#[path = "tests/outbox_cursor.rs"]
mod outbox_cursor;
#[cfg(test)]
#[path = "tests/submission_authority.rs"]
mod submission_authority;

use super::{
    approval,
    authority::require_authority,
    demand_504_builder::{DemandAnswer, DemandItem, build_answer},
    demands, invalid,
    mchd_envelope::MchdFormat,
};
use crate::engines::usn::{self, UsnStore};
use base64::{Engine, engine::general_purpose::STANDARD};
use aifina_core::{ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use aifina_ports::TaxAgency;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use aifina_tax::{
    adapters::dispatch::{PackHost, verify_org},
    domain::pack::PackData,
    ports::TaxStorePort,
};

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
        PACKAGE | demands::RECORD | super::operator::ION => Some("tax.calculation.run"),
        aifina_config_payroll::payroll_statutory::COMPILE => {
            Some(aifina_config_payroll::payroll_statutory::ABILITY)
        }
        _ => usn::command_ability(key),
    }
}
/// Both stores register the same semantic projections.
pub fn query_ability(key: &str) -> Option<&'static str> {
    match key {
        "ru.tks.demands"
        | "ru.tks.pdo"
        | "ru.tks.outbox"
        | "ru.tks.outbox.page"
        | super::history::VIEW
        | "ru.tks.export"
        | "ru.tks.prepare"
        | demands::CURSOR
        | "ru.tks.ens" => Some("tax.register.read"),
        _ => usn::query_ability(key),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Attachment {
    format_version: String,
    mchd_guid: String,
    xml_b64: String,
    signature_b64: String,
}

impl Attachment {
    pub(super) fn validated(self) -> Result<aifina_ports::MchdAttachment, ProblemDetails> {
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
pub(super) struct SignedReturn {
    pub(super) return_id: TaxId,
    submission_id: Option<TaxId>,
    pub(super) authority_code: String,
    pub(super) signature_b64: String,
    pub(super) mchd: Option<Attachment>,
    response: Option<demands::Response>,
    #[serde(default, rename = "approvalIssuedAt")]
    _approval_issued_at: Option<i64>,
}
pub(super) fn decode_request(payload: &serde_json::Value) -> Result<SignedReturn, ProblemDetails> {
    serde_json::from_value(payload.clone()).map_err(malformed)
}
fn decode(s: &str) -> Result<Vec<u8>, ProblemDetails> {
    STANDARD.decode(s).map_err(invalid)
}
// Reject detached signatures over different bytes before queuing. Full chain verification
// remains in the certified provider after the transaction.
pub(super) fn require_content_binding(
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
impl Snapshot {
    fn schema(&self) -> Result<(String, String, String), ProblemDetails> {
        let data: PackData = serde_json::from_str(&self.pack_data).map_err(invalid)?;
        let form = data
            .forms
            .get(&self.form_code)
            .ok_or_else(|| invalid("missing signed form mapping"))?;
        let xsd = data
            .schemas
            .get(&form.schema)
            .ok_or_else(|| invalid("missing pinned XSD"))?;
        if hex::encode(Sha256::digest(xsd.as_bytes())) != self.xsd_sha256 {
            return Err(invalid("signed XSD digest mismatch"));
        }
        Ok((form.schema.clone(), xsd.clone(), form.version.clone()))
    }
}
async fn load(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &TaxId,
    xml_hex: &str,
) -> Result<(Snapshot, Vec<u8>), ProblemDetails> {
    load_checked(db, ctx, id, xml_hex, false).await
}
async fn load_checked(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &TaxId,
    xml_hex: &str,
    allow_filed_history: bool,
) -> Result<(Snapshot, Vec<u8>), ProblemDetails> {
    let sql=format!("SELECT s.form_code,s.status,CAST(s.cel_critical_refusal_count AS TEXT) AS refusals,s.xsd_sha256,f.content_sha256,{xml_hex} AS xml_hex,CAST(p.pack_data_jcs AS TEXT) AS pack_data
        FROM tax_return_snapshot s JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id
        JOIN tax_pack_install p ON p.org_id=s.org_id AND p.id=s.pack_id
        WHERE s.org_id=$1 AND p.tenant_id=$2 AND s.id=$3 AND s.pack_sha256=p.content_sha256");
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
    let status_ok = snapshot.status == "READY_FOR_SIGN"
        || (allow_filed_history && snapshot.status == "FILED_LOCKED");
    if snapshot.refusals != "0" || !status_ok {
        return Err(aifina_core::problem_from_code(
            "aifina.tax.ks_critical_refusal",
            if allow_filed_history {
                "snapshot is not eligible for export"
            } else {
                "snapshot is not ready for signature"
            },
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
    if key == demands::RECORD {
        verify_org(db, ctx).await?;
        return demands::record(db, ctx, raw, now).await;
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
        if req.response.is_some()
            || req.authority_code != archive.authority_code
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
    let (name, xsd, _) = snap.schema()?;
    host.validate(&name, &xsd, &xml)?;
    let signature = decode(&req.signature_b64)?;
    let digest = require_content_binding(
        &xml,
        &signature,
        "CAdES-BES must bind the exact validated return",
    )?;
    let mchd = req.mchd.map(Attachment::validated).transpose()?;
    if let Some(proof) = approval::certified() {
        proof.consume(db, ctx, &digest, now).await?;
    } else {
        require_authority(db, ctx, &digest, &signature, mchd.as_ref(), now).await?;
        if mchd.is_some() {
            return Err(super::authority::denied());
        }
    }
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
    let mut body = json!({
        "submissionId": id,
        "attemptKey": idem,
        "returnId": req.return_id,
        "artifactSha256": snap.content_sha256,
        "formKnd": knd,
        "authorityCode": req.authority_code,
        "xmlB64": STANDARD.encode(xml),
        "signatureB64": req.signature_b64,
        "mchd": mchd
    });
    if let Some(response) = &req.response {
        body["response"] = json!(response);
    }
    let payload = canonicalize_jcs_string(&body).map_err(invalid)?;
    db.execute("INSERT INTO ru_tax_submission_outbox(id,org_id,snapshot_id,fns_authority_code,form_knd,artifact_sha256,created_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7)",vec![id.as_str().into(),org.into(),req.return_id.as_str().into(),req.authority_code.as_str().into(),knd.into(),snap.content_sha256.clone().into(),now.into()]).await?;
    db.execute("INSERT INTO ru_tks_docflow(id,org_id,submission_id,operator_name,operator_docflow_id,state,updated_at_ms) VALUES($1,$2,$1,'ASTRAL_PLATFORM',$1,'QUEUED',$3)",vec![id.as_str().into(),org.into(),now.into()]).await?;
    db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)",vec![id.as_str().into(),org.into(),TOPIC.into(),payload.into(),now.into()]).await?;
    if let Some(response) = req.response {
        response.link(db, org, &req.authority_code, &id).await?;
    }
    canonicalize_jcs_string(&json!({
        "aggregateId": id,
        "attemptKey": idem,
        "returnId": req.return_id,
        "artifactSha256": snap.content_sha256,
        "status": "QUEUED",
        "deliveryConfirmed": false,
        "operatorVerified": false
    }))
    .map_err(invalid)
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
        demands::CURSOR => return demands::cursor(db, ctx, filters).await,
        "ru.tks.pdo" => return super::delivery::pdo(db, ctx, filters).await,
        "ru.tks.outbox" => return outbox_query(db, ctx, filters, false).await,
        "ru.tks.outbox.page" => return outbox_query(db, ctx, filters, true).await,
        super::history::VIEW => return super::history::query(db, ctx, filters, now).await,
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
                #[serde(default)]
                expected_content_sha256: Option<String>,
                #[serde(default)]
                authority_code: Option<String>,
            }
            let target: Target = serde_json::from_str(filters).map_err(malformed)?;
            if key == "ru.tks.export" && ctx.visible_direction_ids != "*" {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.access_denied",
                    "full direction scope required to export statutory form",
                )
                .with_status(403));
            }
            if key == "ru.tks.prepare"
                && let Some(p) =
                    crate::engines::archive::submission::prepared(db, ctx, &target.return_id)
                        .await?
            {
                return p.for_signing(&target.return_id);
            }
            let (s, xml) =
                load_checked(db, ctx, &target.return_id, xml_hex, key == "ru.tks.export").await?;
            if let Some(expected) = target.expected_content_sha256.as_deref()
                && expected != s.content_sha256
            {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.return_binding_mismatch",
                    "return file digest does not match expected version",
                )
                .with_status(409));
            }
            if key == "ru.tks.prepare"
                && s.form_code == "KND1151001"
                && let Some(office) = target.authority_code.as_deref()
            {
                super::authority::validate_vat_recipient(&xml, office)?;
            }
            let (name, xsd, version) = s.schema()?;
            aifina_tax_host::atcp_archive::validate_schema(&name, &xsd, &xml)?;
            let is_historical = s.status == "FILED_LOCKED";
            let mut result = json!({
                "aggregateId": target.return_id,
                "status": s.status,
                "contentSha256": s.content_sha256,
                "formVersion": version,
                "xmlB64": STANDARD.encode(&xml),
                "formKnd": s.form_code.trim_start_matches("KND"),
            });
            if !is_historical {
                result["digestToSign"] = json!(hex::encode(aifina_crypto_gost::streebog_256(&xml)));
            }
            if let Some(office) = target.authority_code {
                result["authorityCode"] = json!(office);
            }
            if key == "ru.tks.export" {
                result["historical"] = json!(is_historical);
                result["signingAllowed"] = json!(false);
                result["archiveAccess"] = json!(false);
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

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OutboxFilter {
    #[serde(default)]
    after_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    submission_id: Option<TaxId>,
}

const DEFAULT_OUTBOX_LIMIT: usize = 100;
const MAX_OUTBOX_LIMIT: usize = 500;

async fn outbox_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
    envelope: bool,
) -> Result<String, ProblemDetails> {
    let filter: OutboxFilter = if filters.trim().is_empty() {
        OutboxFilter::default()
    } else {
        serde_json::from_str(filters).map_err(malformed)?
    };
    let org = ctx.org_id.as_str();
    let base = "SELECT o.id,o.snapshot_id,o.artifact_sha256,d.state,d.operator_name,d.operator_docflow_id \
        FROM ru_tax_submission_outbox o \
        JOIN ru_tks_docflow d ON d.org_id=o.org_id AND d.submission_id=o.id \
        WHERE o.org_id=$1 \
        UNION ALL \
        SELECT d.id,NULL AS snapshot_id,NULL AS artifact_sha256,d.state,d.operator_name,d.operator_docflow_id \
        FROM ru_tks_docflow d \
        JOIN sys_outbox e ON e.org_id=d.org_id AND e.event_id=d.id \
        WHERE d.org_id=$1 AND d.submission_id IS NULL AND e.topic='ru.tks.signed_container'";

    if let Some(target_id) = filter.submission_id {
        let sql = format!("SELECT * FROM ({base}) q WHERE q.id=$2 ORDER BY q.id ASC LIMIT 2");
        let rows = db
            .rows(&sql, vec![org.into(), target_id.as_str().into()])
            .await?;
        if !envelope {
            return canonicalize_jcs_string(&rows).map_err(invalid);
        }
        return canonicalize_jcs_string(&json!({
            "items": rows,
            "nextCursor": serde_json::Value::Null,
            "hasMore": false,
            "complete": true,
            "requestedLimit": 1
        }))
        .map_err(invalid);
    }

    if !envelope && filter.after_id.is_none() && filter.limit.is_none() {
        let sql = format!("SELECT * FROM ({base}) q ORDER BY q.id ASC");
        let rows = db.rows(&sql, vec![org.into()]).await?;
        return canonicalize_jcs_string(&rows).map_err(invalid);
    }

    let limit = filter.limit.unwrap_or(DEFAULT_OUTBOX_LIMIT);
    if limit == 0 || limit > MAX_OUTBOX_LIMIT {
        return Err(invalid("outbox limit must be between 1 and 500"));
    }
    let after = match filter.after_id.as_deref() {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(invalid("outbox cursor must not be empty"));
            }
            Some(TaxId::parse(raw).map_err(invalid)?)
        }
        None => None,
    };
    let fetch = i64::try_from(limit + 1).map_err(invalid)?;
    let (sql, args) = match &after {
        Some(cursor) => (
            format!("SELECT * FROM ({base}) q WHERE q.id > $2 ORDER BY q.id ASC LIMIT $3"),
            vec![org.into(), cursor.as_str().into(), fetch.into()],
        ),
        None => (
            format!("SELECT * FROM ({base}) q ORDER BY q.id ASC LIMIT $2"),
            vec![org.into(), fetch.into()],
        ),
    };
    let mut rows = db.rows(&sql, args).await?;
    let has_more = rows.len() > limit;
    if has_more {
        rows.truncate(limit);
    }
    let next_cursor = has_more
        .then(|| rows.last().and_then(|r| r.get("id").cloned()))
        .flatten();
    if !envelope {
        return canonicalize_jcs_string(&rows).map_err(invalid);
    }
    canonicalize_jcs_string(&json!({
        "items": rows,
        "nextCursor": next_cursor,
        "hasMore": has_more,
        "complete": !has_more,
        "requestedLimit": limit
    }))
    .map_err(invalid)
}
