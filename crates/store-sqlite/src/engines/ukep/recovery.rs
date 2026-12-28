//! Reverify the persisted signature without reissuing a signing challenge or calling a signer.
use super::*;
use aifina_ports::{CadesLevel, CmsSignature, CryptoProvider, QueryRequest, SemanticQuery};

pub(super) const WORK: &str = "edo.signature.enhancement_source";
// The native reader runs on a blocking thread without the caller's task locals.
// Authenticate this internal request so a display query cannot export raw CMS.
fn permit(ctx: &TenantCtx, args: &Value) -> Result<blake3::Hash, ProblemDetails> {
    static KEY: std::sync::OnceLock<Result<[u8; 32], getrandom::Error>> =
        std::sync::OnceLock::new();
    let key = KEY
        .get_or_init(|| {
            let mut key = [0; 32];
            getrandom::fill(&mut key)?;
            Ok(key)
        })
        .as_ref()
        .map_err(|_| unavailable())?;
    let request = jcs(&(
        WORK,
        &ctx.tenant_id,
        &ctx.org_id,
        &ctx.actor_id,
        &ctx.session_id,
        &ctx.correlation_id,
        args,
    ))?;
    Ok(blake3::keyed_hash(key, request.as_bytes()))
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Work {
    id: DocumentId,
    queue: String,
    due: i64,
    challenge: String,
    inspection: String,
    vault: String,
    digest: String,
    bes: String,
}

async fn load(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    env: &DocumentId,
    id: DocumentId,
    now: i64,
) -> Result<Option<Work>, ProblemDetails> {
    let rows=db.query_rows("SELECT q.id AS queue,q.next_attempt_at_ms,q.state,s.challenge_id,s.inspection_jcs,
        s.signer_vault_id,s.payload_streebog256,s.cms_der,s.cades_level
        FROM local_cades_enhance_queue q JOIN doc_ukep_signature s ON s.org_id=q.org_id AND s.id=q.signature_id
        WHERE q.org_id=$1 AND q.signature_id=$2 AND s.envelope_id=$3 AND s.actor_id=$4 AND q.next_attempt_at_ms<=$5",
        vec![ctx.org_id.as_str().into(),id.as_str().into(),env.as_str().into(),ctx.actor_id.as_str().into(),now.into()]).await?;
    let row = rows.first().ok_or_else(conflict)?;
    match (row.text("state")?, row.text("cades_level")?) {
        ("DONE", "CADES_X_LONG_TYPE1" | "CADES_E_A") => return Ok(None),
        ("PENDING", "CADES_BES") => {}
        _ => return Err(conflict()),
    }
    Ok(Some(Work {
        id,
        queue: row.s("queue")?,
        due: row.i("next_attempt_at_ms")?,
        challenge: row.s("challenge_id")?,
        inspection: row.s("inspection_jcs")?,
        vault: row.s("signer_vault_id")?,
        digest: hex::encode(row.blob("payload_streebog256")?),
        bes: STANDARD.encode(row.blob("cms_der")?),
    }))
}

pub(super) async fn read(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let mac = filters["permit"]
        .as_str()
        .and_then(|s| blake3::Hash::from_hex(s).ok())
        .ok_or_else(denied)?;
    let filters = &filters["args"];
    if permit(ctx, filters)? != mac {
        return Err(denied());
    }
    let env: DocumentId = serde_json::from_value(filters["envelopeId"].clone()).map_err(invalid)?;
    if let Some(id) = filters["challengeId"].as_str() {
        let rows=db.rows("SELECT id FROM doc_ukep_signature WHERE org_id=$1 AND envelope_id=$2 AND actor_id=$3 AND challenge_id=$4",
            vec![ctx.org_id.as_str().into(),env.as_str().into(),ctx.actor_id.as_str().into(),id.into()]).await?;
        return Ok(json!(!rows.is_empty()));
    }
    let id = serde_json::from_value(filters["signatureId"].clone()).map_err(invalid)?;
    serde_json::to_value(load(db, ctx, &env, id, now).await?).map_err(invalid)
}

pub(super) async fn consumed(
    q: &dyn SemanticQuery,
    ctx: &TenantCtx,
    env: &DocumentId,
    c: &OneTimeSignChallenge,
) -> Result<bool, ProblemDetails> {
    fetch(
        q,
        ctx,
        json!({"envelopeId":env,"challengeId":c.challenge_id}),
    )
    .await
}

pub(super) async fn select(
    q: &dyn SemanticQuery,
    ctx: &TenantCtx,
    env: &DocumentId,
    id: &DocumentId,
) -> Result<Option<Work>, ProblemDetails> {
    fetch(q, ctx, json!({"envelopeId":env,"signatureId":id})).await
}

async fn fetch<T: serde::de::DeserializeOwned>(
    q: &dyn SemanticQuery,
    ctx: &TenantCtx,
    filters: Value,
) -> Result<T, ProblemDetails> {
    let mac = permit(ctx, &filters)?;
    let page = q
        .execute(
            ctx,
            QueryRequest {
                view_key: WORK.into(),
                filters: json!({"args":filters,"permit":mac.to_hex().as_str()}),
                cursor: None,
                limit: 1,
            },
        )
        .await?;
    serde_json::from_value(page.data).map_err(invalid)
}

impl Work {
    pub(super) fn enhance(
        &self,
        signer: &runtime::Signer,
        payload: &[u8],
        crypto: &dyn CryptoProvider,
        binding: Option<&str>,
    ) -> Result<(CmsSignature, i64), ProblemDetails> {
        let inspection: Value = serde_json::from_str(&self.inspection).map_err(invalid)?;
        let digest = aifina_crypto_gost::streebog_256(payload);
        // Pre-challenge installations retained the vault and principal in inspection only.
        if inspection
            .get("signerBinding")
            .is_some_and(|v| v.as_str() != binding)
            || self.digest != hex::encode(digest)
            || self.vault != signer.vault_id.as_str()
            || inspection["principalInn"] != signer.principal_inn
            || inspection["requiresMandate"] != signer.requires_mandate
            || inspection["profile"] != "CADES_BES"
        {
            return Err(conflict());
        }
        let bes = CmsSignature {
            level: CadesLevel::CadesBes,
            detached: true,
            der_bytes: STANDARD.decode(&self.bes).map_err(invalid)?,
        };
        let verified = crypto.verify_detached(payload, &bes)?;
        let original = crypto.inspect_cms_metadata(&bes)?;
        let expected = match original.digest_oid.as_str() {
            "1.2.643.7.1.1.2.2" => self.digest.clone(),
            "1.2.643.7.1.1.2.3" => hex::encode(aifina_crypto_gost::streebog_512(payload)),
            _ => return Err(denied()),
        };
        if !verified.valid
            || verified.status_code != 0
            || verified.cades_level != bes.level
            || original.detected_level() != bes.level
            || !original.has_signing_cert_v2
            || original.content_digest_hex != expected
            || original.signature_value_digest.is_empty()
            || !original
                .signer_thumbprint
                .eq_ignore_ascii_case(&signer.cert_thumbprint)
        {
            return Err(denied());
        }
        let target = CadesLevel::CadesXLongType1;
        let cms = crypto.enhance_cades(&bes, target)?;
        let report = crypto.verify_detached(payload, &cms)?;
        let meta = crypto.inspect_cms_metadata(&cms)?;
        if !cms.detached
            || cms.level != target
            || cms.der_bytes.is_empty()
            || !report.valid
            || report.status_code != 0
            || report.cades_level != target
            || meta.detected_level() != target
            || !meta.has_signing_cert_v2
            || meta.t_sig_ms != report.trusted_tsp_gen_time_ms
            || meta.signer_thumbprint != original.signer_thumbprint
            || meta.signature_value_digest != original.signature_value_digest
            || meta.content_digest_hex != expected
            || meta.digest_oid != original.digest_oid
        {
            return Err(ProblemDetails::from_code(
                "aifina.crypto.cades_enhancement_incomplete",
                "incomplete detached evidence",
            )
            .with_status(422));
        }
        Ok((cms, meta.t_sig_ms.ok_or_else(denied)?))
    }

    pub(super) async fn complete(
        &self,
        db: &mut impl TaxStorePort,
        p: &Prepared,
        now: i64,
        cms: &[u8],
        time: i64,
        inspection: &str,
    ) -> Result<(), ProblemDetails> {
        if load(db, &p.ctx, &p.envelope_id, self.id.clone(), now)
            .await?
            .as_ref()
            != Some(self)
        {
            return Err(conflict());
        }
        let mandate = p
            .mandate
            .as_ref()
            .and_then(RegistryCheck::id)
            .unwrap_or_default();
        let org = p.ctx.org_id.as_str();
        let n=db.execute("UPDATE doc_ukep_signature SET cms_der=$3,t_sig_ms=$4,cades_level='CADES_X_LONG_TYPE1',mchd_id=NULLIF($5,''),inspection_jcs=$6
            WHERE org_id=$1 AND id=$2 AND cades_level='CADES_BES' AND cms_der=$7 AND payload_streebog256=$8
            AND actor_id=$9 AND envelope_id=$10 AND signer_vault_id=$11 AND inspection_jcs=$12 AND challenge_id=$13",
            vec![org.into(),self.id.as_str().into(),cms.to_vec().into(),time.into(),mandate.into(),inspection.into(),
            STANDARD.decode(&self.bes).map_err(invalid)?.into(),hex::decode(&self.digest).map_err(invalid)?.into(),
            p.ctx.actor_id.as_str().into(),p.envelope_id.as_str().into(),self.vault.as_str().into(),self.inspection.as_str().into(),self.challenge.as_str().into()]).await?;
        if n != 1 {
            return Err(conflict());
        }
        let updated=db.execute("UPDATE local_cades_enhance_queue SET state='DONE' WHERE org_id=$1 AND id=$2 AND signature_id=$3 AND state='PENDING' AND next_attempt_at_ms=$4",
            vec![org.into(),self.queue.as_str().into(),self.id.as_str().into(),self.due.into()]).await?;
        if updated != 1 {
            return Err(conflict());
        }
        Ok(())
    }
}
