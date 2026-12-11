//! Durable bank work. Each store transition returns only after committing its writer transaction.
use crate::RefreshLease;
use aifina_core::{PaymentId, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, RawBankStatementBatch, SbpDynamicQrTicket};
use serde::{Deserialize, Serialize};

/// Credential references accepted from the credential vault. The suffix is a typed opaque ID.
#[derive(Clone, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct SecretRef(String);
impl TryFrom<String> for SecretRef {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        aifina_core::PrefixedUlid::parse_with_prefix("sec", &value)
            .map_err(|_| "invalid vault reference")?;
        Ok(Self(value))
    }
}
impl SecretRef {
    /// Opaque identifier safe to bind to a storage statement.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Typed result of a vault-managed single-use exchange.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rotation {
    /// Reference issued by the vault.
    pub new_secret_ref: SecretRef,
    /// Absolute access token expiry.
    pub expires_at_ms: i64,
}

/// Committed reservation for a single call to controlled egress.
#[derive(Clone)]
pub struct Reservation {
    /// Durable operation ID, also used to deduplicate delivery.
    pub job: PaymentId,
    /// Owning bank connection.
    pub connection: PaymentId,
    /// Registered provider code.
    pub provider: String,
    /// Vault handle for this generation.
    pub credential: SecretRef,
    /// Current credential generation and fence.
    pub lease: RefreshLease,
    /// Selected operation.
    pub operation: Operation,
}

/// All operations available to the background worker.
#[derive(Clone)]
pub enum Operation {
    /// Vault-managed token exchange.
    Refresh,
    /// Register a QR for a previously validated account.
    Qr(QrRequest),
    /// Retrieve the statement identified by the signed notification.
    Statement(String),
    /// Pull an account statement for a verified booking interval.
    Poll(StatementPoll),
    /// Unsigned, interactively authorized order.
    Draft {
        /// Bank port projection.
        order: Box<aifina_ports::ValidatedPaymentOrder58n>,
        /// Canonical form including budget fields.
        form_jcs: String,
    },
}

/// Scoped provider request for an explicit statement pull.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatementPoll {
    /// Registered bank account number.
    pub account20: String,
    /// Requested inclusive interval.
    pub period: aifina_core::DateRange,
}

/// QR command accepted by either host.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QrRequest {
    /// Internal bank account.
    pub account_id: PaymentId,
    /// Exact invoice amount.
    pub amount: aifina_core::Money,
    /// Remittance text.
    pub payment_purpose: String,
    /// Requested validity period.
    pub ttl_seconds: u32,
}

/// Short transaction requested by the worker.
#[derive(Clone)]
pub enum Transition {
    /// Reserve pending work by its tenant-scoped command key.
    Claim(String),
    /// Record the result against the committed reservation.
    Complete(Box<Reservation>, Reply),
}

/// Result after commit.
pub enum Progress {
    /// No eligible work, or a stale acknowledgement.
    Idle,
    /// Reservation committed and safe to dispatch.
    Ready(Box<Reservation>),
    /// The update was applied.
    Applied,
    /// Provider/org quota next admits a call at this epoch millisecond.
    WaitUntil(i64),
}

/// Writer-fenced storage operations for both hosts.
pub trait BankWorkStore: Send + Sync {
    /// Execute exactly one short transaction.
    fn apply<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        step: Transition,
        now: i64,
    ) -> BoxFuture<'a, Result<Progress, ProblemDetails>>;
}

/// External reply decoded at the provider boundary.
#[derive(Clone)]
pub enum Reply {
    /// Provider acknowledgement of an unsigned upload.
    Draft(aifina_ports::BankDraftUploadReceipt),
    /// Credential exchange completed.
    Rotated(Rotation),
    /// Registered QR.
    Ticket(SbpDynamicQrTicket),
    /// Normalized statement.
    Statement(Box<RawBankStatementBatch>),
    /// Provider rejected this access credential.
    Unauthorized,
}

/// Post-commit connector transport.
pub trait BankTransport: Send + Sync {
    /// Dispatch an admitted operation. A transport error leaves the reservation unresolved.
    fn exchange<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        work: &'a Reservation,
        now: i64,
    ) -> BoxFuture<'a, Result<Reply, ProblemDetails>>;
}

/// Processes one reservation. Uncertain exchanges stay reserved until reconciliation.
pub async fn process(
    store: &dyn BankWorkStore,
    gateway: &dyn BankTransport,
    ctx: &TenantCtx,
    key: &str,
    now: i64,
) -> Result<Progress, ProblemDetails> {
    let claim = store.apply(ctx, Transition::Claim(key.into()), now).await?;
    let Progress::Ready(work) = claim else {
        return Ok(claim);
    };
    let reply = gateway.exchange(ctx, &work, now).await?;
    store
        .apply(ctx, Transition::Complete(work, reply), now)
        .await
}
