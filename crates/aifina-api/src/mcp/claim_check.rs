//! Pure validation for immutable Vaulter references and receipt metadata.
use aifina_ports::{CustodyBlobRef, CustodyPutReceipt};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A validated content address, serialized exactly like the underlying custody reference.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "CustodyBlobRef", into = "CustodyBlobRef")]
pub struct ClaimCheckUri(CustodyBlobRef);

const PREFIX: &str = "vault://sha256/";

/// A malformed address or inconsistent custody receipt.
#[derive(Debug, Error)]
pub enum ClaimCheckError {
    /// Only canonical lowercase SHA-256 custody addresses are accepted.
    #[error("expected vault://sha256/ followed by 64 lowercase hexadecimal digits")]
    InvalidUri,
    /// Receipt digest disagrees with its address.
    #[error("receipt digest does not match the Vaulter URI")]
    DigestMismatch,
}

impl TryFrom<CustodyBlobRef> for ClaimCheckUri {
    type Error = ClaimCheckError;
    fn try_from(blob: CustodyBlobRef) -> Result<Self, Self::Error> {
        if blob.0.strip_prefix(PREFIX).is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        }) {
            Ok(Self(blob))
        } else {
            Err(ClaimCheckError::InvalidUri)
        }
    }
}

impl std::str::FromStr for ClaimCheckUri {
    type Err = ClaimCheckError;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        CustodyBlobRef(raw.into()).try_into()
    }
}

impl From<ClaimCheckUri> for CustodyBlobRef {
    fn from(uri: ClaimCheckUri) -> Self {
        uri.0
    }
}

impl ClaimCheckUri {
    /// The immutable digest, without the URI prefix.
    pub fn sha256_hex(&self) -> &str {
        &self.0.0[PREFIX.len()..]
    }
}

/// Claim metadata can be returned without loading the bytes into model context.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimCheck {
    /// Immutable content address.
    pub uri: ClaimCheckUri,
    /// Exact stored length.
    pub size_bytes: u64,
}

impl TryFrom<CustodyPutReceipt> for ClaimCheck {
    type Error = ClaimCheckError;
    fn try_from(receipt: CustodyPutReceipt) -> Result<Self, Self::Error> {
        let uri = ClaimCheckUri::try_from(receipt.blob_ref)?;
        if uri.sha256_hex() != receipt.sha256_hex {
            return Err(ClaimCheckError::DigestMismatch);
        }
        Ok(Self {
            uri,
            size_bytes: receipt.size_bytes,
        })
    }
}

#[test]
fn claim_address_matches_immutable_custody_receipt() {
    let digest = "ab".repeat(32);
    let addr = format!("{PREFIX}{digest}");
    let receipt = CustodyPutReceipt {
        blob_ref: CustodyBlobRef(addr.clone()),
        sha256_hex: digest.clone(),
        size_bytes: 987,
        deduplicated: false,
    };
    let claim = ClaimCheck::try_from(receipt.clone()).unwrap();
    assert_eq!(claim.uri.sha256_hex(), digest);
    assert_eq!(claim.size_bytes, 987);
    assert!(matches!(
        ClaimCheck::try_from(CustodyPutReceipt {
            sha256_hex: "00".repeat(32),
            ..receipt
        }),
        Err(ClaimCheckError::DigestMismatch)
    ));
    for bad in [
        format!("{addr}?"),
        addr.to_uppercase(),
        format!("{PREFIX}../{digest}"),
        digest,
    ] {
        assert!(bad.parse::<ClaimCheckUri>().is_err());
    }
}
