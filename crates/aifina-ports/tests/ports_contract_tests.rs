//! Layer 0 port contract & zero-runtime-dependency verification (`aifina-ports`, P1.5 §4).

use std::path::PathBuf;

use aifina_core::{ActorId, PrefixedUlid, ProblemDetails, SessionId};
use aifina_ports::{
    BankConnectorPort, BoxFuture, CadesLevel, CmsMetadata, CmsSignature, CommandBus,
    CommandEnvelope, CommandReceipt, CryptoProvider, DocumentRenderPort, EdoProviderPort,
    EgressPort, EntitlementPort, FileCustodyPort, GostSignerPort, HumanActorProof, OcrPort,
    OutboxPort, ParsedTabularSheet, QueryPage, QueryRequest, SandboxQuota, SemanticQuery,
    SignRequest, TabularInputFormat, TabularParserPort, TaxSubmissionPort, UiSchemaProvider,
    VerificationReport, XsdValidationReport, XsdValidator,
};

#[test]
fn test_aifina_ports_zero_runtime_deps() -> Result<(), String> {
    let manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let cargo_toml = std::fs::read_to_string(&manifest_path).map_err(|e| e.to_string())?;
    for banned in [
        "axum",
        "sqlx",
        "rusqlite",
        "tokio",
        "futures",
        "async-trait",
        "chrono",
        "wasmtime",
        "duckdb",
    ] {
        assert!(
            !cargo_toml.contains(banned),
            "aifina-ports Cargo.toml MUST NOT depend on `{banned}`"
        );
    }
    Ok(())
}

#[test]
fn human_actor_proof_enforces_300s_hard_cap_and_non_empty_token() -> Result<(), String> {
    let actor = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session = SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;

    // Even if caller requests max_age_seconds = 999_999, HARD_MAX_AGE_SECONDS (300) clamps it!
    let proof = HumanActorProof {
        actor_user_id: actor,
        session_id: session,
        proof_token: "webauthn.assertion.v1".to_owned(),
        issued_at_epoch_seconds: 1_775_000_000,
        max_age_seconds: 999_999,
    };
    assert!(proof.is_valid_at(1_775_000_000));
    assert!(proof.is_valid_at(1_775_000_300));
    assert!(!proof.is_valid_at(1_775_000_301)); // 301s -> expired despite caller asking 999_999!
    assert!(!proof.is_valid_at(1_774_999_999)); // clock skew / future issued_at rejected!

    let mut empty_token = proof;
    empty_token.proof_token = "   ".to_owned();
    assert!(!empty_token.is_valid_at(1_775_000_000));
    Ok(())
}

struct MockPorts;

impl CommandBus for MockPorts {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a aifina_core::TenantCtx,
        _envelope: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async {
            Ok(CommandReceipt {
                cmd_receipt_id: aifina_core::CommandReceiptId::generate(),
                status_code: 200,
                data: serde_json::json!({}),
                idempotency_replayed: false,
            })
        })
    }
}

impl SemanticQuery for MockPorts {
    fn execute<'a>(
        &'a self,
        _ctx: &'a aifina_core::TenantCtx,
        _request: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async {
            Ok(QueryPage {
                data: serde_json::json!([]),
                next_cursor: None,
            })
        })
    }
}

impl CryptoProvider for MockPorts {
    fn sign_detached(
        &self,
        _req: SignRequest,
        proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        if !proof.is_valid_at(proof.issued_at_epoch_seconds) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "invalid proof",
            ));
        }
        Ok(CmsSignature {
            der_bytes: vec![0x30, 0x00],
            detached: true,
            level: CadesLevel::CadesXLongType1,
        })
    }

    fn verify_detached(
        &self,
        _payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        Ok(VerificationReport {
            valid: sig.detached,
            cades_level: sig.level,
            status_code: 0,
            trusted_tsp_gen_time_ms: Some(1_775_000_000_000),
            min_tsa_cert_not_after_ms: None,
            signer_inn: "7707083893".to_owned(),
            signer_snils: None,
            cert_serial_hex: "01".to_owned(),
            skzi_product: "CryptoPro CSP".to_owned(),
            skzi_version: "5.0 R3".to_owned(),
        })
    }

    fn enhance_cades(
        &self,
        sig: &CmsSignature,
        target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        Ok(CmsSignature {
            der_bytes: sig.der_bytes.clone(),
            detached: sig.detached,
            level: target,
        })
    }

    fn inspect_cms_metadata(&self, _sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        Ok(CmsMetadata {
            signer_thumbprint: String::new(),
            signature_value_digest: String::new(),
            digest_oid: "1.2.643.7.1.1.2.2".to_owned(),
            content_digest_hex: "00".to_owned(),
            has_signing_cert_v2: true,
            has_cades_xlt1_attrs_21_to_25: true,
            t_sig_ms: None,
            has_ocsp_response: false,
            has_ats_hash_index_v3: false,
            archive_timestamp_v3_count: 0,
            tsa_cert_not_after_ms: Vec::new(),
            archive_gen_times_ms: Vec::new(),
            signer_inn: None,
            signer_snils: None,
            cert_serial_hex: "01".to_owned(),
        })
    }
}

impl XsdValidator for MockPorts {
    fn validate(
        &self,
        _xml_bytes: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: true,
            schema_id: schema_id.to_owned(),
            engine: "mock".to_owned(),
            elapsed_ms: 0,
            violations: Vec::new(),
        })
    }
}

impl TabularParserPort for MockPorts {
    fn parse_sandboxed(
        &self,
        _format: TabularInputFormat,
        _bytes: &[u8],
        _quota: &SandboxQuota,
    ) -> Result<Vec<ParsedTabularSheet>, ProblemDetails> {
        Ok(Vec::new())
    }
}

/// Compile-time check that all 10 domain/infra ports + CQRS traits are object-safe (`dyn Trait`).
#[allow(dead_code, clippy::too_many_arguments)]
fn assert_all_ports_object_safe(
    _p1: &dyn GostSignerPort,
    _p2: &dyn TaxSubmissionPort,
    _p3: &dyn EdoProviderPort,
    _p4: &dyn BankConnectorPort,
    _p5: &dyn FileCustodyPort,
    _p6: &dyn DocumentRenderPort,
    _p7: &dyn TabularParserPort,
    _p8: &dyn OcrPort,
    _p9: &dyn EntitlementPort,
    _p10: &dyn EgressPort,
    _cqrs_cmd: &dyn CommandBus,
    _cqrs_qry: &dyn SemanticQuery,
    _ui: &dyn UiSchemaProvider,
    _outbox: &dyn OutboxPort,
) {
}

#[test]
fn mock_crypto_and_xsd_ports_execute_cleanly() -> Result<(), String> {
    let mock = MockPorts;
    let proof = HumanActorProof {
        actor_user_id: ActorId::parse("usr_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        session_id: SessionId::parse("ses_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        proof_token: "ok".to_owned(),
        issued_at_epoch_seconds: 1_775_000_000,
        max_age_seconds: 60,
    };
    let sig = mock
        .sign_detached(
            SignRequest {
                doc_id: PrefixedUlid::parse("doc_01J00000000000000000000001")
                    .map_err(|e| e.to_string())?,
                payload_digest_streebog256: [0u8; 32],
                cert_thumbprint_sha1: "aa".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &proof,
        )
        .map_err(|e| e.detail)?;
    assert!(sig.detached);
    let rep = mock.verify_detached(b"doc", &sig).map_err(|e| e.detail)?;
    assert!(rep.valid);
    let xsd = mock.validate(b"<a/>", "SCHEMA_1").map_err(|e| e.detail)?;
    assert!(xsd.valid);
    let _dyn_cmd: &dyn CommandBus = &mock;
    let _dyn_qry: &dyn SemanticQuery = &mock;
    let _dyn_tab: &dyn TabularParserPort = &mock;
    Ok(())
}
