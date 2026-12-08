//! OAuth refresh lease and the decision made from the persisted connection state.

/// Identity of one refresh attempt, captured when a lease is acquired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshLease {
    /// Generation of the access token that prompted the refresh.
    pub expected_generation: u64,
    /// Sequence issued to this lease holder.
    pub fencing_token_seq: u64,
}

/// Next action for the credential adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshDecision {
    /// Exchange the refresh token while holding the lease.
    Refresh,
    /// Keep the persisted credential.
    Skip,
    /// Discard a response whose lease no longer matches the persisted state.
    FenceRejected,
    /// Commit the response subject to an atomic comparison with the lease.
    Accept,
}
