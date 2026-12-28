//! VTB / CBR FAPI pushed authorization request parameters.

use crate::engines::bank::BankDataError;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Parameters for the adapter's back-channel PAR request. The verifier stays with the client.
#[derive(Serialize)]
pub struct PushedAuthorizationRequest<'a> {
    client_id: &'a str,
    redirect_uri: &'a str,
    scope: &'a str,
    state: &'a str,
    nonce: &'a str,
    response_type: &'static str,
    code_challenge_method: &'static str,
    code_challenge: String,
}

impl<'a> PushedAuthorizationRequest<'a> {
    /// Bind an authorization code request to an RFC 7636 S256 verifier.
    pub fn new(
        client_id: &'a str,
        redirect_uri: &'a str,
        scope: &'a str,
        state: &'a str,
        nonce: &'a str,
        verifier: &str,
    ) -> Result<Self, BankDataError> {
        if !(43..=128).contains(&verifier.len())
            || !verifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        {
            return Err(BankDataError::CodeVerifier);
        }
        Ok(Self {
            client_id,
            redirect_uri,
            scope,
            state,
            nonce,
            response_type: "code",
            code_challenge_method: "S256",
            code_challenge: URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
        })
    }
}
