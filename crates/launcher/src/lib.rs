//! Thin product facade over [`erp_sdk_launcher`] (4-role Ed25519 TUF `tough >= 0.24.1`,
//! `Slot A / Slot B` atomic launcher, sovereign TLS, and WYSIWYS Native Messaging signing seam).

#![forbid(unsafe_code)]

pub use erp_sdk_launcher::{
    MAX_NATIVE_MESSAGING_FRAME_BYTES, NativeSigningBridgeRequest, NativeSigningBridgeResponse,
    SovereignTlsConfig, SovereignTlsError, SovereignTlsReadiness, WYSIWYS_LOOPBACK_ADDR,
    WysiwysBridgeError, build_sovereign_tls_client_config, canonical_intent_signing_bytes,
    probe_sovereign_tls_readiness, read_native_message, slot_ab_coordinator, sovereign_tls,
    tuf_aup_bundle_verifier, verify_signing_intent_envelope, write_native_message, wysiwys_bridge,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-launcher";
