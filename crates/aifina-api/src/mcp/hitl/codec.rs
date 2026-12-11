//! The proof bearer and the original proposal travel together in authenticated requestState.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub(super) struct Codec(Zeroizing<[u8; 32]>);
#[derive(Serialize, Deserialize)]
pub(super) struct State {
    pub proposal: Proposal,
    pub expires: i64,
    pub persona: String,
}
impl Codec {
    pub(super) fn load() -> Result<Self> {
        let mut key = Zeroizing::new([0; 32]);
        let encoded =
            Zeroizing::new(std::env::var("AIFINA_HITL_STATE_KEY_HEX").map_err(|_| denied())?);
        hex::decode_to_slice(encoded.as_bytes(), &mut key[..]).map_err(|_| denied())?;
        Ok(Self(key))
    }
    fn digest(&self, token: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(*self.0);
        h.update(token);
        h.finalize().into()
    }
    pub(super) fn seal(&self, state: &State, aad: &[u8]) -> Result<(String, [u8; 32])> {
        let mut bytes = Zeroizing::new(vec![0; 32]);
        getrandom::fill(&mut bytes).map_err(invalid)?;
        let digest = self.digest(&bytes);
        bytes.extend(aifina_core::canonicalize_jcs_bytes(state).map_err(invalid)?);
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).map_err(invalid)?;
        let cipher = XChaCha20Poly1305::new((&*self.0).into());
        let sealed = cipher
            .encrypt((&nonce).into(), Payload { msg: &bytes, aad })
            .map_err(|_| denied())?;
        let mut out = nonce.to_vec();
        out.extend(sealed);
        Ok((URL_SAFE_NO_PAD.encode(out), digest))
    }
    pub(super) fn open(&self, sealed: &str, aad: &[u8]) -> Result<(State, [u8; 32])> {
        let bytes = URL_SAFE_NO_PAD.decode(sealed).map_err(|_| denied())?;
        let (nonce, body) = bytes.split_at_checked(24).ok_or_else(denied)?;
        let cipher = XChaCha20Poly1305::new((&*self.0).into());
        let plain = Zeroizing::new(
            cipher
                .decrypt(nonce.into(), Payload { msg: body, aad })
                .map_err(|_| denied())?,
        );
        let (token, state) = plain.split_at_checked(32).ok_or_else(denied)?;
        Ok((
            serde_json::from_slice(state).map_err(|_| denied())?,
            self.digest(token),
        ))
    }
}
