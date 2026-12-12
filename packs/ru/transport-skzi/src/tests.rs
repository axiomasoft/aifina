//! Unit tests for `aifina-pack-ru-transport-skzi`: MChD attachment, UKEP DocumentSigningPort /
//! SignatureUpgradePort, CPRR MandateVerifierPort, and 3-driver Host Crypto/TLS Bridge over OsSandboxRunner.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_core::{
    ActorId, OrgId, PrefixedUlid, ProblemDetails, SessionId, canonicalize_jcs_bytes,
};
use aifina_parser_sandbox::{
    OsSandboxBackend, OsSandboxPolicy, OsSandboxRunner, SandboxRunOutcome, WorkerRequest,
    WorkerResponse, verify_os_sandbox_policy,
};
use aifina_ports::{
    BoxFuture, CadesLevel, CmsMetadata, CmsSignature, CryptoProvider, DocumentSigningPort,
    EgressPort, EgressRequest, EgressResponse, HumanActorProof, MandateVerificationRequest,
    MandateVerifierPort, SIGNING_INTENT_MAX_TTL_SECONDS, SignRequest, SignatureUpgradePort,
    SignatureUpgradeRequest, SigningBridgeTransport, SigningDisplayMetadata, SigningIntentEnvelope,
    TaxAgency, VerificationReport, XsdValidationReport, XsdValidator,
};
use serde_json::json;

use crate::{
    CprrGatewayConfig, CprrMandateClient, EnrolledSigner, GostTlsProxyConfig,
    HostBridgeDriverConfig, HostBridgeDriverKind, HostCryptoBridge, HostCryptoBridgeRequest,
    LocalWsRelayConfig, MchdFormat, Pkcs11DriverConfig, SkziRuntimeConfig, UkepSigningRuntime,
};

mod authority;

struct StubCrypto;
impl CryptoProvider for StubCrypto {
    fn sign_detached(
        &self,
        req: SignRequest,
        _proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        Ok(CmsSignature {
            der_bytes: req.payload_digest_streebog256.to_vec(),
            detached: true,
            level: req.target_level,
        })
    }
    fn verify_detached(
        &self,
        payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        Ok(VerificationReport {
            // This fixture signs the Streebog digest. Require the exact input on verification.
            valid: sig.detached && sig.der_bytes == aifina_crypto_gost::streebog_256(payload),
            cades_level: sig.level,
            status_code: 0,
            trusted_tsp_gen_time_ms: Some(1_750_000_000_000),
            min_tsa_cert_not_after_ms: Some(1_900_000_000_000),
            signer_inn: "7707083893".to_owned(),
            signer_snils: Some("112-233-445 95".to_owned()),
            cert_serial_hex: "010203".to_owned(),
            skzi_product: "CryptoPro CSP 5.0 R3".to_owned(),
            skzi_version: "5.0.13000".to_owned(),
        })
    }
    fn enhance_cades(
        &self,
        sig: &CmsSignature,
        target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        let mut der = sig.der_bytes.clone();
        der.extend_from_slice(b"-enhanced");
        Ok(CmsSignature {
            der_bytes: der,
            detached: true,
            level: target,
        })
    }
    fn inspect_cms_metadata(&self, _sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        Ok(CmsMetadata {
            signer_thumbprint: "aabbcc".to_owned(),
            signature_value_digest: "deadbeef".to_owned(),
            digest_oid: "1.2.643.7.1.1.2.2".to_owned(),
            content_digest_hex: "00".repeat(32),
            has_signing_cert_v2: true,
            has_cades_xlt1_attrs_21_to_25: true,
            t_sig_ms: Some(1_750_000_005_000),
            has_ocsp_response: true,
            has_ats_hash_index_v3: false,
            archive_timestamp_v3_count: 0,
            tsa_cert_not_after_ms: vec![1_900_000_000_000],
            archive_gen_times_ms: Vec::new(),
            signer_inn: Some("7707083893".to_owned()),
            signer_snils: None,
            cert_serial_hex: "010203".to_owned(),
        })
    }
}

struct StubSandboxRunner;
impl OsSandboxRunner for StubSandboxRunner {
    fn backend(&self) -> OsSandboxBackend {
        OsSandboxBackend::host_default()
    }
    fn verify_policy(&self, policy: &OsSandboxPolicy) -> Result<(), ProblemDetails> {
        verify_os_sandbox_policy(policy)
    }
    fn run_isolated(
        &self,
        policy: &OsSandboxPolicy,
        request: &WorkerRequest,
        body: &[u8],
    ) -> Result<SandboxRunOutcome, ProblemDetails> {
        self.verify_policy(policy)?;
        let kind = match request {
            WorkerRequest::Extension { kind, .. } => kind.clone(),
            _ => "unexpected".to_owned(),
        };
        Ok(SandboxRunOutcome {
            response: Some(WorkerResponse {
                ok: true,
                problem_code: None,
                detail: None,
                payload: json!({ "executedKind": kind }),
            }),
            response_body: body.to_vec(),
            exit_code: Some(0),
            terminating_signal: None,
            watchdog_killed: false,
            stderr_capped: String::new(),
            child_pid: None,
        })
    }
}

struct MockCprrEgress {
    status: &'static str,
}
impl EgressPort for MockCprrEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body: serde_json::Value = serde_json::from_slice(
                req.body_bytes.as_deref().unwrap_or(b"{}"),
            )
            .map_err(|e| ProblemDetails::from_code("aifina.test.bad_json", e.to_string()))?;
            let ev = json!({
                "mchdGuid": body["mchdGuid"],
                "principalInn": body["principalInn"],
                "representativeInn": body["representativeInn"],
                "status": self.status,
                "requestId": body["requestId"],
                "receivedAtMs": 1_750_000_000_000_i64,
                "revocationEffectiveAtMs": if self.status == "REVOKED" { json!(1_749_000_000_000_i64) } else { serde_json::Value::Null },
                "amountLimit": serde_json::Value::Null
            });
            let jcs = canonicalize_jcs_bytes(&ev)
                .map_err(|e| ProblemDetails::from_code("aifina.test.jcs", e.to_string()))?;
            Ok(EgressResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body_bytes: jcs,
            })
        })
    }
}

struct OkXsd;
impl XsdValidator for OkXsd {
    fn validate(
        &self,
        _xml: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: true,
            schema_id: schema_id.to_owned(),
            engine: "test-ok".to_owned(),
            elapsed_ms: 0,
            violations: Vec::new(),
        })
    }
}

fn sample_intent(now: i64) -> Result<SigningIntentEnvelope, Box<dyn std::error::Error>> {
    Ok(SigningIntentEnvelope {
        intent_id: PrefixedUlid::parse("sig_01J00000000000000000000001")?,
        org_id: OrgId::parse("org_01J00000000000000000000001")?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        canonical_payload_jcs: r#"{"doc":"upd-503"}"#.to_owned(),
        payload_sha256_hex: "dc1a82c6cb10ec87ec6fbf193d7e2e7a702b23a5582c0d65839384ca4927b94a"
            .into(),
        metadata: SigningDisplayMetadata {
            document_id: PrefixedUlid::parse("doc_01J00000000000000000000001")?,
            document_type: "upd_5_03".to_owned(),
            title: "UPD #1".to_owned(),
            counterparty_label: None,
            summary_fields: BTreeMap::new(),
        },
        issued_at_epoch_seconds: now,
        ttl_seconds: SIGNING_INTENT_MAX_TTL_SECONDS,
        transport: SigningBridgeTransport::LoopbackHttpFallback,
        sas_code: "4829".to_owned(),
        server_key_id: "srv-key-1".to_owned(),
        server_ed25519_sig_base64: "c2ln".to_owned(),
    })
}

#[test]
fn mchd_envelope_validates_agency_format_and_guid() -> Result<(), Box<dyn std::error::Error>> {
    let guid = "12345678-1234-4123-8123-1234567890ab";
    let att = MchdFormat::Emchd003.attachment(TaxAgency::Fns, guid, b"<M/>".to_vec(), vec![1])?;
    assert_eq!(att.format_version, "EMCHD_1_003");
    assert!(
        MchdFormat::Sfr20
            .attachment(TaxAgency::Fns, guid, b"<M/>".to_vec(), vec![1])
            .is_err()
    );
    assert!(
        MchdFormat::Fns503
            .attachment(TaxAgency::Fns, "bad-guid", b"<M/>".to_vec(), vec![1])
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn ukep_runtime_implements_document_signing_and_xlt1_upgrade()
-> Result<(), Box<dyn std::error::Error>> {
    let now = 1_750_000_000_i64;
    let org_id = OrgId::parse("org_01J00000000000000000000001")?;
    let actor_id = ActorId::parse("usr_01J00000000000000000000001")?;
    let cfg = SkziRuntimeConfig {
        signers: vec![EnrolledSigner {
            org_id: org_id.clone(),
            actor_id: actor_id.clone(),
            subject_cn: "Ivanov I.I.".to_owned(),
            principal_inn: "7707083893".to_owned(),
            cert_thumbprint: "aabbcc".to_owned(),
            algorithm_oid: "1.2.643.7.1.1.1.1".to_owned(),
            valid_from_epoch_seconds: now - 3600,
            valid_to_epoch_seconds: now + 3600,
            vault_id: PrefixedUlid::parse("vlt_01J00000000000000000000001")?,
            requires_mandate: false,
        }],
        default_tsa_url: Some("https://tsa.example.ru".to_owned()),
        initial_cades_level: CadesLevel::CadesBes,
    };
    let runtime = UkepSigningRuntime::new(cfg, Arc::new(StubCrypto), Arc::new(move || now));

    let certs = runtime.list_certificates(&org_id).await?;
    assert_eq!(certs.len(), 1);
    assert_eq!(certs[0].thumbprint_hex, "aabbcc");

    let intent = sample_intent(now)?;
    let proof = HumanActorProof {
        actor_user_id: actor_id,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        proof_token: "mfa-valid".to_owned(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 120,
    };

    let bes = runtime
        .sign_intent(&intent, "aabbcc", "4829", &proof)
        .await?;
    assert!(bes.signature.detached);
    assert_eq!(bes.signature.level, CadesLevel::CadesBes);

    let upgraded = runtime
        .upgrade_bes_to_xlt1(&SignatureUpgradeRequest {
            intent_id: intent.intent_id,
            original_payload_sha256_hex: intent.payload_sha256_hex,
            bes_signature: bes.signature,
            target_level: CadesLevel::CadesXLongType1,
            tsa_url: None,
        })
        .await?;
    assert_eq!(
        upgraded.upgraded_signature.level,
        CadesLevel::CadesXLongType1
    );
    assert!(upgraded.ocsp_embedded);
    assert_eq!(upgraded.trusted_tsp_gen_time_ms, 1_750_000_005_000);
    Ok(())
}

#[tokio::test]
async fn cprr_mandate_verifier_port_reports_revoked_mandate_verdict()
-> Result<(), Box<dyn std::error::Error>> {
    let client = CprrMandateClient::new(
        CprrGatewayConfig {
            cprr_url: "https://cprr.nalog.gov.ru/api/v1/check".to_owned(),
            cprr_tls_pin_sha256: "c".repeat(64),
            schema_id: "EMCHD_1_003".to_owned(),
        },
        Arc::new(MockCprrEgress { status: "REVOKED" }),
        Arc::new(OkXsd),
        Arc::new(StubCrypto),
    )?;
    let verdict = client
        .verify_mandate(&MandateVerificationRequest {
            org_id: OrgId::parse("org_01J00000000000000000000001")?,
            mandate_id: "12345678-1234-4123-8123-1234567890ab".to_owned(),
            mandate_payload_bytes: b"<EMCHD/>".to_vec(),
            mandate_signature_bytes: vec![0x30, 0x06],
            signer_tax_id: "770708389301".to_owned(),
            principal_tax_id: "7707083893".to_owned(),
            required_authority_codes: vec!["FNS_01".to_owned()],
            evaluated_at_epoch_seconds: 1_750_000_000,
        })
        .await?;
    assert!(!verdict.valid);
    assert!(verdict.revoked);
    assert_eq!(verdict.evidence_sha256_hex.len(), 64);
    Ok(())
}

#[test]
fn three_driver_host_crypto_bridge_enforces_sandbox_and_loopback_invariants()
-> Result<(), Box<dyn std::error::Error>> {
    let runner: Arc<dyn OsSandboxRunner> = Arc::new(StubSandboxRunner);
    let policy = OsSandboxPolicy::default();
    let now = 1_750_000_000_i64;

    // 1. PKCS#11 driver
    let pkcs11 = HostCryptoBridge::from_config(
        Arc::clone(&runner),
        policy.clone(),
        HostBridgeDriverConfig::Pkcs11(Pkcs11DriverConfig {
            module_path: PathBuf::from("/usr/lib/librtpkcs11ecp.so"),
            slot_id: 0,
            require_interactive_pin: true,
        }),
    )?;
    assert_eq!(pkcs11.driver_kind(), HostBridgeDriverKind::Pkcs11);
    let r1 = pkcs11.execute(&HostCryptoBridgeRequest {
        action: "list_slots".to_owned(),
        signing_intent: None,
        confirmed_sas: None,
        now_epoch_seconds: now,
        body_bytes: vec![1, 2],
    })?;
    assert!(r1.ok);
    assert!(r1.metadata_jcs.contains("host_crypto.pkcs11"));

    // 2. GOST TLS Proxy driver (rejects non-loopback)
    assert!(
        HostCryptoBridge::from_config(
            Arc::clone(&runner),
            policy.clone(),
            HostBridgeDriverConfig::GostTlsProxy(GostTlsProxyConfig {
                listen_addr: "0.0.0.0:9443".to_owned(),
                allowed_upstream_hosts: vec!["sbi.sberbank.ru".to_owned()],
                upstream_tls_pin_sha256: "d".repeat(64),
                engine_dir: PathBuf::from("/opt/cprocsp"),
            }),
        )
        .is_err()
    );
    let proxy = HostCryptoBridge::from_config(
        Arc::clone(&runner),
        policy.clone(),
        HostBridgeDriverConfig::GostTlsProxy(GostTlsProxyConfig {
            listen_addr: "127.0.0.1:9443".to_owned(),
            allowed_upstream_hosts: vec!["sbi.sberbank.ru".to_owned()],
            upstream_tls_pin_sha256: "d".repeat(64),
            engine_dir: PathBuf::from("/opt/cprocsp"),
        }),
    )?;
    let r2 = proxy.execute(&HostCryptoBridgeRequest {
        action: "proxy_request".to_owned(),
        signing_intent: None,
        confirmed_sas: None,
        now_epoch_seconds: now,
        body_bytes: Vec::new(),
    })?;
    assert_eq!(r2.driver, HostBridgeDriverKind::GostTlsProxy);

    // 3. Local WS Relay driver enforces 127.0.0.1 + WYSIWYS 4-digit SAS
    let relay = HostCryptoBridge::from_config(
        Arc::clone(&runner),
        policy.clone(),
        HostBridgeDriverConfig::LocalWsRelay(LocalWsRelayConfig {
            relay_uri: "ws://127.0.0.1:41901/sign".to_owned(),
            require_wysiwys_sas: true,
            allowed_origins: vec!["https://app.axioma.local".to_owned()],
        }),
    )?;
    let intent = sample_intent(now)?;
    assert!(
        relay
            .execute(&HostCryptoBridgeRequest {
                action: "relay_intent".to_owned(),
                signing_intent: Some(intent.clone()),
                confirmed_sas: Some("0000".to_owned()),
                now_epoch_seconds: now + 5,
                body_bytes: Vec::new(),
            })
            .is_err()
    );
    let r3 = relay.execute(&HostCryptoBridgeRequest {
        action: "relay_intent".to_owned(),
        signing_intent: Some(intent),
        confirmed_sas: Some("4829".to_owned()),
        now_epoch_seconds: now + 5,
        body_bytes: vec![9],
    })?;
    assert_eq!(r3.driver, HostBridgeDriverKind::LocalWsRelay);
    assert_eq!(r3.output_bytes, vec![9]);

    // Weakened Linux sandbox policy must fail closed
    let weakened = OsSandboxPolicy {
        backend: OsSandboxBackend::LinuxBwrapLandlockSeccomp,
        require_seccomp_bpf: false,
        ..OsSandboxPolicy::default()
    };
    assert!(
        HostCryptoBridge::from_config(
            runner,
            weakened,
            HostBridgeDriverConfig::Pkcs11(Pkcs11DriverConfig {
                module_path: PathBuf::from("/usr/lib/librtpkcs11ecp.so"),
                slot_id: 0,
                require_interactive_pin: true,
            }),
        )
        .is_err()
    );
    Ok(())
}
