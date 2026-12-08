use crate::{RefreshDecision, RefreshLease};

/// Decides when to exchange or accept OAuth credentials without performing I/O.
pub struct OAuthRefreshFencingCoordinator;

impl OAuthRefreshFencingCoordinator {
    /// Evaluate expiry and the original HTTP status against state reread under the lease.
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
        } else if http_status == Some(401) || expires_at_ms.saturating_sub(now_ms) <= 120_000 {
            RefreshDecision::Refresh
        } else {
            RefreshDecision::Skip
        }
    }

    /// Both generation and lease sequence must still match at the atomic write boundary.
    pub fn on_response(lease: RefreshLease, current: RefreshLease) -> RefreshDecision {
        if lease == current {
            RefreshDecision::Accept
        } else {
            RefreshDecision::FenceRejected
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RefreshDecision::{Accept, FenceRejected, Refresh, Skip};

    #[test]
    fn bank_smoke_oauth_fencing_pure_decisions() {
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
        for (current, expected) in [
            (lease, Accept),
            (
                RefreshLease {
                    fencing_token_seq: 11,
                    ..lease
                },
                FenceRejected,
            ),
            (
                RefreshLease {
                    expected_generation: 4,
                    ..lease
                },
                FenceRejected,
            ),
        ] {
            assert_eq!(
                OAuthRefreshFencingCoordinator::on_response(lease, current),
                expected
            );
        }
    }
}
