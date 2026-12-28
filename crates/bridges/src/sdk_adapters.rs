//! Layer 1 (`erp_sdk_ports::integrations`) adapters owned strictly inside `aifina-bridges`.
//!
//! Keeps billing and sibling-federation boundaries isolated so core crates remain product-agnostic.

use std::collections::BTreeMap;
use std::sync::Mutex;

use aifina_core::{
    EventEnvelope, OutcomeState, PageInfo, PageRequest, PageResponse, ProblemDetails, TenantCtx,
};
use aifina_ports::BoxFuture;
use aifina_ports::integrations::{
    BillingAccountRef, BillingChargeReceipt, BillingChargeRequest, BillingPort,
    BillingSettlementFact, BillingSubscriptionSnapshot, BillingUsageRecord, FederationBridgePort,
    FederationReadRequest, FederationReadResponse,
};
use serde_json::Value;

fn lock_err() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "bridge adapter lock poisoned",
    )
    .with_status(500)
}

/// Billing-bridge adapter implementing [`BillingPort`] with idempotent charge recording and
/// explicit [`OutcomeState::UnknownOutcome`] reconciliation semantics.
#[derive(Default)]
pub struct FinBridgeBillingAdapter {
    charges: Mutex<BTreeMap<String, BillingChargeReceipt>>,
    usage: Mutex<Vec<BillingUsageRecord>>,
    facts: Mutex<Vec<BillingSettlementFact>>,
}

impl FinBridgeBillingAdapter {
    /// Creates an empty billing bridge adapter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Seeds a settlement fact observed from an upstream billing pull stream.
    pub fn record_settlement_fact(
        &self,
        fact: BillingSettlementFact,
    ) -> Result<(), ProblemDetails> {
        self.facts.lock().map_err(|_| lock_err())?.push(fact);
        Ok(())
    }

    /// Returns all recorded metered usage events.
    #[must_use]
    pub fn usage_count(&self) -> usize {
        self.usage.lock().map(|g| g.len()).unwrap_or(0)
    }
}

impl BillingPort for FinBridgeBillingAdapter {
    fn record_charge<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        request: BillingChargeRequest,
    ) -> BoxFuture<'a, Result<BillingChargeReceipt, ProblemDetails>> {
        Box::pin(async move {
            if !(16..=128).contains(&request.idempotency_key.len()) {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.key_missing",
                    "billing idempotency key must be 16..=128 bytes",
                )
                .with_status(400));
            }
            let mut map = self.charges.lock().map_err(|_| lock_err())?;
            if let Some(existing) = map.get(&request.idempotency_key) {
                return Ok(existing.clone());
            }
            let receipt = BillingChargeReceipt {
                provider_charge_id: None,
                idempotency_key: request.idempotency_key.clone(),
                outcome: OutcomeState::UnknownOutcome,
                amount: Some(request.amount),
                recorded_at_utc_ms: jiff::Timestamp::now().as_millisecond(),
            };
            map.insert(request.idempotency_key, receipt.clone());
            Ok(receipt)
        })
    }

    fn lookup_charge_outcome<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<BillingChargeReceipt>, ProblemDetails>> {
        let key = idempotency_key.to_owned();
        Box::pin(async move {
            Ok(self
                .charges
                .lock()
                .map_err(|_| lock_err())?
                .get(&key)
                .cloned())
        })
    }

    fn record_usage<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        record: BillingUsageRecord,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            self.usage.lock().map_err(|_| lock_err())?.push(record);
            Ok(())
        })
    }

    fn get_subscription<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        account: &'a BillingAccountRef,
    ) -> BoxFuture<'a, Result<BillingSubscriptionSnapshot, ProblemDetails>> {
        let sub_id = format!("sub_{}", account.account_id);
        Box::pin(async move {
            Ok(BillingSubscriptionSnapshot {
                subscription_id: sub_id,
                plan_code: "standard".to_owned(),
                status: "active".to_owned(),
                enabled_slots: vec!["app:aifina_core".to_owned()],
                period_end_utc_ms: jiff::Timestamp::now().as_millisecond(),
            })
        })
    }

    fn list_settlement_facts<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        page: PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<BillingSettlementFact>, ProblemDetails>> {
        Box::pin(async move {
            page.validate(500)?;
            let facts = self.facts.lock().map_err(|_| lock_err())?;
            let limit = usize::try_from(page.limit).unwrap_or(50);
            let items: Vec<_> = facts.iter().take(limit).cloned().collect();
            let has_more = facts.len() > items.len();
            Ok(PageResponse {
                items,
                page: PageInfo {
                    next_cursor: None,
                    prev_cursor: None,
                    has_more,
                    total_estimate: Some(facts.len() as u64),
                },
            })
        })
    }
}

/// Sibling-federation adapter implementing [`FederationBridgePort`] inside `aifina-bridges`.
#[derive(Default)]
pub struct SiblingFederationAdapter {
    dispatched: Mutex<Vec<(String, EventEnvelope)>>,
}

impl SiblingFederationAdapter {
    /// Creates an empty sibling federation adapter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all dispatched `(peer_id, event)` pairs recorded by this adapter.
    #[must_use]
    pub fn dispatched(&self) -> Vec<(String, EventEnvelope)> {
        self.dispatched
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl FederationBridgePort for SiblingFederationAdapter {
    fn dispatch_event<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        peer_id: &'a str,
        event: EventEnvelope,
    ) -> BoxFuture<'a, Result<OutcomeState, ProblemDetails>> {
        let peer = peer_id.to_owned();
        Box::pin(async move {
            if peer.trim().is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "federation peer_id must not be empty",
                )
                .with_status(400));
            }
            event.validate()?;
            self.dispatched
                .lock()
                .map_err(|_| lock_err())?
                .push((peer, event));
            Ok(OutcomeState::Pending)
        })
    }

    fn read_peer<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: FederationReadRequest,
    ) -> BoxFuture<'a, Result<FederationReadResponse, ProblemDetails>> {
        let policy_epoch = ctx.policy_epoch;
        Box::pin(async move {
            if request.federation_token.trim().is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.unauthenticated",
                    "missing federation token",
                )
                .with_status(401));
            }
            Ok(FederationReadResponse {
                peer_id: request.peer_id,
                data: Value::Object(serde_json::Map::new()),
                remote_policy_epoch: policy_epoch,
            })
        })
    }
}
