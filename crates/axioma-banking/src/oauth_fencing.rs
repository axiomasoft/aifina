//! Single-writer OAuth refresh fencing coordinator and RFC 7636 PKCE S256 challenge generator.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::domain::{BankDataError, RefreshDecision, RefreshLease};

/// Expiry buffer (120 seconds) before access-token expiration that triggers proactive refresh.
pub const REFRESH_LEAD_WINDOW_MS: i64 = 120_000;

/// Decides when to exchange or accept OAuth credentials without performing I/O.
pub struct OAuthRefreshFencingCoordinator;

impl OAuthRefreshFencingCoordinator {
    /// Evaluates expiry and the original HTTP status against state reread under the lease.
    #[must_use]
    pub fn after_lease(
        lease: RefreshLease,
        current_generation: u64,
        expires_at_ms: i64,
        now_ms: i64,
        http_status: Option<u16>,
    ) -> RefreshDecision {
        if current_generation > lease.expected_generation {
            RefreshDecision::Skip
        } else if current_generation < lease.expected_generation {
            RefreshDecision::FenceRejected
        } else if http_status == Some(401)
            || expires_at_ms.saturating_sub(now_ms) <= REFRESH_LEAD_WINDOW_MS
        {
            RefreshDecision::Refresh
        } else {
            RefreshDecision::Skip
        }
    }

    /// Both generation and lease sequence must still match at the atomic write boundary.
    #[must_use]
    pub fn on_response(lease: RefreshLease, current: RefreshLease) -> RefreshDecision {
        if lease == current {
            RefreshDecision::Accept
        } else {
            RefreshDecision::FenceRejected
        }
    }
}

/// RFC 7636 PKCE S256 challenge derived from a client-held verifier (verifier never leaves client).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PkceChallenge {
    /// Fixed RFC 7636 transform identifier (`"S256"`).
    pub code_challenge_method: &'static str,
    /// Base64url-no-pad SHA-256 digest of the verifier.
    pub code_challenge: String,
}

/// Validates an RFC 7636 code verifier (`43..=128` unreserved ASCII chars) and returns its S256
/// challenge. Reusable across Open Banking, FAPI, and PSD2 OAuth2 flows.
pub fn compute_pkce_s256_challenge(verifier: &str) -> Result<PkceChallenge, BankDataError> {
    if !(43..=128).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
    {
        return Err(BankDataError::CodeVerifier);
    }
    Ok(PkceChallenge {
        code_challenge_method: "S256",
        code_challenge: URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use RefreshDecision::{Accept, FenceRejected, Refresh, Skip};

    #[test]
    fn oauth_fencing_pure_decisions() {
        let lease = RefreshLease {
            expected_generation: 3,
            fencing_token_seq: 10,
        };
        for (generation, ttl, status, expected) in [
            (3, 120_001, None, Skip),
            (3, 120_000, None, Refresh),
            (3, -1, None, Refresh),
            (3, 120_001, Some(401), Refresh),
            (4, 0, Some(401), Skip),
            (2, 0, None, FenceRejected),
        ] {
            assert_eq!(
                OAuthRefreshFencingCoordinator::after_lease(
                    lease,
                    generation,
                    1000 + ttl,
                    1000,
                    status
                ),
                expected
            );
        }
        assert_eq!(
            OAuthRefreshFencingCoordinator::on_response(lease, lease),
            Accept
        );
        assert_eq!(
            OAuthRefreshFencingCoordinator::on_response(
                lease,
                RefreshLease {
                    fencing_token_seq: 11,
                    ..lease
                }
            ),
            FenceRejected
        );
        assert_eq!(
            OAuthRefreshFencingCoordinator::on_response(
                lease,
                RefreshLease {
                    expected_generation: 4,
                    ..lease
                }
            ),
            FenceRejected
        );
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() -> Result<(), BankDataError> {
        let challenge = compute_pkce_s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")?;
        assert_eq!(challenge.code_challenge_method, "S256");
        assert_eq!(
            challenge.code_challenge,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(
            compute_pkce_s256_challenge("too-short"),
            Err(BankDataError::CodeVerifier)
        );
        Ok(())
    }
}
