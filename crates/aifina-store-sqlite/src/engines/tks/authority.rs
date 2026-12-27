//! Declaration-specific controls. Certified verification and registry I/O run outside the writer.
use super::{invalid, submission_orchestrator::require_content_binding};
use crate::engines::ukep::{self, RegistryCheck, Runtime};
use aifina_core::{BusinessDate, ProblemDetails, TenantCtx};
use aifina_crypto_gost::{SkziCryptoProvider, SkziIdentity};
use aifina_ports::{CadesLevel, CmsSignature, CryptoProvider, FileCustodyPort, MchdAttachment};
use aifina_tax::ports::TaxStorePort;
use aifina_xml_xsd::encoding_1c::{DetectedEncoding, decode_fns_xml};
use base64::{Engine, engine::general_purpose::STANDARD};
use quick_xml::{Reader, events::Event};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub(super) fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "verified declaration authority required",
    )
    .with_status(403)
}

/// Check the recipient and wire constraints that the structural schema alone cannot enforce.
pub fn validate_vat_recipient(xml: &[u8], office: &str) -> Result<(String, bool), ProblemDetails> {
    let bad = || invalid("invalid declaration encoding, file identity, recipient or budget code");
    let text = decode_fns_xml(xml).map_err(|_| bad())?;
    if text.encoding != DetectedEncoding::Windows1251
        || office.len() != 4
        || !office.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    let mut reader = Reader::from_str(&text.decoded_utf8);
    let mut depth = 0_u32;
    let mut docs = 0;
    let mut roots = 0;
    let mut principal = None;
    let mut delegate = None;
    loop {
        let event = reader.read_event().map_err(|_| bad())?;
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let attr = |name: &str| {
                    let a = e
                        .try_get_attribute(name)
                        .map_err(|_| bad())?
                        .ok_or_else(bad)?;
                    String::from_utf8(a.value.into_owned()).map_err(|_| bad())
                };
                if depth == 0 {
                    roots += 1;
                    let file = attr("ИдФайл")?;
                    let parts: Vec<_> = file.split('_').collect();
                    if e.name().as_ref() != "Файл".as_bytes()
                        || attr("ВерсФорм")? != "5.12"
                        || !matches!(parts.as_slice(), ["NO","NDS",a,k,o,date,id]
                            if *a==office && *k==office && matches!(o.len(),12|19)
                            && o.bytes().all(|b|b.is_ascii_digit()) && date.len()==8
                            && date.bytes().all(|b|b.is_ascii_digit()) && !id.is_empty()
                            && id.bytes().all(|b|b.is_ascii_alphanumeric() || b==b'-'))
                    {
                        return Err(bad());
                    }
                }
                if depth == 1 && e.name().as_ref() == "Документ".as_bytes() {
                    docs += 1;
                    if attr("КодНО")? != office || attr("КНД")? != "1151001" {
                        return Err(bad());
                    }
                }
                if depth == 3
                    && matches!(e.name().as_ref(), name if name == "НПЮЛ".as_bytes() || name == "НПИП".as_bytes())
                {
                    let inn = attr(if e.name().as_ref() == "НПЮЛ".as_bytes() {
                        "ИННЮЛ"
                    } else {
                        "ИННФЛ"
                    })?;
                    if !matches!(inn.len(), 10 | 12)
                        || !inn.bytes().all(|b| b.is_ascii_digit())
                        || principal.replace(inn).is_some()
                    {
                        return Err(bad());
                    }
                }
                if depth == 2 && e.name().as_ref() == "Подписант".as_bytes() {
                    let role = attr("ПрПодп")?;
                    if !matches!(role.as_str(), "1" | "2")
                        || delegate.replace(role == "2").is_some()
                    {
                        return Err(bad());
                    }
                }
                for a in e.attributes() {
                    let a = a.map_err(|_| bad())?;
                    if a.key.as_ref().starts_with("КБК".as_bytes())
                        && (a.value.len() != 20 || !a.value.iter().all(u8::is_ascii_digit))
                    {
                        return Err(bad());
                    }
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => depth = depth.checked_sub(1).ok_or_else(bad)?,
            Event::DocType(_) => return Err(bad()),
            Event::Eof => break,
            _ => {}
        }
    }
    if depth != 0 || docs != 1 || roots != 1 {
        return Err(bad());
    }
    principal.zip(delegate).ok_or_else(bad)
}

fn provider(now: i64) -> Result<SkziCryptoProvider, ProblemDetails> {
    let mut crypto = SkziCryptoProvider::new(
        SkziIdentity {
            product: "CryptoPro CSP".into(),
            version: std::env::var("AIFINA_TKS_CSP_VERSION").map_err(|_| ukep::unavailable())?,
        },
        BusinessDate::from_utc_ms(now).map_err(invalid)?,
        now / 1000,
    );
    if let Ok(path) = std::env::var("AIFINA_TKS_LIBCADES") {
        crypto.libcades_path = path;
    }
    Ok(crypto)
}

pub(super) struct Verified {
    pub digest: [u8; 32],
    pub registry: Option<RegistryCheck>,
}

async fn certify(
    runtime: &Runtime,
    ctx: &TenantCtx,
    cas: &dyn FileCustodyPort,
    (xml, filer): (&[u8], Option<(String, bool)>),
    signature: Vec<u8>,
    mandate: Option<&MchdAttachment>,
    now: i64,
) -> Result<Verified, ProblemDetails> {
    let digest = require_content_binding(xml, &signature, "return signature mismatch")?;
    if let Some(m) = mandate {
        require_content_binding(
            &m.xml_bytes,
            &m.signature_bytes,
            "mandate signature mismatch",
        )?;
        if m.format_version != "EMCHD_1_003" {
            return Err(denied());
        }
    }
    let sig = CmsSignature {
        level: CadesLevel::CadesBes,
        detached: true,
        der_bytes: signature,
    };
    let registry = if let Some(crypto) = runtime.configured_provider() {
        runtime
            .declaration(ctx, (xml, filer), &sig, mandate, cas, crypto)
            .await?
    } else {
        runtime
            .declaration(ctx, (xml, filer), &sig, mandate, cas, &provider(now)?)
            .await?
    };
    Ok(Verified { digest, registry })
}

tokio::task_local! { static SIGNERS: Option<Arc<Runtime>>; }

/// Supply the deployment's enrolled signers for a post-commit relay run.
pub async fn with_signers<T>(runtime: Option<Arc<Runtime>>, action: impl Future<Output = T>) -> T {
    SIGNERS.scope(runtime, action).await
}

pub(super) fn signers() -> Option<Arc<Runtime>> {
    SIGNERS.try_with(Clone::clone).ok().flatten()
}

pub(super) async fn verify_send(
    ctx: &TenantCtx,
    id: &aifina_core::TaxId,
    cas: &dyn FileCustodyPort,
    raw: &str,
    now: i64,
) -> Result<Option<RegistryCheck>, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload {
        submission_id: aifina_core::TaxId,
        form_knd: String,
        authority_code: String,
        xml_b64: String,
        signature_b64: String,
        mchd: Option<MchdAttachment>,
        flow_kind: Option<String>,
    }
    let p: Payload = serde_json::from_str(raw).map_err(invalid)?;
    if &p.submission_id != id {
        return Err(denied());
    }
    let xml = STANDARD.decode(p.xml_b64).map_err(invalid)?;
    let signature = STANDARD.decode(p.signature_b64).map_err(invalid)?;
    if p.form_knd == "1184076" && p.flow_kind.as_deref() == Some("OUTBOUND_DOCNPNO_503") {
        let crypto = provider(now)?;
        let check = |bytes: &[u8], der_bytes| {
            let r = crypto.verify_detached(
                bytes,
                &CmsSignature {
                    der_bytes,
                    level: CadesLevel::CadesBes,
                    detached: true,
                },
            )?;
            (r.valid && r.status_code == 0)
                .then_some(())
                .ok_or_else(denied)
        };
        check(&xml, signature)?;
        if let Some(m) = p.mchd {
            check(&m.xml_bytes, m.signature_bytes)?;
        }
        return Ok(None);
    }
    let filer = (p.form_knd == "1151001")
        .then(|| validate_vat_recipient(&xml, &p.authority_code))
        .transpose()?;
    let runtime = signers().ok_or_else(ukep::unavailable)?;
    let verified = certify(
        &runtime,
        ctx,
        cas,
        (&xml, filer),
        signature,
        p.mchd.as_ref(),
        now,
    )
    .await?;
    if verified
        .registry
        .as_ref()
        .is_some_and(|r| !r.fresh_at(jiff::Timestamp::now().as_millisecond()))
    {
        return Err(denied());
    }
    Ok(verified.registry)
}

impl Verified {
    pub(super) async fn consume(
        &self,
        db: &mut impl aifina_tax::ports::TaxStorePort,
        ctx: &TenantCtx,
        digest: &[u8; 32],
        now: i64,
    ) -> Result<(), ProblemDetails> {
        if self.digest != *digest {
            return Err(denied());
        }
        if let Some(r) = &self.registry {
            if !r.fresh_at(now) {
                return Err(denied());
            }
            r.save(db, ctx, None, now).await?;
        }
        Ok(())
    }
}

impl super::approval::Approval {
    /// Load the immutable file through the read port and perform online checks before dispatch.
    pub async fn preflight(
        mut self,
        ctx: &TenantCtx,
        body: &serde_json::Value,
        reads: &dyn aifina_ports::SemanticQuery,
        cas: &dyn FileCustodyPort,
        runtime: Option<&Runtime>,
    ) -> Result<Self, ProblemDetails> {
        self.recheck(ctx, body)?;
        let req = super::submission_orchestrator::decode_request(body)?;
        let page = reads
            .execute(
                ctx,
                aifina_ports::QueryRequest {
                    view_key: "ru.tks.prepare".into(),
                    filters: serde_json::json!({"returnId":req.return_id}),
                    limit: 1,
                    cursor: None,
                },
            )
            .await?
            .data;
        if page["aggregateId"] != req.return_id.as_str() {
            return Err(denied());
        }
        if page["formKnd"] == "1184076" {
            return Ok(self);
        }
        let xml = STANDARD
            .decode(page["xmlB64"].as_str().ok_or_else(denied)?)
            .map_err(invalid)?;
        let signature = STANDARD.decode(req.signature_b64).map_err(invalid)?;
        let mandate = req.mchd.map(|m| m.validated()).transpose()?;
        // Previously prepared direct filings can be queued offline. They cannot leave
        // the relay until a configured provider verifies the enrolled signer.
        if runtime.is_none()
            && mandate.is_none()
            && page["formKnd"] == "1151001"
            && page["formVersion"].as_str().is_some_and(|v| v != "5.12")
        {
            return Ok(self);
        }
        let filer = (page["formKnd"] == "1151001")
            .then(|| validate_vat_recipient(&xml, &req.authority_code))
            .transpose()?;
        self.certified = Some(Arc::new(
            certify(
                runtime.ok_or_else(ukep::unavailable)?,
                ctx,
                cas,
                (&xml, filer),
                signature,
                mandate.as_ref(),
                jiff::Timestamp::now().as_millisecond(),
            )
            .await?,
        ));
        Ok(self)
    }
}

// Only the signing engine can attest scope and parent checks for this exact payload.
// Check the latest lookup before filtering status so a revocation cannot expose an older grant.
pub(super) async fn require_authority(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    digest: &[u8; 32],
    signature: &[u8],
    mandate: Option<&aifina_ports::MchdAttachment>,
    now: i64,
) -> Result<(), ProblemDetails> {
    use aifina_tax::ports::Param;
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
