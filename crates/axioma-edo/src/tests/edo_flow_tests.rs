//! End-to-end unit tests for `OfflineZipPlugin` and WYSIWYS split-signature orchestration.

use std::collections::BTreeMap;

use aifina_authz::human_actor_proof::TrustedMfaEvidence;
use aifina_core::PrefixedUlid;
use aifina_ports::{
    CadesLevel, CustodyBlobRef, HumanActorProof, SigningBridgeTransport, SigningDisplayMetadata,
};
use ed25519_dalek::SigningKey;

use super::{
    MemCustody, MockChallengeTx, NoopEgress, NoopXsd, StubSigner, StubUpgrader, sample_ctx,
};
use crate::*;

#[tokio::test]
async fn offline_zip_send_and_pull_roundtrip_replicates_to_custody()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let ctx = sample_ctx()?;
    let mailbox = Mailbox {
        operator_code: OperatorCode::parse("OFFLINE_ZIP")?,
        box_id: MailboxId::parse("box-airgap-01")?,
    };
    let config = MailboxConfig {
        org_id: ctx.org_id.clone(),
        mailbox: mailbox.clone(),
        endpoint: String::new(),
        tls_pin_sha256: String::new(),
        initial_cursor: r#""""#.to_owned(),
        spool_dir: Some(tmp.path().to_path_buf()),
    };
    let custody = MemCustody::new();
    let egress = NoopEgress;
    let xsd = NoopXsd;
    let cutoff = DefaultStandardReceiptCutoff;
    let plugin = OfflineZipPlugin;
    let now = jiff::Timestamp::from_second(1_750_000_000)?;
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "signed-mfa-token".to_owned(),
        issued_at_epoch_seconds: 1_750_000_000,
        max_age_seconds: 120,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "webauthn_passkey".to_owned(),
        verified: true,
        issued_at_epoch_seconds: 1_750_000_000,
        payment_scope: None,
        bound_operation: Some(application::sync_worker::SIGN_DISPATCH_ABILITY.to_owned()),
        bound_amount_minor: None,
        bound_account: None,
    };
    let worker = EdoSyncWorker {
        ctx: &ctx,
        egress: &egress,
        custody: &custody,
        validator: &xsd,
        config: &config,
        plugin: &plugin,
        cutoff_policy: &cutoff,
        now,
        mfa_evidence: Some(&evidence),
    };
    let cmd_id = PrefixedUlid::parse("cmd_01J00000000000000000000002")?;
    let receipt = worker
        .send_signed_document(
            &cmd_id,
            &proof,
            &OutboundDocumentPackage {
                sender_box_id: mailbox.box_id.clone(),
                counterparty_participant_id: "part-airgap-02".to_owned(),
                document_format_code: "generic_invoice_v1".to_owned(),
                payload_bytes: b"<Invoice/>".to_vec(),
                detached_signature_bytes: vec![0x30, 0x06],
                metadata_jcs: None,
            },
        )
        .await?;
    assert_eq!(receipt.message_id, cmd_id.as_str());

    let box_hex = hex::encode(mailbox.box_id.as_str().as_bytes());
    let root = tmp.path().join(ctx.org_id.as_str()).join(box_hex);
    std::fs::create_dir_all(root.join("in"))?;
    std::fs::rename(
        root.join("out").join(format!("{cmd_id}.zip")),
        root.join("in").join(format!("{cmd_id}.zip")),
    )?;

    let batch = plugin
        .pull_events(
            &worker.transport_ctx(),
            &mailbox.box_id,
            &EdoCursor {
                cursor_token: r#""""#.to_owned(),
                overlap_window_seconds: 0,
            },
            10,
        )
        .await?;
    assert_eq!(batch.envelopes.len(), 1);
    assert!(!batch.has_more);
    assert_eq!(batch.envelopes[0].state, EnvelopeState::InReceivedRaw);
    assert_eq!(batch.envelopes[0].custody_refs.len(), 1);
    assert!(
        batch.envelopes[0].custody_refs[0]
            .0
            .starts_with("vault://sha256/")
    );
    Ok(())
}

#[tokio::test]
async fn wysiwys_split_signature_orchestrator_enforces_sas_ttl_upgrade_and_single_use()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = sample_ctx()?;
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let orchestrator = SigningChallengeOrchestrator::new("srv-ed25519-01", key)?;
    let mut tx = MockChallengeTx::default();
    let custody = MemCustody::new();
    let signer = StubSigner;
    let upgrader = StubUpgrader;

    let env_id = PrefixedUlid::parse("env_01J00000000000000000000001")?;
    let payload_ref = CustodyBlobRef("vault://sha256/abc".to_owned());
    let now_sec = 1_750_000_000_i64;

    let (chl_id, intent) = orchestrator
        .prepare_intent(
            &mut tx,
            &ctx,
            PrepareIntentInput {
                envelope_id: &env_id,
                payload_ref: &payload_ref,
                payload_bytes: b"<Doc>100</Doc>",
                canonical_payload_jcs: r#"{"total":{"currency":"USD","minor":"10000"}}"#.to_owned(),
                metadata: SigningDisplayMetadata {
                    document_id: PrefixedUlid::parse("doc_01J00000000000000000000001")?,
                    document_type: "commercial_invoice".to_owned(),
                    title: "Invoice #42".to_owned(),
                    counterparty_label: Some("Northwind".to_owned()),
                    summary_fields: BTreeMap::from([("total".to_owned(), "100.00 USD".to_owned())]),
                },
                transport: SigningBridgeTransport::LoopbackHttpFallback,
                ttl_seconds: 120,
                now_epoch_seconds: now_sec,
            },
        )
        .await?;
    SigningChallengeOrchestrator::verify_server_signature(&orchestrator.verifying_key(), &intent)?;

    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "mfa-ok".to_owned(),
        issued_at_epoch_seconds: now_sec,
        max_age_seconds: 120,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "webauthn_passkey".to_owned(),
        verified: true,
        issued_at_epoch_seconds: now_sec,
        payment_scope: None,
        bound_operation: None,
        bound_amount_minor: None,
        bound_account: None,
    };

    let bad_sas = if intent.sas_code == "0000" {
        "9999"
    } else {
        "0000"
    };
    let err = orchestrator
        .complete_split_signature(
            &mut tx,
            &ctx,
            &signer,
            Some(&upgrader),
            &custody,
            CompleteSplitSignatureInput {
                intent: &intent,
                cert_thumbprint: "aabbcc",
                sas_confirmed: bad_sas,
                human_proof: &proof,
                mfa_evidence: &evidence,
                tsa_url: None,
                allow_offline_bes: false,
                now_epoch_seconds: now_sec + 10,
            },
        )
        .await;
    assert!(err.is_err());

    let outcome = orchestrator
        .complete_split_signature(
            &mut tx,
            &ctx,
            &signer,
            Some(&upgrader),
            &custody,
            CompleteSplitSignatureInput {
                intent: &intent,
                cert_thumbprint: "aabbcc",
                sas_confirmed: &intent.sas_code,
                human_proof: &proof,
                mfa_evidence: &evidence,
                tsa_url: None,
                allow_offline_bes: false,
                now_epoch_seconds: now_sec + 10,
            },
        )
        .await?;
    assert_eq!(outcome.challenge_id, chl_id);
    assert_eq!(outcome.achieved_level, CadesLevel::CadesXLongType1);
    assert!(outcome.ocsp_embedded);
    assert_eq!(outcome.trusted_tsp_gen_time_ms, Some(1_700_000_010_000));

    let replay = orchestrator
        .complete_split_signature(
            &mut tx,
            &ctx,
            &signer,
            Some(&upgrader),
            &custody,
            CompleteSplitSignatureInput {
                intent: &intent,
                cert_thumbprint: "aabbcc",
                sas_confirmed: &intent.sas_code,
                human_proof: &proof,
                mfa_evidence: &evidence,
                tsa_url: None,
                allow_offline_bes: false,
                now_epoch_seconds: now_sec + 11,
            },
        )
        .await;
    assert_eq!(replay.err().map(|e| e.status), Some(409));
    Ok(())
}
