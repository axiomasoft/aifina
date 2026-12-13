//! Archive commands enlisted in the authenticated receipt transaction.
use crate::engines::upd_503_ukd_502::invalid;
use aifina_core::{
    BusinessDate, DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_value,
};
use aifina_docs::archive::{
    retention_policy::{RetentionRule, extend_hold},
    worm_custody_service::{CustodyMutation, guard_mutation, manifest_blake3},
};
use aifina_ports::QueryPage;
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

mod package;
pub mod restamp;
pub(crate) mod submission;

/// Seal the stored primary document's original and detached signature.
pub const SEAL: &str = "docs.archive.seal";
/// Organization and direction scoped sealed manifest.
pub const MANIFEST: &str = "docs.archive.manifest";
/// Assemble a document production for an existing demand.
pub const PACKAGE: &str = "ru.tks.build_archive_package";
/// Capability shared by the archive projections and document production.
pub const EXPORT: &str = "doc.archive.export_93nk";

/// Command capability on either transport.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        SEAL => Some("doc.primary.post"),
        PACKAGE | restamp::DRAIN => Some(EXPORT),
        _ => None,
    }
}

pub(crate) const INSERT_OUTBOX: &str = "INSERT INTO sys_outbox
    (event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
    VALUES ($1,$2,$3,$4,$5,$6,$7)";

type Row = BTreeMap<String, String>;
fn missing() -> ProblemDetails {
    ProblemDetails::from_code("aifina.resource.not_found", "archive record unavailable")
        .with_status(404)
}
fn text<'a>(r: &'a Row, k: &str) -> Result<&'a str, ProblemDetails> {
    r.get(k).map(String::as_str).ok_or_else(missing)
}
fn args(ctx: &TenantCtx, id: &str) -> Vec<Param> {
    vec![ctx.org_id.as_str().into(), id.into()]
}
fn visible(ctx: &TenantCtx, r: &Row) -> bool {
    ctx.visible_direction_ids == "*"
        || r.get("direction_id")
            .is_some_and(|dir| ctx.visible_direction_ids.split(',').any(|d| d == dir))
}
pub(crate) fn jcs(value: &Value) -> Result<String, ProblemDetails> {
    canonicalize_jcs_value(value).map_err(invalid)
}
fn new_id(prefix: &str) -> Result<String, ProblemDetails> {
    PrefixedUlid::generate(prefix)
        .map(|id| id.to_string())
        .map_err(invalid)
}

async fn manifest(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &str,
) -> Result<Row, ProblemDetails> {
    let rows=db.rows("SELECT m.id,m.manifest_jcs,m.retain_until,d.direction_id FROM doc_archive_manifest m JOIN doc_header d ON d.id=m.document_id AND d.org_id=m.org_id WHERE m.org_id=$1 AND m.document_id=$2",args(ctx,id)).await?;
    rows.into_iter()
        .find(|r| visible(ctx, r))
        .ok_or_else(missing)
}
/// Read under the existing SemanticQuery snapshot.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: Option<&str>,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let id = DocumentId::parse(id.unwrap_or_default()).map_err(invalid)?;
    let r = manifest(db, ctx, id.as_str()).await?;
    let data: Value = serde_json::from_str(text(&r, "manifest_jcs")?).map_err(invalid)?;
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Seal {
    doc_id: DocumentId,
    retention_rule: RetentionRule,
    // Only a pinned, finite horizon opts into extension. An ordinary second
    // seal is still a version replacement and must pass the WORM guard.
    expected_retain_until: Option<BusinessDate>,
}
struct File {
    filename: String,
    bytes: Vec<u8>,
    digest: [u8; 32],
}
impl File {
    fn from_bytes(filename: String, bytes: Vec<u8>) -> Self {
        Self {
            filename,
            digest: Sha256::digest(&bytes).into(),
            bytes,
        }
    }
    fn from_base64(name: String, encoded: &str) -> Result<Self, ProblemDetails> {
        aifina_render::art93_scan_normalizer::validate_filename(&name)?;
        let bytes = STANDARD.decode(encoded).map_err(invalid)?;
        if bytes.is_empty() {
            return Err(invalid("empty archived file"));
        }
        Ok(Self::from_bytes(name, bytes))
    }
    fn sha(&self) -> String {
        hex::encode(self.digest)
    }
}

async fn seal(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    s: Seal,
    now: i64,
    pg: bool,
) -> Result<String, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let doc = s.doc_id.as_str();
    db.lock(org, doc).await?;
    let r=db.rows("SELECT h.direction_id,h.economic_date,CAST(h.ext AS TEXT) AS ext FROM doc_header h JOIN doc_primary_header p ON p.org_id=h.org_id AND p.id=h.id WHERE h.org_id=$1 AND h.id=$2",args(ctx,doc)).await?.into_iter().find(|r|visible(ctx,r)).ok_or_else(missing)?;
    let prior = db
        .rows(
            "SELECT retain_until,manifest_jcs FROM doc_archive_manifest
         WHERE org_id=$1 AND document_id=$2",
            args(ctx, doc),
        )
        .await?
        .pop();
    let horizon = || {
        s.retention_rule.horizon(
            BusinessDate::parse(text(&r, "economic_date")?).map_err(invalid)?,
            None,
        )
    };
    if let Some(prior) = prior {
        let current = prior
            .get("retain_until")
            .map(|v| BusinessDate::parse(v))
            .transpose()
            .map_err(invalid)?;
        let Some(expected) = s.expected_retain_until else {
            guard_mutation(
                CustodyMutation::CommitNewVersion,
                current,
                BusinessDate::from_utc_ms(now).map_err(invalid)?,
            )?;
            return Err(invalid("document already sealed"));
        };
        if current != Some(expected) {
            return Err(conflict());
        }
        let end = extend_hold(current, horizon()?)?;
        let hash = extend(db, ctx, doc, expected, end, text(&prior, "manifest_jcs")?).await?;
        protect_subjects(db, ctx, doc, s.retention_rule, end, now).await?;
        return jcs(&json!({
            "aggregateId": doc, "manifestBlake3": hex::encode(hash), "effectiveRetainUntil": end
        }));
    }
    if s.expected_retain_until.is_some() {
        return Err(missing());
    }
    let end = horizon()?;
    let ext: Value = serde_json::from_str(text(&r, "ext")?).map_err(invalid)?;
    let original = &ext["original"];
    let name = original["fileId"]
        .as_str()
        .ok_or_else(|| invalid("missing stored file identity"))?;
    let file = File::from_base64(
        format!("{name}.xml"),
        original["xmlBase64"]
            .as_str()
            .ok_or_else(|| invalid("missing stored original XML"))?,
    )?;
    let digest = aifina_crypto_gost::streebog_256(&file.bytes);
    let cms = if pg {
        "encode(s.cms_der,'hex')"
    } else {
        "hex(s.cms_der)"
    };
    let sig_rows=db.rows(&format!("SELECT s.id,{cms} AS cms FROM doc_ukep_signature s JOIN doc_edo_envelope e ON e.org_id=s.org_id AND e.id=s.envelope_id WHERE s.org_id=$1 AND e.document_id=$2 AND s.payload_streebog256=$3 AND s.cades_level IN ('CADES_X_LONG_TYPE1','CADES_E_A') ORDER BY s.id DESC LIMIT 1"),vec![org.into(),doc.into(),Param::Bytes(digest.to_vec())]).await?;
    let sig_name = format!("{name}.sig");
    let sig = if let Some(row) = sig_rows.first() {
        aifina_render::art93_scan_normalizer::validate_filename(&sig_name)?;
        File::from_bytes(sig_name, hex::decode(text(row, "cms")?).map_err(invalid)?)
    } else {
        File::from_base64(
            sig_name,
            ext["signature"]
                .as_str()
                .ok_or_else(|| invalid("missing stored detached signature"))?,
        )?
    };
    let files = [file, sig];
    let entries = files.each_ref().map(|f| {
        let sha = f.sha();
        json!({"filename":f.filename,"blobRef":format!("vault://sha256/{sha}"),"sha256":sha})
    });
    let manifest = json!({"documentId":doc,"retentionRule":s.retention_rule,"retainUntil":end,"artifacts":entries});
    let raw = jcs(&manifest)?;
    let hash = manifest_blake3(raw.as_bytes())?;
    let until = end.map(|v| v.to_string()).unwrap_or_default();
    let rule = manifest["retentionRule"].as_str().ok_or_else(missing)?;
    db.execute("INSERT INTO doc_archive_manifest(org_id,id,document_id,retention_rule,retain_until,manifest_jcs,manifest_blake3) VALUES($1,$2,$2,$3,NULLIF($4,''),$5,$6)",vec![org.into(),doc.into(),rule.into(),until.into(),raw.into(),Param::Bytes(hash.to_vec())]).await?;
    let (mode, expiry) = hold(end)?;
    for (i, f) in files.iter().enumerate() {
        let id = new_id("art")?;
        let sha = f.sha();
        let blob = format!("vault://sha256/{sha}");
        let payload = if pg {
            Param::Bytes(f.bytes.clone())
        } else {
            hex::encode(&f.bytes).into()
        };
        let sql = "INSERT INTO custody_blob(org_id,blob_ref,sha256_hex,content_type,size_bytes,payload_bytes,hold_mode,retain_until_epoch_secs,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,CURRENT_TIMESTAMP) ON CONFLICT(org_id,blob_ref) DO UPDATE SET hold_mode=CASE WHEN custody_blob.hold_mode='LEGAL_HOLD' THEN 'LEGAL_HOLD' ELSE excluded.hold_mode END, retain_until_epoch_secs=CASE WHEN custody_blob.retain_until_epoch_secs>excluded.retain_until_epoch_secs THEN custody_blob.retain_until_epoch_secs ELSE excluded.retain_until_epoch_secs END WHERE custody_blob.payload_bytes=excluded.payload_bytes";
        if db
            .execute(
                sql,
                vec![
                    org.into(),
                    blob.clone().into(),
                    sha.into(),
                    (if i == 0 {
                        "application/xml"
                    } else {
                        "application/pkcs7-signature"
                    })
                    .into(),
                    i64::try_from(f.bytes.len()).map_err(invalid)?.into(),
                    payload,
                    mode.into(),
                    expiry.into(),
                ],
            )
            .await?
            != 1
        {
            return Err(invalid("custody digest collision"));
        }
        db.execute("INSERT INTO doc_archive_artifact(org_id,id,manifest_id,blob_ref,filename,artifact_sha256) VALUES($1,$2,$3,$4,$5,$6)",vec![org.into(),id.clone().into(),doc.into(),blob.into(),f.filename.as_str().into(),Param::Bytes(f.digest.to_vec())]).await?;
        if i == 0
            && let Some(s) = sig_rows.first()
        {
            restamp::schedule(db, ctx, &id, text(s, "id")?, &files[1].bytes, now).await?;
        }
    }
    protect_subjects(db, ctx, doc, s.retention_rule, end, now).await?;
    jcs(&json!({"aggregateId":doc,"manifestBlake3":hex::encode(hash)}))
}

fn hold(end: Option<BusinessDate>) -> Result<(&'static str, i64), ProblemDetails> {
    match end {
        Some(day) => Ok((
            "WORM_RETENTION",
            day.to_utc_midnight_ms().map_err(invalid)? / 1000 + 86_399,
        )),
        None => Ok(("LEGAL_HOLD", i64::MAX)),
    }
}

fn conflict() -> ProblemDetails {
    ProblemDetails::from_code("aifina.archive.hold_conflict", "archive hold changed")
        .with_status(409)
}

// Keep the original classification, signed JCS and artifact identities intact.
// A shared blob can already carry a stronger hold from a different document.
async fn extend(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &str,
    expected: BusinessDate,
    end: Option<BusinessDate>,
    raw: &str,
) -> Result<[u8; 32], ProblemDetails> {
    let hash = manifest_blake3(raw.as_bytes())?;
    let sealed: Value = serde_json::from_str(raw).map_err(invalid)?;
    let entries = sealed["artifacts"].as_array().ok_or_else(missing)?;
    let org = ctx.org_id.as_str();
    if db
        .execute(
            "UPDATE doc_archive_manifest SET retain_until=$4
         WHERE org_id=$1 AND id=$2 AND document_id=$2 AND retain_until=$3 AND manifest_blake3=$5",
            vec![
                org.into(),
                doc.into(),
                expected.to_string().into(),
                Param::OptText(end.map(|d| d.to_string())),
                Param::Bytes(hash.to_vec()),
            ],
        )
        .await?
        != 1
    {
        return Err(conflict());
    }
    let (mode, expiry) = hold(end)?;
    let refs = db
        .rows(
            "SELECT filename,blob_ref FROM doc_archive_artifact
         WHERE org_id=$1 AND manifest_id=$2 ORDER BY blob_ref",
            args(ctx, doc),
        )
        .await?;
    if refs.is_empty() || refs.len() != entries.len() {
        return Err(missing());
    }
    for row in refs {
        let filename = text(&row, "filename")?;
        let reference = text(&row, "blob_ref")?;
        let digest = reference
            .strip_prefix("vault://sha256/")
            .ok_or_else(missing)?;
        if !entries
            .iter()
            .any(|e| e["filename"] == filename && e["sha256"] == digest)
        {
            return Err(conflict());
        }
        if db.execute(
            "UPDATE custody_blob SET
               hold_mode=CASE WHEN hold_mode='LEGAL_HOLD' THEN hold_mode ELSE $3 END,
               retain_until_epoch_secs=CASE WHEN retain_until_epoch_secs>$4 THEN retain_until_epoch_secs ELSE $4 END
             WHERE org_id=$1 AND blob_ref=$2 AND sha256_hex=$5",
            vec![
                org.into(), reference.into(), mode.into(), expiry.into(), digest.into(),
            ],
        ).await? != 1 {
            return Err(missing());
        }
    }
    Ok(hash)
}

async fn protect_subjects(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &str,
    rule: RetentionRule,
    end: Option<BusinessDate>,
    now: i64,
) -> Result<(), ProblemDetails> {
    let subjects=db.rows("SELECT p.pii_subject_id AS subject FROM doc_header h JOIN party_party p ON p.org_id=h.org_id AND p.id=h.party_id WHERE h.org_id=$1 AND h.id=$2 AND p.pii_subject_id IS NOT NULL UNION SELECT v.subject_id FROM doc_edo_envelope e JOIN doc_ukep_signature s ON s.org_id=e.org_id AND s.envelope_id=e.id JOIN hr_pii_vault v ON v.org_id=s.org_id AND v.id=s.signer_vault_id WHERE e.org_id=$1 AND e.document_id=$2",args(ctx,doc)).await?;
    for r in subjects {
        let subject = text(&r, "subject")?;
        let org = ctx.org_id.as_str();
        let updated = if let Some(day) = end {
            db.execute("UPDATE pii_vault_subject SET effective_retain_until=CASE WHEN effective_retain_until IS NULL OR effective_retain_until<$3 THEN $3 ELSE effective_retain_until END WHERE org_id=$1 AND id=$2 AND vault_status<>'CRYPTO_SHREDDED' AND pending_destruction_slot IS DISTINCT FROM 'ALL_SUBJECT_KEYS'",vec![org.into(),subject.into(),day.to_string().into()]).await?
        } else {
            let (basis, years) = match rule {
                RetentionRule::Fa5yPostExit => ("FIXED_ASSET_5Y_POST_EXIT", 5_i64),
                RetentionRule::LossCarry15y => ("NK283_LOSS_CARRYFORWARD", 15),
                _ => ("TAX_AUDIT_ART89_93_HOLD", 5),
            };
            db.execute("INSERT INTO pii_vault_retention_hold(org_id,id,subject_id,hold_basis,hold_ref_id,retain_years_after_release,opened_at) VALUES($1,$2,$3,$6,$4,$7,$5)",vec![org.into(),new_id("hld")?.into(),subject.into(),doc.into(),now.into(),basis.into(),years.into()]).await?;
            db.execute("UPDATE pii_vault_subject SET active_fz402_hold=TRUE WHERE org_id=$1 AND id=$2 AND vault_status<>'CRYPTO_SHREDDED' AND pending_destruction_slot IS DISTINCT FROM 'ALL_SUBJECT_KEYS'",args(ctx,subject)).await?
        };
        if updated != 1 {
            return Err(invalid("archived subject already shredded or missing"));
        }
    }
    Ok(())
}
/// Mutate inside the backend's admitted transaction.
pub async fn command(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    body: &str,
    now: i64,
    pg: bool,
) -> Result<String, ProblemDetails> {
    verify_org(db, ctx).await?;
    match key {
        SEAL => {
            seal(
                db,
                ctx,
                serde_json::from_str(body).map_err(invalid)?,
                now,
                pg,
            )
            .await
        }
        PACKAGE => package::build(db, ctx, body, now, pg).await,
        restamp::DRAIN => restamp::drain(db, ctx, now, pg).await,
        _ => Err(invalid("unknown archive command")),
    }
}
