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

/// Gateway journal evidence for one recovery request. The echoed fence
/// identifies the lookup, including after several uncertain lookups.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefreshStatus {
    /// Organization in the gateway journal.
    pub org_id: aifina_core::OrgId,
    /// Registered provider namespace.
    pub provider: String,
    /// Original connection.
    pub connection_id: PaymentId,
    /// Owner of the pending exchange.
    pub job_id: PaymentId,
    /// Generation of the single-use token.
    pub generation: u64,
    /// Recovery request sequence.
    pub fence: u64,
    /// Gateway's authoritative result.
    pub outcome: RefreshOutcome,
}

/// A negative lookup alone is insufficient to release a pending exchange.
#[derive(Clone, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum RefreshOutcome {
    /// A rotation is durably recorded.
    Confirmed(Rotation),
    /// No exchange succeeded and older attempts cannot execute in future.
    Unused {
        /// Inclusive gateway fence for the generation.
        #[serde(rename = "fencedThrough")]
        fenced_through: u64,
    },
    /// No definitive evidence.
    Unknown,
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
    /// Job attempt, independent of the connection's refresh generation.
    pub dispatch_fence: i64,
    /// Selected operation.
    pub operation: Operation,
}

/// All operations available to the background worker.
#[derive(Clone)]
pub enum Operation {
    /// Vault-managed token exchange.
    Refresh,
    /// Read the gateway journal without exchanging a credential.
    RefreshStatus,
    /// Register a QR for a previously validated account.
    Qr(QrRequest),
    /// Read the journal without registering another QR.
    QrStatus(QrRequest),
    /// Read the journal without uploading the saved form.
    DraftStatus(String),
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
    /// Bounded keyset page for a single authorized organization.
    Scan(Option<PaymentId>),
    /// Reserve queued work or take over a stale dispatch.
    Recover(String),
    /// Inspect an existing draft attempt on interactive replay.
    InspectDraft(String),
    /// Recheck authority and the reservation immediately before egress.
    Admit(Box<Reservation>),
    /// Record the result against the committed reservation.
    Complete(Box<Reservation>, Reply),
}

/// Result after commit.
pub enum Progress {
    /// Stable job IDs and their original request keys.
    Page(Vec<(PaymentId, String)>),
    /// No eligible work, or a stale acknowledgement.
    Idle,
    /// Reservation committed and safe to dispatch.
    Ready(Box<Reservation>),
    /// The update was applied.
    Applied,
    /// Provider/org quota next admits a call at this epoch millisecond.
    WaitUntil(i64),
}

/// Durable `bnk_sync_job` summary returned when inspecting an existing draft job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DraftJobRef {
    /// Durable queue job identifier (`pay_...`).
    pub job_id: String,
    /// Original idempotency/request key recorded on the queue job.
    pub request_key: String,
    /// Current durable job state (`QUEUED`, `DISPATCHING`, or `DONE`).
    pub state: String,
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

    /// Load persisted draft-handoff coordinator state for `ctx.org_id`, if present.
    fn load_handoff_state<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async { Ok(None) })
    }

    /// Persist draft-handoff coordinator state for `ctx.org_id` as canonical JSON.
    fn save_handoff_state<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _state_jcs: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async { Ok(()) })
    }

    /// Inspect `bnk_sync_job` for an existing `DRAFT` job bound to `order_id`.
    fn find_draft_job<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _order_id: &'a PaymentId,
    ) -> BoxFuture<'a, Result<Option<DraftJobRef>, ProblemDetails>> {
        Box::pin(async { Ok(None) })
    }
}

/// External reply decoded at the provider boundary.
#[derive(Clone)]
pub enum Reply {
    /// Journal fenced all previous draft attempts without accepting one.
    UnusedDraft,
    /// Provider acknowledgement of an unsigned upload.
    Draft(aifina_ports::BankDraftUploadReceipt),
    /// Credential exchange completed.
    Rotated(Rotation),
    /// Read-only journal result, scoped to the recovery request.
    Status(RefreshStatus),
    /// Registered QR.
    Ticket(SbpDynamicQrTicket),
    /// Normalized statement.
    Statement(Box<RawBankStatementBatch>),
    /// Gateway refused the call (HTTP 429). Only replay-safe operations can be requeued.
    RateLimited {
        /// Validated Retry-After delay in milliseconds, or use deterministic backoff.
        retry_after_ms: Option<i64>,
    },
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
    process_with_clock(store, gateway, ctx, key, || now).await
}

/// Production workers resample the clock across transaction and I/O boundaries.
pub async fn process_with_clock(
    store: &dyn BankWorkStore,
    gateway: &dyn BankTransport,
    ctx: &TenantCtx,
    key: &str,
    clock: impl Fn() -> i64,
) -> Result<Progress, ProblemDetails> {
    run(store, gateway, ctx, Transition::Claim(key.into()), clock).await
}

/// Execute one committed reservation, with writer revalidation before I/O.
async fn run(
    store: &dyn BankWorkStore,
    gateway: &dyn BankTransport,
    ctx: &TenantCtx,
    claim: Transition,
    clock: impl Fn() -> i64,
) -> Result<Progress, ProblemDetails> {
    let mut progress = store.apply(ctx, claim, clock()).await?;
    // Only a current non-refresh 401 can produce a second reservation.
    while let Progress::Ready(work) = progress {
        let admitted = store.apply(ctx, Transition::Admit(work), clock()).await?;
        let Progress::Ready(work) = admitted else {
            return Ok(admitted);
        };
        let reply = gateway.exchange(ctx, &work, clock()).await?;
        progress = store
            .apply(ctx, Transition::Complete(work, reply), clock())
            .await?;
    }
    Ok(progress)
}

/// Process one bounded page. A failed operation must not starve later keys.
/// Keep the cursor between ticks and wrap after the final page.
pub async fn sweep(
    store: &dyn BankWorkStore,
    gateway: &dyn BankTransport,
    ctx: &TenantCtx,
    cursor: &mut Option<PaymentId>,
    clock: impl Fn() -> i64,
) -> Result<(), ProblemDetails> {
    let Progress::Page(page) = store
        .apply(ctx, Transition::Scan(cursor.clone()), clock())
        .await?
    else {
        return Ok(());
    };
    *cursor = if page.len() == PAGE_SIZE {
        page.last().map(|(id, _)| id.to_owned())
    } else {
        None
    };
    let mut failure = None;
    for (_, key) in page {
        if let Err(e) = run(store, gateway, ctx, Transition::Recover(key), &clock).await {
            failure.get_or_insert(e);
        }
    }
    failure.map_or(Ok(()), Err)
}

/// Maximum work considered per worker tick.
pub const PAGE_SIZE: usize = 32;
