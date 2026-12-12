//! Independent signing identities stand in for the operator and calendar publisher.
use aifina_core::canonicalize_jcs_bytes;
use aifina_store_sqlite::engines::tks::delivery::{OperatorEndpoint, Operators};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

pub(super) fn signed_by(seed: u8, payload: Value) -> Result<Value, aifina_core::ProblemDetails> {
    let bytes = canonicalize_jcs_bytes(&payload).map_err(invalid)?;
    let sig = SigningKey::from_bytes(&[seed; 32]).sign(&bytes);
    Ok(json!({"payload":payload,"signatureHex":hex::encode(sig.to_bytes())}))
}
pub(super) fn invalid(e: impl ToString) -> aifina_core::ProblemDetails {
    aifina_core::ProblemDetails::from_code("test.invalid_fixture", e.to_string())
}
pub(super) fn operators() -> Operators {
    let key = |seed| {
        hex::encode(
            SigningKey::from_bytes(&[seed; 32])
                .verifying_key()
                .as_bytes(),
        )
    };
    Operators {
        astral: Some(OperatorEndpoint {
            uri: "https://original.test/submit".into(),
            pin: "8".repeat(64),
        }),
        kontur: OperatorEndpoint {
            uri: "https://standby.test/submit".into(),
            pin: "7".repeat(64),
        },
        verification_keys: [
            ("ASTRAL_PLATFORM".into(), key(1)),
            ("CALENDAR".into(), key(2)),
        ]
        .into(),
    }
}
