//! GOST digest and SKZI provider tests.
//! - Official GOST R 34.11-2012 (Streebog-256 M1 RFC 6986 §A.1 & Streebog-512) via RustCrypto
//! - FSB SKZI certification gate (CryptoPro CSP 4.0 & ViPNet CSP 4.4.8 blocked; 5.0 R3 & 4.5 allowed)
//! - `SkziCryptoProvider` fail-closed guards (`HumanActorProof` 300s TTL, 402-FZ detached-only, missing `libcades.so`)

#[path = "gost_cades_and_mchd_test/provider_ffi.rs"]
mod provider_ffi;

use aifina_core::{ActorId, BusinessDate, PrefixedUlid, SessionId};
use aifina_crypto_gost::{
    SkziCryptoProvider, SkziIdentity, check_skzi_fsb_gate, inspect_cms_der, streebog_256,
    streebog_512,
};
use aifina_ports::{CadesLevel, CmsSignature, CryptoProvider, HumanActorProof, SignRequest};

#[test]
fn streebog_256_m1_rfc6986_and_streebog_512_match_known_vectors() {
    let m1 = b"012345678901234567890123456789012345678901234567890123456789012";
    assert_eq!(
        hex::encode(streebog_256(m1)),
        "9d151eefd8590b89daa6ba6cb74af9275dd051026bb149a452fd84e5e57b5500"
    );
    let h512 = streebog_512(m1);
    assert_eq!(
        hex::encode(h512),
        "1b54d01a4af5b9d5cc3d86d68d285462b19abc2475222f35c085122be4ba1ffa\
         00ad30f8767b3a82384c6574f024c311e2a481332b08ef7f41797891c1646f48"
    );
}

#[test]
fn fsb_skzi_gate_blocks_csp_40_and_vipnet_448_after_cutoff() -> Result<(), String> {
    let before_cutoff = BusinessDate::parse("2026-12-27").map_err(|e| e.to_string())?;
    let on_cutoff = BusinessDate::parse("2026-12-28").map_err(|e| e.to_string())?;

    // CryptoPro CSP 4.0 -> hard blocked unconditionally (422 aifina.crypto.expired_skzi)
    let csp40 = SkziIdentity {
        product: "CryptoPro CSP".to_owned(),
        version: "4.0.9963".to_owned(),
    };
    let err40 = check_skzi_fsb_gate(&csp40, before_cutoff)
        .err()
        .ok_or_else(|| "CSP 4.0 must be blocked".to_owned())?;
    assert_eq!(err40.code, "aifina.crypto.expired_skzi");
    assert_eq!(err40.status, 422);

    // ViPNet CSP 4.4.8 -> allowed before 2026-12-28, blocked on/after 2026-12-28
    let vipnet448 = SkziIdentity {
        product: "ViPNet CSP".to_owned(),
        version: "4.4.8".to_owned(),
    };
    check_skzi_fsb_gate(&vipnet448, before_cutoff).map_err(|e| e.detail)?;
    let err_vip = check_skzi_fsb_gate(&vipnet448, on_cutoff)
        .err()
        .ok_or_else(|| "ViPNet 4.4.8 must be blocked on 2026-12-28".to_owned())?;
    assert_eq!(err_vip.code, "aifina.crypto.expired_skzi");

    // CryptoPro CSP 5.0 R3 & ViPNet CSP 4.5 -> allowed
    let csp50 = SkziIdentity {
        product: "CryptoPro CSP".to_owned(),
        version: "5.0.13003".to_owned(),
    };
    check_skzi_fsb_gate(&csp50, on_cutoff).map_err(|e| e.detail)?;

    let vipnet45 = SkziIdentity {
        product: "ViPNet CSP".to_owned(),
        version: "4.5.0".to_owned(),
    };
    check_skzi_fsb_gate(&vipnet45, on_cutoff).map_err(|e| e.detail)?;
    Ok(())
}

#[test]
fn skzi_crypto_provider_enforces_human_proof_detached_only_and_invalid_cms() -> Result<(), String> {
    let today = BusinessDate::parse("2026-04-15").map_err(|e| e.to_string())?;
    let valid_skzi = SkziIdentity {
        product: "CryptoPro CSP".to_owned(),
        version: "5.0.13003".to_owned(),
    };
    let mut provider = SkziCryptoProvider::new(valid_skzi, today, 1_775_000_100);
    provider.libcades_path = "/nonexistent/libcades.so".to_owned();

    let actor_id = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session_id =
        SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let doc_id =
        PrefixedUlid::parse("doc_01J00000000000000000000001").map_err(|e| e.to_string())?;

    // 1. Expired HumanActorProof (> 300s) rejected with 403 ai_execution_forbidden.
    let expired_proof = HumanActorProof {
        actor_user_id: actor_id.clone(),
        session_id: session_id.clone(),
        proof_token: "webauthn.ok".to_owned(),
        issued_at_epoch_seconds: 1_775_000_100 - 301,
        max_age_seconds: 300,
    };
    let err_proof = provider
        .sign_detached(
            SignRequest {
                doc_id: doc_id.clone(),
                payload_digest_streebog256: streebog_256(b"hello"),
                cert_thumbprint_sha1: "aa".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &expired_proof,
        )
        .err()
        .ok_or_else(|| "expired proof must fail".to_owned())?;
    assert_eq!(err_proof.status, 403);

    // 2. Attached CMS signature rejected unconditionally (402-FZ policy).
    let attached_sig = CmsSignature {
        der_bytes: vec![0x30, 0x00],
        detached: false,
        level: CadesLevel::CadesBes,
    };
    let err_att = provider
        .verify_detached(b"hello", &attached_sig)
        .err()
        .ok_or_else(|| "attached CMS must fail".to_owned())?;
    assert_eq!(err_att.status, 400);

    // 3. Malformed DER CMS rejected by inspect_cms_der.
    assert!(inspect_cms_der(&[0xFF, 0x00, 0x01]).is_err());

    // 4. Valid proof but missing libcades.so fails closed with 503.
    let valid_proof = HumanActorProof {
        actor_user_id: actor_id,
        session_id,
        proof_token: "webauthn.ok".to_owned(),
        issued_at_epoch_seconds: 1_775_000_050,
        max_age_seconds: 300,
    };
    let err_missing = provider
        .sign_detached(
            SignRequest {
                doc_id,
                payload_digest_streebog256: streebog_256(b"hello"),
                cert_thumbprint_sha1: "aa".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &valid_proof,
        )
        .err()
        .ok_or_else(|| "missing libcades.so must fail closed".to_owned())?;
    assert_eq!(err_missing.status, 503);
    Ok(())
}
