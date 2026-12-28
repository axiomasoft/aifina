//! RU SKZI, UKEP, MChD `003`, and 3-driver Host Crypto/TLS Bridge transport plugin.
//!
//! Implements [`aifina_ports::DocumentSigningPort`], [`aifina_ports::SignatureUpgradePort`],
//! [`aifina_ports::SignatureRestampPort`], and [`aifina_ports::MandateVerifierPort`], plus the
//! 3-driver Host Crypto/TLS Bridge (`PKCS#11` / `GOST TLS Proxy` / `Local WS Relay`) isolated
//! behind [`aifina_parser_sandbox::OsSandboxRunner`].

#![forbid(unsafe_code)]

pub mod host_bridge;
pub mod mchd_003_validator;
pub mod tks;
pub mod ukep;

#[cfg(test)]
mod tests;

pub use host_bridge::{
    GostTlsProxyConfig, GostTlsProxyDriver, HostBridgeDriverConfig, HostBridgeDriverKind,
    HostCryptoBridge, HostCryptoBridgeDriver, HostCryptoBridgeRequest, HostCryptoBridgeResponse,
    LocalWsRelayConfig, LocalWsRelayDriver, Pkcs11BridgeDriver, Pkcs11DriverConfig,
};
pub use mchd_003_validator::validate_mchd_003;
pub use tks::mchd_envelope::MchdFormat;
pub use ukep::mandate::{
    CprrGatewayConfig, CprrMandateClient, MandateParentRef, MandateRegistryOutcome,
    TrustedMandateBinding,
};
pub use ukep::runtime::{EnrolledSigner, SkziRuntimeConfig, UkepSigningRuntime};
