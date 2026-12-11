use super::*;
use aifina_ports::EgressHttpMethod;
use std::collections::BTreeMap;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

struct TestStore {
    state: Mutex<DeliveryState>,
}

impl DeliveryClaimStore for TestStore {
    fn inspect<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _item_id: &'a PrefixedUlid,
    ) -> BoxFuture<'a, Result<DeliveryState, ProblemDetails>> {
        Box::pin(async {
            let guard = self.state.lock().map_err(|_| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "lock poisoned")
            })?;
            Ok(guard.clone())
        })
    }

    fn claim<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _item_id: &'a PrefixedUlid,
        claim_token: &'a str,
        _now_utc_ms: i64,
    ) -> BoxFuture<'a, Result<ClaimOutcome, ProblemDetails>> {
        let token = claim_token.to_owned();
        Box::pin(async move {
            let mut guard = self.state.lock().map_err(|_| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "lock poisoned")
            })?;
            match guard.clone() {
                DeliveryState::Queued => {
                    *guard = DeliveryState::ClaimedAwaitingAck {
                        claim_token: Some(token),
                    };
                    Ok(ClaimOutcome::Acquired)
                }
                DeliveryState::ClaimedAwaitingAck { .. } => Ok(ClaimOutcome::AlreadyClaimed),
                DeliveryState::Acknowledged(r) => Ok(ClaimOutcome::AlreadyAcknowledged(r)),
                DeliveryState::DeadLettered { reason } => Err(ProblemDetails::from_code(
                    "aifina.conflict.revision_mismatch",
                    reason,
                )
                .with_status(409)),
            }
        })
    }

    fn acknowledge<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _item_id: &'a PrefixedUlid,
        receipt: &'a DeliveryReceipt,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let receipt = receipt.clone();
        Box::pin(async move {
            let mut guard = self.state.lock().map_err(|_| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "lock poisoned")
            })?;
            *guard = DeliveryState::Acknowledged(receipt);
            Ok(())
        })
    }
}

struct TestEgress {
    sends: AtomicUsize,
    lookups: AtomicUsize,
    receipt_on_lookup: Mutex<Option<EgressResponse>>,
}

impl EgressPort for TestEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        _request: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(EgressResponse {
                status_code: 200,
                headers: BTreeMap::from([(
                    "X-Delivery-Receipt-Id".to_owned(),
                    "rcpt_send_1".to_owned(),
                )]),
                body_bytes: br#"{"ok":true}"#.to_vec(),
            })
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        _org: &'a OrgId,
        _delivery_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            let guard = self.receipt_on_lookup.lock().map_err(|_| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "lock poisoned")
            })?;
            Ok(guard.clone())
        })
    }
}

#[tokio::test]
async fn fenced_delivery_reconciles_crash_without_duplicate_send()
-> Result<(), Box<dyn std::error::Error>> {
    let org = OrgId::generate();
    let item_id = PrefixedUlid::generate("evt")?;
    let item = FencedDeliveryItem {
        org_id: org.clone(),
        item_id,
        delivery_key: "org/evt_1".into(),
        request: EgressRequest {
            org_id: org,
            connector_key: "partner_webhook".into(),
            method: EgressHttpMethod::Post,
            target_uri: "https://example.invalid/events".into(),
            headers: BTreeMap::new(),
            body_bytes: Some(br#"{"v":1}"#.to_vec()),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: None,
        },
    };

    // 1. Queued -> Claim -> Send -> Acknowledge
    let store = TestStore {
        state: Mutex::new(DeliveryState::Queued),
    };
    let egress = TestEgress {
        sends: AtomicUsize::new(0),
        lookups: AtomicUsize::new(0),
        receipt_on_lookup: Mutex::new(None),
    };
    let engine = FencedDeliveryEngine::new(&store, &egress);
    let out = engine.deliver(&item, "claim_1", 10_000).await?;
    assert!(
        matches!(out, DeliveryOutcome::Delivered(ref r) if r.provider_receipt_id == "rcpt_send_1")
    );
    assert_eq!(egress.sends.load(Ordering::SeqCst), 1);

    // 2. Subsequent call short-circuits with zero network I/O
    let replay = engine.deliver(&item, "claim_2", 10_001).await?;
    assert!(matches!(replay, DeliveryOutcome::AlreadyAcknowledged(_)));
    assert_eq!(egress.sends.load(Ordering::SeqCst), 1);

    // 3. Simulated crash after Claim: lookup missing -> 409 conflict, 0 duplicate send!
    let crashed_store = TestStore {
        state: Mutex::new(DeliveryState::ClaimedAwaitingAck {
            claim_token: Some("old".into()),
        }),
    };
    let crashed_egress = TestEgress {
        sends: AtomicUsize::new(0),
        lookups: AtomicUsize::new(0),
        receipt_on_lookup: Mutex::new(None),
    };
    let crashed_engine = FencedDeliveryEngine::new(&crashed_store, &crashed_egress);
    let err = crashed_engine.deliver(&item, "claim_3", 10_002).await;
    assert!(err.is_err());
    assert_eq!(crashed_egress.sends.load(Ordering::SeqCst), 0);
    assert_eq!(crashed_egress.lookups.load(Ordering::SeqCst), 1);

    // 4. Lookup finds receipt -> reconciles & acknowledges without re-sending!
    {
        let mut slot = crashed_egress
            .receipt_on_lookup
            .lock()
            .map_err(|_| "lock poisoned")?;
        *slot = Some(EgressResponse {
            status_code: 200,
            headers: BTreeMap::new(),
            body_bytes: br#"{"deliveryReceiptId":"rcpt_reconciled"}"#.to_vec(),
        });
    }
    let reconciled = crashed_engine.deliver(&item, "claim_4", 10_003).await?;
    assert!(matches!(
        reconciled,
        DeliveryOutcome::Reconciled(ref r) if r.provider_receipt_id == "rcpt_reconciled"
    ));
    assert_eq!(crashed_egress.sends.load(Ordering::SeqCst), 0);
    assert_eq!(crashed_egress.lookups.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn circuit_breaker_opens_and_half_opens_deterministically() {
    let mut cb = CircuitBreaker::new(2, 30_000);
    assert!(cb.check_admitted(1_000).is_ok());
    cb.record_failure(1_000);
    assert!(cb.check_admitted(1_001).is_ok());
    cb.record_failure(2_000);
    assert!(cb.check_admitted(31_999).is_err());
    assert!(cb.check_admitted(32_000).is_ok());
    cb.record_success();
    assert!(cb.check_admitted(32_001).is_ok());
}
