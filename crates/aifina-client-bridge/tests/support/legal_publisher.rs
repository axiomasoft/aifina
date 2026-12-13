//! Signed publisher fixture shared with the hosted restart contract.
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Write},
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
pub(super) struct Gateway {
    pub(super) calls: AtomicUsize,
    pub(super) pause: Option<tokio::sync::Barrier>,
}
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, std::result::Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            if self.calls.fetch_add(1, Ordering::Relaxed) == 0
                && let Some(pause) = &self.pause
            {
                pause.wait().await;
                pause.wait().await;
            }
            let request: Value =
                serde_json::from_slice(req.body_bytes.as_deref().unwrap_or_default())
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?;
            let d = json!({"org":request["org"],"party":request["party"],"observed_on":"2026-03-15","fresh_through":"2026-04-15","age_months":48,"staff":3,"changes":{},"risk":"Low","block":"None","status":{"terminated":false,"in_liquidation":false,"under_observation":false,"bankrupt":false,"disqualified":false,"invalid_id":false,"unreliable_particulars_days":0},"debt":{"minor":"0","currency":"RUB"},"bad_supplier":false});
            Ok(EgressResponse {
                status_code: if request["asOf"] == "2026-03-16" {
                    503
                } else {
                    200
                },
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&d)
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?,
            })
        })
    }
}
pub(super) const REGISTER:&str = "INSERT INTO regc_package
    (id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
    VALUES($1,1,'1','stable','global',2,$2,$3,'legal_evidence')";
pub(super) struct Package {
    pub(super) id: &'static str,
    pub(super) metadata: String,
    pub(super) hash: String,
    pub(super) payload: Value,
}
pub(super) fn packages() -> Result<[Package; 2], Box<dyn std::error::Error>> {
    Ok([
        archive("pkg_01J00000000000000000000001", "Clause 23")?,
        archive("pkg_01J00000000000000000000002", "Clause 24")?,
    ])
}
fn archive(id: &'static str, last: &str) -> Result<Package, Box<dyn std::error::Error>> {
    let sk = SigningKey::from_bytes(&[71; 32]);
    let key = hex::encode(sk.verifying_key().as_bytes());
    let norm = "norm_01J00000000000000000000001";
    let docs = [
        "doc_01J00000000000000000000001",
        "doc_01J00000000000000000000002",
    ];
    let periods = [
        json!({"valid_from":"2026-01-01","valid_to":"2026-03-01","published_at":"2026-01-01"}),
        json!({"valid_from":"2026-03-01","valid_to":null,"published_at":"2026-03-10"}),
    ];
    let ids = docs
        .each_ref()
        .map(|d| json!({"revision":d,"norm_id":norm}));
    let texts = ["Clause 17", last];
    let file = canonicalize_jcs_bytes(&json!({
        "revisions":([0,1].map(|i|json!({"revision":docs[i],"source_ref":"Gazette","signing_key_ref":key,"sha256":Sha256::digest(texts[i]).to_vec(),"period":periods[i],"text":texts[i]}))),
        "norms":([0,1].map(|i|json!({"key":ids[i],"period":periods[i],"start":0,"end":9,"verbatim":texts[i]}))),
        "headings":([0,1].map(|i|json!({"key":ids[i],"period":periods[i],"heading":"Rules"}))),
        "edges":[{"from":ids[0],"to":ids[1],"period":periods[1]}]}))?;
    let digest = hex::encode(Sha256::digest(&file));
    let manifest = canonicalize_jcs_bytes(
        &json!({"contentPackVersion":2,"files":[{"path":"legal.json","size_bytes":file.len(),"sha256":digest}]}),
    )?;
    let signature = sk.sign(&manifest).to_bytes();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("legal.json", file.as_slice()),
        ("manifest.jcs.json", &manifest),
        ("manifest.jcs.sig", &signature),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(bytes)?;
    }
    let bytes = zip.finish()?.into_inner();
    Ok(Package {
        id,
        metadata: aifina_core::canonicalize_jcs_string(
            &json!({"legalVerifyKeyHex":key,"legalEvidenceSha256":digest}),
        )?,
        hash: hex::encode(Sha256::digest(&bytes)),
        payload: json!({"archive_base64":STANDARD.encode(bytes)}),
    })
}

pub(super) fn configured_child(test: &str) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("config.json");
    std::fs::write(dir.path().join("signer"), [29; 32])?;
    std::fs::write(
        &path,
        canonicalize_jcs_bytes(
            &json!({"registry":{"uri":"https://registry.example/check","pin":"f".repeat(64),"threshold":{"minor":"100000","currency":"RUB"}},"gateway_config":"gateway","signing_key":"signer"}),
        )?,
    )?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg(test)
        .env("AIFINA_DILIGENCE_SMOKE_CHILD", "1")
        .env("AIFINA_DILIGENCE_CONFIG", path)
        .status()?;
    assert!(status.success());
    Ok(())
}
