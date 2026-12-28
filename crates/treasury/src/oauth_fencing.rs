//! Single-writer OAuth refresh fencing coordinator delegated to [`erp_sdk_banking`].
pub use erp_sdk_banking::oauth_fencing::OAuthRefreshFencingCoordinator;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RefreshDecision, RefreshLease};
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
