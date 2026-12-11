//! Shared test doubles and context fixtures for `axioma-edo` unit tests.

mod edo_flow_tests;

use std::collections::BTreeMap;
use std::sync::Mutex;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BoxFuture, CadesLevel, CmsSignature, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt,
    CustodyIntegrityVerdict, CustodyPutReceipt, DetachedSignatureArtifact, DocumentSigningPort,
    DualDbSqlTx, EgressPort, EgressRequest, EgressResponse, FileCustodyPort, HumanActorProof,
    SignatureUpgradePort, SignatureUpgradeRequest, SignatureUpgradeResult,
    SigningCertificateDescriptor, SigningIntentEnvelope, SqlCell, SqlParam, SqlRow,
    XsdValidationReport, XsdValidator,
};
use sha2::{Digest, Sha256};

pub(super) struct MemCustody(Mutex<BTreeMap<String, Vec<u8>>>);
impl MemCustody {
    pub(super) fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }
}
impl FileCustodyPort for MemCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        _org_id: &'a OrgId,
        bytes: &'a [u8],
        _content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        Box::pin(async move {
            let hash = hex::encode(Sha256::digest(bytes));
            let key = format!("vault://sha256/{hash}");
            let mut guard = self
                .0
                .lock()
                .map_err(|_| ProblemDetails::from_code("axioma.internal", "lock poisoned"))?;
            let dup = guard.insert(key.clone(), bytes.to_vec()).is_some();
            Ok(CustodyPutReceipt {
                blob_ref: CustodyBlobRef(key),
                sha256_hex: hash,
                size_bytes: bytes.len() as u64,
                deduplicated: dup,
            })
        })
    }
    fn get_blob_stream<'a>(
        &'a self,
        _org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        _s: Option<u64>,
        _e: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            let guard = self
                .0
                .lock()
                .map_err(|_| ProblemDetails::from_code("axioma.internal", "lock poisoned"))?;
            guard.get(&blob_ref.0).cloned().ok_or_else(|| {
                ProblemDetails::from_code("axioma.custody.not_found", "blob absent")
                    .with_status(404)
            })
        })
    }
    fn apply_retention_hold<'a>(
        &'a self,
        _org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        Box::pin(async move {
            Ok(CustodyHoldReceipt {
                blob_ref: blob_ref.clone(),
                mode,
                retain_until_epoch_seconds,
                locked_http_423: true,
            })
        })
    }
    fn verify_custody_integrity<'a>(
        &'a self,
        _org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        Box::pin(async move {
            Ok(CustodyIntegrityVerdict {
                blob_ref: blob_ref.clone(),
                intact: true,
                expected_sha256_hex: String::new(),
                actual_sha256_hex: String::new(),
            })
        })
    }
    fn delete_blob<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async { Ok(()) })
    }
}

pub(super) struct NoopEgress;
impl EgressPort for NoopEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        _req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async {
            Err(
                ProblemDetails::from_code("axioma.egress.unused", "unexpected egress")
                    .with_status(500),
            )
        })
    }
}

pub(super) struct NoopXsd;
impl XsdValidator for NoopXsd {
    fn validate(
        &self,
        _xml: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: true,
            schema_id: schema_id.to_owned(),
            engine: "test-noop".to_owned(),
            elapsed_ms: 0,
            violations: Vec::new(),
        })
    }
}

pub(super) struct StubSigner;
impl DocumentSigningPort for StubSigner {
    fn list_certificates<'a>(
        &'a self,
        _org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<Vec<SigningCertificateDescriptor>, ProblemDetails>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn sign_intent<'a>(
        &'a self,
        intent: &'a SigningIntentEnvelope,
        cert_thumbprint: &'a str,
        sas_confirmed: &'a str,
        _proof: &'a HumanActorProof,
    ) -> BoxFuture<'a, Result<DetachedSignatureArtifact, ProblemDetails>> {
        Box::pin(async move {
            intent.verify_sas_confirmation(sas_confirmed)?;
            Ok(DetachedSignatureArtifact {
                intent_id: intent.intent_id.clone(),
                signature: CmsSignature {
                    der_bytes: vec![0x30, 0x82, 0x01, 0x0A],
                    detached: true,
                    level: CadesLevel::CadesBes,
                },
                signer_cert_thumbprint: cert_thumbprint.to_owned(),
                signed_at_epoch_seconds: intent.issued_at_epoch_seconds + 5,
            })
        })
    }
}

pub(super) struct StubUpgrader;
impl SignatureUpgradePort for StubUpgrader {
    fn upgrade_bes_to_xlt1<'a>(
        &'a self,
        request: &'a SignatureUpgradeRequest,
    ) -> BoxFuture<'a, Result<SignatureUpgradeResult, ProblemDetails>> {
        Box::pin(async move {
            let mut upgraded = request.bes_signature.clone();
            upgraded.level = CadesLevel::CadesXLongType1;
            upgraded.der_bytes.extend_from_slice(b"-xlt1");
            Ok(SignatureUpgradeResult {
                upgraded_signature: upgraded,
                trusted_tsp_gen_time_ms: 1_700_000_010_000,
                min_tsa_cert_not_after_ms: 1_900_000_000_000,
                ocsp_embedded: true,
            })
        })
    }
}

#[derive(Default)]
pub(super) struct MockChallengeTx {
    challenges: BTreeMap<String, (String, String)>,
}

impl DualDbSqlTx for MockChallengeTx {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        if sql.contains("FROM edo_sign_challenge")
            && let Some(SqlParam::Text(intent_id)) = args.get(1)
            && let Some((chl_id, state)) = self.challenges.get(intent_id)
            && state == "ISSUED"
        {
            let mut row = BTreeMap::new();
            row.insert("id".to_owned(), SqlCell::Text(chl_id.clone()));
            return Ok(vec![SqlRow(row)]);
        }
        Ok(Vec::new())
    }
    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        if sql.starts_with("INSERT INTO edo_sign_challenge") {
            if let (Some(SqlParam::Text(chl_id)), Some(SqlParam::Text(intent_id))) =
                (args.get(1), args.get(5))
            {
                self.challenges
                    .insert(intent_id.clone(), (chl_id.clone(), "ISSUED".to_owned()));
                return Ok(1);
            }
        } else if sql.starts_with("UPDATE edo_sign_challenge")
            && let (Some(SqlParam::Text(chl_id)), Some(SqlParam::Text(new_state))) =
                (args.get(1), args.get(2))
        {
            for (cid, st) in self.challenges.values_mut() {
                if cid == chl_id && st == "ISSUED" {
                    *st = new_state.clone();
                    return Ok(1);
                }
            }
            return Ok(0);
        }
        Ok(1)
    }
    async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

pub(super) fn sample_ctx() -> Result<TenantCtx, Box<dyn std::error::Error>> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
        org_id: OrgId::parse("org_01J00000000000000000000001")?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: "role_chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::parse("cmd_01J00000000000000000000001")?,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    })
}
