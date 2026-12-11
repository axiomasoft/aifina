//! Universal Banking Core (`axioma-banking`): jurisdiction- and product-agnostic
//! statements, 5-level deduplication, OAuth refresh fencing, draft-only payments with
//! compile-time Money Execution Ban, BEC payee preflight, acquiring reconciliation,
//! webhook verification, and Dual-DB SQL storage over `DualDbSqlTx`.
#![forbid(unsafe_code)]

pub mod acquiring;
pub mod dedup;
pub mod domain;
pub mod draft_only_enforcer;
pub mod oauth_fencing;
pub mod payment_orders;
pub mod payment_preflight;
pub mod ports;
pub mod statement;
pub mod storage;
pub mod transport;
pub mod webhook_verifier;

pub use acquiring::reconciliation_engine::{
    AcquiringReconciliationEngine, FiscalReceipt, MatchReferences, MatchRule, ReceiptLink,
    RegistryEvidence, SettlementMatch,
};
pub use acquiring::subset_sum_solver::{ShiftCandidate, SubsetMatch, SubsetSumShiftSolver};
pub use dedup::{
    DedupError, NormalizedStatementRow, StatementDedup, StatementScope, econ_fp_sha256,
};
pub use domain::{
    AcquiringSlipBatch, AcquiringSlipItem, BankAccountRef, BankAccountRefExt, BankAccountScheme,
    BankConnectorRouter, BankDataError, BankDraftReceipt, DynamicQrRequest, DynamicQrTicket,
    NormalizedStatementBatch, NormalizedStatementEntry, PaymentDraftState, RefreshDecision,
    RefreshLease, SecretRef, StatementEntryStatus, UnsignedPaymentDraft, ValidatedPaymentDraft,
};
pub use draft_only_enforcer::{
    DraftEgressError, DraftOnlyEgressEnforcer, DraftStatus, verify_human_draft_proof,
};
pub use oauth_fencing::{
    OAuthRefreshFencingCoordinator, PkceChallenge, compute_pkce_s256_challenge,
};
pub use payment_preflight::{
    AccountChange, PayeePreflightFacts, PayeePreflightPort, SnapshotPayeePreflight,
    evaluate_payee_preflight,
};
pub use ports::{
    BankProviderPlugin, BankProviderRegistry, BankTransportCtx, CountryPaymentRulesPort,
    PaymentShieldHook, StatementParserPort,
};
pub use transport::{BankEgressClient, DraftApproval, verify_https_url};
pub use webhook_verifier::{BankWebhookNotice, VerifiedWebhookNotice, webhook_denied};
