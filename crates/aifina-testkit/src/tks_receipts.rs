//! Frozen signed-return inputs and independent recovery expectations for both writers.
use crate::{
    tks_history::{self, ORG},
    vat_scenario::fixtures,
};
use aifina_core::{OrgId, ProblemDetails, canonicalize_jcs_string};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

/// Deterministic identity so receipts and storage bytes have a fixed oracle.
pub const ID: &str = "tax_01J00000000000000000000731";
/// The instant of the original claim, in milliseconds.
pub const CLAIM_AT: i64 = 1_796_000_000_250;
/// Local recording is deliberately later than operator acceptance.
pub const ACK_AT: i64 = 1_796_000_083_123;
/// Exact original operator response, including the seconds precision.
pub const PDO: &str = r#"{"acceptedAtEpochSeconds":1796000001,"docflowId":"flow-731","operatorName":"ASTRAL_PLATFORM","submissionId":"tax_01J00000000000000000000731"}"#;
/// SHA-256 of the fixed operator wire response.
pub const CUSTODY: &str =
    "vault://sha256/d045f9fda69a01d8364042621c2c8903cebca0cdca79faa760dff9ab9cb983ab";
const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="return" type="xs:string"/></xs:schema>"#;
const XSD_HASH: &str = "40cbf7c7bdcb8b7beebca26dfae853fac06c2341cb9424e283d36ec94ae69458";

/// Only global catalog rows need bootstrap privileges. Everything else uses tenant admission.
pub fn filing(pg: bool) -> Result<(String, String), String> {
    let source = fixtures::seed_p41_tax_event_history_sql(pg);
    let insert = |table: &str| {
        source
            .lines()
            .find(|line| line.starts_with(&format!("INSERT INTO {table}(")))
            .ok_or_else(|| format!("missing fixture for {table}"))
    };
    let globals = [insert("tax_jurisdiction")?, insert("regc_package")?].join("\n");
    let pack = canonicalize_jcs_string(&json!({
        "accounts":{},"rules":[],"presets":[],"coverage":{},
        "forms":{"KND1151001":{"procedure":"compile","version":"1","schema":"return.xsd","controls":{}}},
        "schemas":{"return.xsd":XSD}
    })).map_err(|e|e.to_string())?;
    let install = insert("tax_pack_install")?.replace("'{}','{}',", &format!("'{{}}','{pack}',"));
    let [_, snapshot] = tks_history::seed(ORG);
    let snapshot = snapshot.replace("FILED_LOCKED", "READY_FOR_SIGN").replace(
        &format!("'[]','1','{}'", "1".repeat(64)),
        &format!("'[]','1','{XSD_HASH}'"),
    );
    let bytes = if pg {
        "decode('3c72657475726e2f3e','hex')"
    } else {
        "X'3c72657475726e2f3e'"
    };
    let file = format!(
        "INSERT INTO tax_return_file(id,org_id,snapshot_id,encoding,content_sha256,payload)
        VALUES ('tax_01J0000000000000000000041F','{ORG}','tax_01J0000000000000000000041M','binary',
        '2ebb711355fd55d5f562bec0f0b26ff02f953e5ea646c74421bd28e4f5743003',{bytes});"
    );
    Ok((
        globals,
        format!(
            "{install}\n{}\n{}\n{snapshot};\n{file}",
            insert("tax_regime")?,
            insert("tax_filing_unit")?
        ),
    ))
}

/// Existing detached CMS over the exact nine bytes of the test return.
pub fn signature() -> String {
    STANDARD.encode(include_bytes!(
        "../../aifina-client-bridge/tests/fixtures/tax_return_signature.der"
    ))
}

/// Expected immutable bytes from Inspect and the winning Claim.
pub fn signed() -> String {
    format!(
        r#"{{"artifactSha256":"2ebb711355fd55d5f562bec0f0b26ff02f953e5ea646c74421bd28e4f5743003","attemptKey":"approved-return-731","authorityCode":"7701","formKnd":"1151001","mchd":null,"returnId":"tax_01J0000000000000000000041M","signatureB64":"{}","submissionId":"tax_01J00000000000000000000731","xmlB64":"PHJldHVybi8+"}}"#,
        signature()
    )
}

/// Ordered, org-scoped durable evidence, including the absence of stray receipts.
pub fn evidence(delivered: bool) -> [(String, Vec<String>); 3] {
    let (state, status, pdos) = if delivered {
        (
            "flow-731/DELIVERED_OPERATOR/1796000001000".to_owned(),
            "SENT",
            vec![format!(
                r#"SENT/1796000083123/1796000083123/{{"custodyRef":"{CUSTODY}","pdo":{PDO}}}"#
            )],
        )
    } else {
        (format!("{ID}/SENT/1796000000250"), "PENDING", vec![])
    };
    let scope = format!(
        "org_id='{ORG}' AND EXISTS (SELECT 1 FROM core_organization WHERE id='{ORG}' AND tenant_account_id='ten_01J00000000000000000000001')"
    );
    [
        (
            format!(
                "SELECT id||'/'||submission_id||'/'||operator_name||'/'||operator_docflow_id||'/'||state||'/'||updated_at_ms FROM ru_tks_docflow WHERE {scope} ORDER BY id"
            ),
            vec![format!("{ID}/{ID}/ASTRAL_PLATFORM/{state}")],
        ),
        (
            format!(
                "SELECT event_id||'/'||status||'/'||payload_jcs FROM sys_outbox WHERE {scope} AND topic='ru.tks.signed_container' ORDER BY event_id"
            ),
            vec![format!("{ID}/{status}/{}", signed())],
        ),
        (
            format!(
                "SELECT status||'/'||occurred_at_ms||'/'||created_at_ms||'/'||payload_jcs FROM sys_outbox WHERE {scope} AND topic='ru.tks.pdo' ORDER BY event_id"
            ),
            pdos,
        ),
    ]
}

/// One original operator. The journal lives beyond all database handles.
#[derive(Default)]
pub struct ReceiptJournal {
    sends: AtomicUsize,
    lookups: AtomicUsize,
}

impl ReceiptJournal {
    /// Includes unsuccessful lookups. A repeated send is always a failure.
    pub fn counts(&self) -> (usize, usize) {
        (self.sends.load(SeqCst), self.lookups.load(SeqCst))
    }
}
impl EgressPort for ReceiptJournal {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(req.org_id.as_str(), ORG);
            assert_eq!(req.connector_key, "ASTRAL_PLATFORM");
            assert_eq!(req.headers["Idempotency-Key"], ID);
            assert_eq!(req.body_bytes.as_deref(), Some(signed().as_bytes()));
            assert_eq!(self.sends.fetch_add(1, SeqCst), 0, "second external send");
            Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "response lost after acceptance",
            )
            .with_status(503))
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!((org.as_str(), key), (ORG, ID));
            self.lookups.fetch_add(1, SeqCst);
            Ok((self.sends.load(SeqCst) == 1).then(|| EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: PDO.as_bytes().to_vec(),
            }))
        })
    }
}
