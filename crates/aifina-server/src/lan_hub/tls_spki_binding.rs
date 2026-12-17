//! A signed offline pin. The certificate key is distinct from the licensed identity.
use super::{Result, publish};
use aifina_core::canonicalize_jcs_bytes;
use axum::serve::Listener;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{self, pki_types::PrivatePkcs8KeyDer},
    server::TlsStream,
};
use x509_parser::parse_x509_certificate;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HubTlsBinding {
    hub_id: String,
    spki_sha256: String,
    valid_until: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SignedBinding {
    binding: HubTlsBinding,
    signature: String,
    certificate: String,
}

fn fingerprint(der: &[u8]) -> Result<String> {
    let (rest, cert) = parse_x509_certificate(der).map_err(|_| "invalid leaf certificate")?;
    if !rest.is_empty() {
        return Err("trailing certificate data".into());
    }
    Ok(hex::encode(Sha256::digest(cert.public_key().raw)))
}

impl SignedBinding {
    pub(super) fn sas(&self) -> &str {
        &self.binding.spki_sha256[..12]
    }

    // Only the signed leaf is trusted. Resolve the configured name to the current DHCP
    // address so the peer still has to prove possession of this key in TLS 1.3.
    pub(super) fn client(
        &self,
        hub: &str,
        key: &VerifyingKey,
        host: &str,
        address: SocketAddr,
        now: i64,
    ) -> Result<reqwest::Client> {
        key.verify_strict(
            &canonicalize_jcs_bytes(&self.binding)?,
            &Signature::from_slice(&STANDARD.decode(&self.signature)?)?,
        )?;
        let leaf = STANDARD.decode(&self.certificate)?;
        if self.binding.hub_id != hub
            || self.binding.valid_until <= now
            || self.binding.spki_sha256 != fingerprint(&leaf)?
        {
            return Err("invalid or expired hub pin".into());
        }
        Ok(reqwest::Client::builder()
            .no_proxy()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_der(&leaf)?)
            .min_tls_version(reqwest::tls::Version::TLS_1_3)
            .redirect(reqwest::redirect::Policy::none())
            .resolve(host, address)
            .timeout(Duration::from_secs(5))
            .build()?)
    }
}

pub(super) fn issue(
    home: &Path,
    hub: &str,
    host: &str,
    key: &SigningKey,
    now: i64,
) -> Result<(TlsAcceptor, SignedBinding)> {
    let path = home.join("tls.pk8");
    if !path.try_exists()? {
        publish(&path, &rcgen::KeyPair::generate()?.serialize_der())?;
    }
    let private = PrivatePkcs8KeyDer::from(fs::read(path)?);
    let pair = rcgen::KeyPair::try_from(&private)?;
    let cert = rcgen::CertificateParams::new(vec![host.to_owned()])?.self_signed(&pair)?;
    let binding = HubTlsBinding {
        hub_id: hub.into(),
        spki_sha256: fingerprint(cert.der())?,
        valid_until: now + 365 * 86400,
    };
    let signed = SignedBinding {
        signature: STANDARD.encode(key.sign(&canonicalize_jcs_bytes(&binding)?).to_bytes()),
        binding,
        certificate: STANDARD.encode(cert.der()),
    };
    // Feature unification can enable two rustls providers in the workspace.
    // Bind this listener locally without changing the process-wide default.
    #[expect(
        deprecated,
        reason = "LAN Hub explicitly enables the ring backend in Cargo.toml"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], private.into())?;
    publish(
        &home.join("binding.json"),
        &canonicalize_jcs_bytes(&signed)?,
    )?;
    Ok((TlsAcceptor::from(Arc::new(config)), signed))
}

type Peer = (TlsStream<TcpStream>, SocketAddr);
type Handshake = futures_util::future::BoxFuture<'static, Option<Peer>>;
pub(crate) struct TlsListener(
    pub(crate) TcpListener,
    pub(crate) TlsAcceptor,
    pub(crate) FuturesUnordered<Handshake>,
);

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> Peer {
        loop {
            tokio::select! {
                ready = self.2.next(), if !self.2.is_empty() => {
                    if let Some(Some(peer)) = ready {return peer;}
                }
                (stream, addr) = Listener::accept(&mut self.0), if self.2.len() < 64 => {
                    let accept = self.1.accept(stream);
                    self.2.push(Box::pin(async move {
                        let socket = tokio::time::timeout(Duration::from_secs(5),accept).await.ok()?.ok()?;
                        Some((socket,addr))
                    }));
                }

            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.0.local_addr()
    }
}
