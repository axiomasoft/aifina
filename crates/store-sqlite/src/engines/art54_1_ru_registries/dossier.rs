//! Build the signed evidence outside the database writer, then return a publishable result.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use aifina_core::{PrefixedUlid, canonicalize_jcs_string};
use aifina_ports::{
    CustodyBlobRef, CustodyHoldMode, DocumentRenderPort, StatutoryFormTemplate,
    StatutoryPdfRenderRequest,
};
use serde::Serialize;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Economic context of the requested counterparty check.
pub struct Deal {
    /// Counterparty under examination.
    pub party_id: PartyId,
    /// Economic date.
    pub as_of: BusinessDate,
    /// Transaction amount.
    pub amount: Money,
    /// Whether this payment precedes delivery.
    pub prepayment: bool,
}
/// Produced only after immutable write, integrity verification and legal hold.
#[derive(Serialize, Deserialize)]
pub struct Completed {
    /// Unique check identity.
    pub id: PrefixedUlid,
    /// Original request.
    pub deal: Deal,
    /// Last day when the assessment may be relied upon.
    pub fresh_through: BusinessDate,
    /// Assessed classification.
    pub disposition: RadarDisposition,
    /// Assessed score.
    pub score: u8,
    /// Held archive reference.
    pub dossier_ref: CustodyBlobRef,
}
/// Collect, assess, render and seal one check, with no open caller transaction.
pub async fn prepare(
    registry: &Registry<'_>,
    signer: &SigningKey,
    org: &OrgId,
    deal: Deal,
    key: &str,
    today: BusinessDate,
) -> Result<Completed, ProblemDetails> {
    let manifest = registry.fetch(org, &deal.party_id, deal.as_of).await?;
    let decision = manifest.assess(&DealContext {
        org: org.clone(),
        party: deal.party_id.clone(),
        as_of: deal.as_of,
        amount: deal.amount,
        large_deal_threshold: registry.config.threshold,
        prepayment: deal.prepayment,
    });
    let extract = match &manifest.status {
        Evidence::Observed { extract, .. } => extract,
        Evidence::Unavailable => return Err(unavailable()),
    };
    let raw = registry
        .custody
        .get_blob_stream(org, &CustodyBlobRef(extract.source_ref.clone()), None, None)
        .await?;
    if <[u8; 32]>::from(Sha256::digest(&raw)) != extract.sha256 {
        return Err(unavailable());
    }
    let id = PrefixedUlid::generate("chk").map_err(invalid)?;
    let signed=canonicalize_jcs_bytes(&serde_json::json!({"manifest":manifest,"request":deal,"requestKey":key,"id":id,"disposition":decision.disposition,"score":decision.score,"reasons":decision.reasons})).map_err(invalid)?;
    let sig = signer.sign(&signed);
    signer
        .verifying_key()
        .verify_strict(&signed, &sig)
        .map_err(invalid)?;
    let xml = format!(
        "<dossier><manifest encoding=\"base64\">{}</manifest><signature algorithm=\"Ed25519\" key=\"{}\">{}</signature><extract encoding=\"base64\">{}</extract></dossier>",
        STANDARD.encode(&signed),
        hex::encode(signer.verifying_key().as_bytes()),
        STANDARD.encode(sig.to_bytes()),
        STANDARD.encode(raw)
    );
    let payload = serde_json::json!({"operationId":id,"party":deal.party_id,"org":org,"date":deal.as_of,"score":decision.score,"disposition":decision.disposition,"digest":hex::encode(Sha256::digest(&signed))});
    let pdf = aifina_render::port_adapter::TypstDocumentRenderAdapter::new()
        .with_template_source(
            StatutoryFormTemplate::DueDiligenceDossier,
            include_str!("../../../../../packs/ru/assets/typst/art54_1_due_diligence_dossier.typ"),
        )
        .render_statutory_pdf(&StatutoryPdfRenderRequest {
            org_id: org.clone(),
            template: StatutoryFormTemplate::DueDiligenceDossier,
            canonical_payload_jcs: canonicalize_jcs_string(&payload).map_err(invalid)?,
            embedded_xml_bytes: Some(xml.into_bytes()),
            pdf_a3u_hybrid: true,
        })
        .await?;
    let stored = registry
        .custody
        .put_immutable_blob(org, &pdf.pdf_bytes, "application/pdf", id.as_str())
        .await?;
    let digest = hex::encode(Sha256::digest(&pdf.pdf_bytes));
    let verified = registry
        .custody
        .verify_custody_integrity(org, &stored.blob_ref)
        .await?;
    if stored.sha256_hex != digest
        || stored.blob_ref.0 != format!("vault://sha256/{digest}")
        || stored.size_bytes != pdf.pdf_bytes.len() as u64
        || !verified.intact
        || verified.blob_ref != stored.blob_ref
        || verified.actual_sha256_hex != digest
    {
        return Err(unavailable());
    }
    let day = today
        .max(deal.as_of)
        .inner()
        .checked_add(jiff::Span::new().years(5))
        .map_err(invalid)?;
    let until = BusinessDate::parse(&day.to_string())
        .map_err(invalid)?
        .to_utc_midnight_ms()
        .map_err(invalid)?
        / 1000
        + 86_399;
    let hold = registry
        .custody
        .apply_retention_hold(org, &stored.blob_ref, CustodyHoldMode::LegalHold, until)
        .await?;
    verify_hold(&hold, &stored.blob_ref, until)?;
    Ok(Completed {
        id,
        deal,
        fresh_through: extract.fresh_through,
        disposition: decision.disposition,
        score: decision.score,
        dossier_ref: stored.blob_ref,
    })
}

fn verify_hold(
    hold: &aifina_ports::CustodyHoldReceipt,
    expected: &CustodyBlobRef,
    until: i64,
) -> Result<(), ProblemDetails> {
    if !hold.locked_http_423
        || hold.blob_ref != *expected
        || hold.mode != CustodyHoldMode::LegalHold
        || hold.retain_until_epoch_seconds < until
    {
        return Err(unavailable());
    }
    Ok(())
}
#[test]
fn legal_evidence_rejects_unconfirmed_hold_before_publication() {
    let blob = CustodyBlobRef("vault://sha256/test".into());
    let mut hold = aifina_ports::CustodyHoldReceipt {
        blob_ref: blob.clone(),
        mode: CustodyHoldMode::LegalHold,
        retain_until_epoch_seconds: 500,
        locked_http_423: false,
    };
    assert!(verify_hold(&hold, &blob, 500).is_err());
    hold.locked_http_423 = true;
    assert!(verify_hold(&hold, &blob, 501).is_err());
}
