//! Versioned detached evidence and tenant-scoped outbox consumption.
use super::*;
use aifina_crypto_gost::{SkziCryptoProvider, SkziIdentity, latest_tsa_window};
use aifina_docs::archive::worm_custody_service::restamp_archive;
use aifina_ports::{CadesLevel, CmsSignature};

/// Drain due archive work through the command bus.
pub const DRAIN: &str = "docs.archive.restamp_due";
const TOPIC: &str = "docs.archive.restamp";
const WINDOW: i64 = 90 * 86_400_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Work {
    artifact_id: String,
    signature_id: String,
}

pub(super) async fn schedule(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    artifact: &str,
    sig: &str,
    cms: &[u8],
    now: i64,
) -> Result<(), ProblemDetails> {
    let (_, expiry) = latest_tsa_window(cms)?;
    let due = expiry.saturating_sub(WINDOW);
    db.execute(
        "UPDATE doc_ukep_signature SET next_restamp_at_ms=$3 WHERE org_id=$1 AND id=$2",
        vec![ctx.org_id.as_str().into(), sig.into(), due.into()],
    )
    .await?;
    db.execute(
        INSERT_OUTBOX,
        vec![
            new_id("evt")?.into(),
            ctx.org_id.as_str().into(),
            TOPIC.into(),
            jcs(&json!({"artifactId":artifact,"signatureId":sig}))?.into(),
            "PENDING".into(),
            due.into(),
            now.into(),
        ],
    )
    .await?;
    Ok(())
}

pub(super) async fn drain(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    now: i64,
    pg: bool,
) -> Result<String, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "archive sweep requires organization-wide visibility",
        )
        .with_status(403));
    }
    let org = ctx.org_id.as_str();
    let lock = if pg { " FOR UPDATE SKIP LOCKED" } else { "" };
    let jobs=db.rows(&format!("SELECT event_id,payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic=$2 AND status='PENDING' AND occurred_at_ms<=$3 ORDER BY occurred_at_ms,event_id LIMIT 1{lock}"),vec![org.into(),TOPIC.into(),now.into()]).await?;
    let Some(job) = jobs.first() else {
        return jcs(&json!({"aggregateId":org,"processed":0}));
    };
    let work: Work = serde_json::from_str(text(job, "payload_jcs")?).map_err(invalid)?;
    let data = if pg {
        "encode(c.payload_bytes,'hex')"
    } else {
        "c.payload_bytes"
    };
    let signature = if pg {
        "encode(COALESCE(v.cms_der,s.cms_der),'hex')"
    } else {
        "hex(COALESCE(v.cms_der,s.cms_der))"
    };
    let sql = format!(
        "SELECT {data} AS original,{signature} AS cms,CAST(COALESCE(v.evidence_seq,0) AS TEXT) AS seq FROM doc_archive_artifact a JOIN custody_blob c ON c.org_id=a.org_id AND c.blob_ref=a.blob_ref JOIN doc_archive_manifest m ON m.org_id=a.org_id AND m.id=a.manifest_id JOIN doc_edo_envelope e ON e.org_id=m.org_id AND e.document_id=m.document_id JOIN doc_ukep_signature s ON s.org_id=e.org_id AND s.envelope_id=e.id LEFT JOIN doc_archive_evidence v ON v.org_id=s.org_id AND v.cades_signature_id=s.id AND v.artifact_id=a.id WHERE a.org_id=$1 AND a.id=$2 AND s.id=$3 ORDER BY v.evidence_seq DESC LIMIT 1"
    );
    let r = db
        .rows(
            &sql,
            vec![
                org.into(),
                work.artifact_id.as_str().into(),
                work.signature_id.as_str().into(),
            ],
        )
        .await?
        .pop()
        .ok_or_else(missing)?;
    let original = hex::decode(text(&r, "original")?).map_err(invalid)?;
    let prior = CmsSignature {
        detached: true,
        level: CadesLevel::CadesXLongType1,
        der_bytes: hex::decode(text(&r, "cms")?).map_err(invalid)?,
    };
    let (prev, expiry) = latest_tsa_window(&prior.der_bytes)?;
    let violation = || {
        ProblemDetails::from_code(
            "aifina.crypto.cades_a_restamp_window_violation",
            "archive timestamp is outside the previous TSA window",
        )
        .with_status(422)
    };
    if now >= expiry || now < expiry.saturating_sub(WINDOW) {
        return Err(violation());
    }
    let mut provider = SkziCryptoProvider::new(
        SkziIdentity {
            product: "CryptoPro CSP".into(),
            version: std::env::var("AIFINA_TKS_CSP_VERSION").map_err(invalid)?,
        },
        BusinessDate::from_utc_ms(now).map_err(invalid)?,
        now / 1000,
    );
    provider.tsa_url = Some(std::env::var("AIFINA_ARCHIVE_TSA_URL").map_err(invalid)?);
    if let Ok(path) = std::env::var("AIFINA_TKS_LIBCADES") {
        provider.libcades_path = path;
    }
    let next = restamp_archive(&provider, &original, &prior)?;
    let (stamp, new_expiry) = latest_tsa_window(&next.der_bytes)?;
    if stamp <= prev || stamp >= expiry || new_expiry <= now.saturating_add(WINDOW) {
        return Err(violation());
    }
    let version = text(&r, "seq")?
        .parse::<i64>()
        .map_err(invalid)?
        .checked_add(1)
        .ok_or_else(violation)?;
    db.execute("INSERT INTO doc_archive_evidence(org_id,id,artifact_id,cades_signature_id,evidence_seq,cms_der,restamped_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7)",vec![org.into(),new_id("evd")?.into(),work.artifact_id.as_str().into(),work.signature_id.as_str().into(),version.into(),Param::Bytes(next.der_bytes.clone()),stamp.into()]).await?;
    schedule(
        db,
        ctx,
        &work.artifact_id,
        &work.signature_id,
        &next.der_bytes,
        now,
    )
    .await?;
    db.execute(
        "UPDATE sys_outbox SET status='SENT' WHERE org_id=$1 AND event_id=$2 AND status='PENDING'",
        args(ctx, text(job, "event_id")?),
    )
    .await?;
    jcs(&json!({"aggregateId":work.signature_id,"processed":1,"version":version}))
}
