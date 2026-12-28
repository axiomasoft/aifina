//! Strictly read-only, fixed-watermark comparison pass (B3) with zero ACK and zero writes.
use super::*;
use aifina_bridges::finbridge::{FactValidator, billium::BilliumRouteProfile};

/// One verified, unmodified signed page collected during a read-only comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedComparisonPage {
    /// Exact GET target path and query used for this response.
    pub target: String,
    /// Requested exclusive starting cursor.
    pub after_cursor: i64,
    /// Producer-signed inclusive through cursor.
    pub through_cursor: i64,
    /// Requested page size (1..=100).
    pub limit: u8,
    /// Unmodified signed response body.
    pub body: String,
    /// Donor wire signature header.
    pub signature: String,
}

/// Result of comparing `(start_exclusive, upper_bound]` without writes or ACK requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparisonSnapshot {
    /// Exclusive starting cursor `P` (or proven import start minus one).
    pub start_exclusive: i64,
    /// Inclusive fixed upper bound `H`.
    pub upper_bound: i64,
    /// Route profile used for every GET request in this comparison pass.
    pub route_profile: BilliumRouteProfile,
    /// Ordered cursors collected strictly inside `(start_exclusive, upper_bound]`.
    pub cursors: Vec<i64>,
    /// Verified signed pages strictly within `(start_exclusive, upper_bound]`.
    pub verified_pages: Vec<VerifiedComparisonPage>,
    /// Untouched signed pages that crossed `upper_bound` (kept outside the comparison).
    pub overflow_pages: Vec<VerifiedComparisonPage>,
    /// Always zero: comparison never sends ACK requests.
    pub acks_sent: usize,
    /// Always zero: comparison never writes to the working ledger or command bus.
    pub writes_sent: usize,
}

/// Sequence or watermark error detected before any accounting calculation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComparisonError {
    /// Invalid `(start_exclusive, upper_bound, limit)` parameters.
    InvalidBounds {
        /// Requested exclusive starting cursor.
        start_exclusive: i64,
        /// Requested inclusive upper bound.
        upper_bound: i64,
    },
    /// The producer returned an empty page before reaching `upper_bound`.
    EmptyBeforeWatermark {
        /// Cursor after which the empty page was returned.
        after: i64,
        /// Expected inclusive upper bound.
        upper_bound: i64,
    },
    /// Cursors were duplicated or out of strictly increasing order (e.g. 43 before 42).
    OutOfOrder {
        /// Previous cursor in the sequence.
        previous: i64,
        /// Out-of-order cursor observed.
        got: i64,
    },
    /// A known expected cursor was missing from the observed sequence.
    MissingCursor {
        /// Expected cursor from the reference sequence.
        expected: i64,
        /// Cursor actually observed (or `None` if truncated).
        got: Option<i64>,
    },
    /// A page still crossed `upper_bound` even at `limit = 1`.
    CannotIsolateUpperBound {
        /// Cursor after which the request was issued.
        after: i64,
        /// Fixed inclusive upper bound.
        upper_bound: i64,
        /// First returned cursor above `upper_bound`.
        got: i64,
    },
    /// Authorization, transport, signature, or contract failure.
    Problem(Box<ProblemDetails>),
}

impl From<ProblemDetails> for ComparisonError {
    fn from(value: ProblemDetails) -> Self {
        Self::Problem(Box::new(value))
    }
}

/// Verify that two ordered cursor sequences match exactly before any calculation.
pub fn verify_sequence_parity(expected: &[i64], actual: &[i64]) -> Result<(), ComparisonError> {
    for (idx, &exp) in expected.iter().enumerate() {
        match actual.get(idx).copied() {
            Some(got) if got == exp => {}
            Some(got) if idx > 0 && got <= actual[idx - 1] => {
                return Err(ComparisonError::OutOfOrder {
                    previous: actual[idx - 1],
                    got,
                });
            }
            Some(got) if got > exp => {
                return Err(ComparisonError::MissingCursor {
                    expected: exp,
                    got: Some(got),
                });
            }
            Some(got) => {
                return Err(ComparisonError::OutOfOrder { previous: exp, got });
            }
            None => {
                return Err(ComparisonError::MissingCursor {
                    expected: exp,
                    got: None,
                });
            }
        }
    }
    if let Some(&extra) = actual.get(expected.len()) {
        return Err(ComparisonError::OutOfOrder {
            previous: expected.last().copied().unwrap_or(0),
            got: extra,
        });
    }
    Ok(())
}

impl Subscription {
    /// Read `(start_exclusive, upper_bound]` strictly read-only with zero ACKs and zero writes.
    ///
    /// Even if the live worker has a pending ACK, this method never reads `CommandBus`,
    /// never calls `acknowledge()`, and never truncates a signed producer response that
    /// crosses `upper_bound`: overflow pages are stored verbatim in `overflow_pages` and
    /// retried from the previous cursor with a smaller `limit` down to `1`.
    pub async fn compare_to_watermark(
        &self,
        state: &ApiState,
        route_profile: BilliumRouteProfile,
        start_exclusive: i64,
        upper_bound: i64,
        initial_limit: u8,
    ) -> Result<ComparisonSnapshot, ComparisonError> {
        if start_exclusive < 0
            || upper_bound < start_exclusive
            || !(1..=100).contains(&initial_limit)
        {
            return Err(ComparisonError::InvalidBounds {
                start_exclusive,
                upper_bound,
            });
        }
        let validator = FactValidator::for_profile(&self.service.source.profile)
            .map_err(|e| invalid(e.to_string()))?;
        let mut cursor = start_exclusive;
        let mut limit = initial_limit;
        let mut cursors = Vec::new();
        let mut verified_pages = Vec::new();
        let mut overflow_pages = Vec::new();

        while cursor < upper_bound {
            self.authorize(state)?;
            let target = route_profile
                .facts_target(&self.service.source.source.seller_ref, cursor, limit)
                .map_err(|e| invalid(e.to_string()))?;
            let mut wire = self.service.source.request_envelope();
            wire.insert("method", "GET");
            wire.insert("target", &target);
            let (body, signature, _) = self
                .exchange(state, EgressHttpMethod::Get, &target, wire)
                .await?;
            self.authorize(state)?;

            let collection = SignedCollection {
                after: cursor,
                limit,
                body: body.clone(),
                signature: signature.clone(),
                manifest: None,
            };
            let members = match validator.inspect_collection(&self.service.source, &collection) {
                Ok(m) => m,
                Err(err) => {
                    if let Some((prev, got)) = detect_out_of_order(&body, cursor) {
                        return Err(ComparisonError::OutOfOrder {
                            previous: prev,
                            got,
                        });
                    }
                    return Err(invalid(err.to_string()).into());
                }
            };
            let mut through = cursor;
            for member in &members {
                if member.cursor <= through {
                    return Err(ComparisonError::OutOfOrder {
                        previous: through,
                        got: member.cursor,
                    });
                }
                if let Err(err) = &member.delivery {
                    return Err(invalid(err.to_string()).into());
                }
                through = member.cursor;
            }
            let page = VerifiedComparisonPage {
                target,
                after_cursor: cursor,
                through_cursor: through,
                limit,
                body,
                signature,
            };
            if members.is_empty() {
                return Err(ComparisonError::EmptyBeforeWatermark {
                    after: cursor,
                    upper_bound,
                });
            }
            if through > upper_bound {
                let first_over = members
                    .iter()
                    .find(|m| m.cursor > upper_bound)
                    .map_or(through, |m| m.cursor);
                // Keep the full untouched signed response outside the comparison range.
                overflow_pages.push(page);
                if limit == 1 {
                    return Err(ComparisonError::CannotIsolateUpperBound {
                        after: cursor,
                        upper_bound,
                        got: first_over,
                    });
                }
                limit = (limit / 2).max(1);
                continue;
            }
            for member in members {
                cursors.push(member.cursor);
            }
            verified_pages.push(page);
            cursor = through;
            limit = initial_limit;
        }

        Ok(ComparisonSnapshot {
            start_exclusive,
            upper_bound,
            route_profile,
            cursors,
            verified_pages,
            overflow_pages,
            acks_sent: 0,
            writes_sent: 0,
        })
    }
}

fn detect_out_of_order(body: &str, after: i64) -> Option<(i64, i64)> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let facts = parsed["facts"].as_array()?;
    let mut prev = after;
    for fact in facts {
        let cursor = fact["cursorSeq"].as_str()?.parse::<i64>().ok()?;
        if cursor <= prev {
            return Some((prev, cursor));
        }
        prev = cursor;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_bridges::finbridge::TrustedSource;
    use aifina_core::{OrgId, TenantId};
    use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EgressResponse};
    use aifina_store_sqlite::adapters::finbridge::fixtures::{facts::signed_payload, service};
    use ed25519_dalek::SigningKey;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PanicWriteBus(AtomicUsize);
    impl CommandBus for PanicWriteBus {
        fn dispatch<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            env: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            self.0.fetch_add(1, Ordering::AcqRel);
            panic!(
                "comparison must never dispatch CommandBus write: {}",
                env.command_key
            );
        }
    }

    struct CompareEgress {
        donor_key: SigningKey,
        seller: String,
        stream: Vec<i64>,
        override_pages: Option<Vec<Vec<i64>>>,
        call_idx: AtomicUsize,
        post_count: AtomicUsize,
        targets: Mutex<Vec<String>>,
    }

    impl CompareEgress {
        fn fact(&self, cursor: i64) -> Value {
            let signed = aifina_store_sqlite::adapters::finbridge::fixtures::facts::signed_fact(
                &self.donor_key,
                0,
                0,
                |f| {
                    f["cursorSeq"] = json!(cursor.to_string());
                    f["sellerRef"] = json!(self.seller);
                    aifina_store_sqlite::adapters::finbridge::fixtures::facts::change_identity(
                        f,
                        &format!("pay_01JEF901A2B3C4D5E6F7G8{cursor:04}"),
                    );
                },
            );
            serde_json::from_str(signed["body"].as_str().unwrap()).unwrap()
        }
    }

    impl EgressPort for CompareEgress {
        fn send_signed_or_pinned_request<'a>(
            &'a self,
            req: &'a EgressRequest,
        ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
            Box::pin(async move {
                if req.method != EgressHttpMethod::Get || req.target_uri.contains("/cursors/ack") {
                    self.post_count.fetch_add(1, Ordering::AcqRel);
                    panic!(
                        "comparison must never send POST/ACK: {:?} {}",
                        req.method, req.target_uri
                    );
                }
                self.targets.lock().await.push(req.target_uri.clone());
                let url = Url::parse(&req.target_uri).unwrap();
                let mut after = 0i64;
                let mut limit = 1u8;
                for (k, v) in url.query_pairs() {
                    if k == "afterCursor" {
                        after = v.parse().unwrap();
                    } else if k == "limit" {
                        limit = v.parse().unwrap();
                    }
                }
                let selected: Vec<i64> = if let Some(pages) = &self.override_pages {
                    let i = self.call_idx.fetch_add(1, Ordering::AcqRel);
                    pages[i].clone()
                } else {
                    self.stream
                        .iter()
                        .copied()
                        .filter(|&c| c > after)
                        .take(usize::from(limit))
                        .collect()
                };
                let through = selected.last().copied().unwrap_or(after);
                let facts: Vec<Value> = selected.into_iter().map(|c| self.fact(c)).collect();
                let page = json!({
                    "schema": "finbridge.accounting.page.v1",
                    "tenantRef": "tenant",
                    "subscriberRef": "accounting",
                    "installationRef": "inst_cloud_ru1",
                    "environment": "prod",
                    "sellerRef": self.seller,
                    "afterCursor": after.to_string(),
                    "throughCursor": through.to_string(),
                    "limit": limit,
                    "count": facts.len(),
                    "facts": facts,
                });
                let signed = signed_payload(&self.donor_key, 0, &page);
                Ok(EgressResponse {
                    status_code: 200,
                    headers: [(
                        SIGNATURE.into(),
                        signed["signature"].as_str().unwrap().into(),
                    )]
                    .into(),
                    body_bytes: canonicalize_jcs_bytes(&page).unwrap(),
                })
            })
        }
    }

    fn setup_sub(
        egress: Arc<CompareEgress>,
    ) -> (Arc<ApiState>, Arc<Subscription>, Arc<PanicWriteBus>) {
        let donor_key = egress.donor_key.clone();
        let mut ctx = TenantCtx {
            tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            actor_id: aifina_core::ActorId::from_parts(1_700_000_000_000, 0, 1),
            actor_kind: aifina_core::ActorKind::Service,
            session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 1),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let mut svc = service(&ctx, &donor_key);
        let svc_mut = Arc::get_mut(&mut svc).unwrap();
        svc_mut.source.source = TrustedSource {
            org_id: ctx.org_id.clone(),
            installation_ref: "inst_cloud_ru1".into(),
            environment: "prod".into(),
            seller_ref: egress.seller.clone(),
            keys: [("billing".into(), donor_key.verifying_key())].into(),
        };
        ctx.actor_id = svc.actor.clone();
        ctx.active_role_id = svc.role.clone();
        let transport = FinBridgeTransport::new(
            "https://subledger.test",
            "ab".repeat(32),
            "billing".into(),
            SigningKey::from_bytes(&[1; 32]),
            egress,
        )
        .unwrap();
        let sub = Arc::new(Subscription::new(svc, ctx, transport, 2).unwrap());
        let bus = Arc::new(PanicWriteBus(AtomicUsize::new(0)));
        let mut state = ApiState::new(crate::ApiConfig::default(), CancellationToken::new());
        state.command_bus = bus.clone();
        state
            .wire_verifying_keys
            .insert("billing".into(), donor_key.verifying_key());
        state.finbridge.push(sub.clone());
        (Arc::new(state), sub, bus)
    }

    #[tokio::test]
    async fn read_only_comparison_isolates_h43_with_zero_ack_and_zero_writes() {
        let donor_key = SigningKey::from_bytes(&[13; 32]);
        let old_egress = Arc::new(CompareEgress {
            donor_key: donor_key.clone(),
            seller: "seller_example_ooo".into(),
            stream: vec![41, 42, 43, 44],
            override_pages: None,
            call_idx: AtomicUsize::new(0),
            post_count: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        });
        let (old_state, old_sub, old_bus) = setup_sub(old_egress.clone());
        let old_snap = old_sub
            .compare_to_watermark(&old_state, BilliumRouteProfile::LegacyAifinaV1, 40, 43, 1)
            .await
            .unwrap();
        assert_eq!(old_snap.cursors, vec![41, 42, 43]);
        assert!(old_snap.overflow_pages.is_empty());
        assert_eq!((old_snap.acks_sent, old_snap.writes_sent), (0, 0));
        assert_eq!(old_bus.0.load(Ordering::Acquire), 0);
        assert_eq!(old_egress.post_count.load(Ordering::Acquire), 0);

        let new_egress = Arc::new(CompareEgress {
            donor_key,
            seller: "seller_example_ooo".into(),
            stream: vec![41, 42, 43, 44],
            override_pages: None,
            call_idx: AtomicUsize::new(0),
            post_count: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        });
        let (new_state, new_sub, new_bus) = setup_sub(new_egress.clone());
        let new_snap = new_sub
            .compare_to_watermark(
                &new_state,
                BilliumRouteProfile::SellerAccountingV1,
                40,
                43,
                2,
            )
            .await
            .unwrap();
        assert_eq!(new_snap.cursors, vec![41, 42, 43]);
        assert_eq!(new_snap.overflow_pages.len(), 1);
        assert!(
            new_snap.overflow_pages[0]
                .body
                .contains("\"cursorSeq\":\"44\"")
        );
        assert_eq!((new_snap.acks_sent, new_snap.writes_sent), (0, 0));
        assert_eq!(new_bus.0.load(Ordering::Acquire), 0);
        assert_eq!(new_egress.post_count.load(Ordering::Acquire), 0);
        assert_eq!(
            *new_egress.targets.lock().await,
            vec![
                "https://subledger.test/billium/v1/sellers/seller_example_ooo/accounting/facts?afterCursor=40&limit=2",
                "https://subledger.test/billium/v1/sellers/seller_example_ooo/accounting/facts?afterCursor=42&limit=2",
                "https://subledger.test/billium/v1/sellers/seller_example_ooo/accounting/facts?afterCursor=42&limit=1",
            ]
        );
        verify_sequence_parity(&old_snap.cursors, &new_snap.cursors).unwrap();
    }

    #[tokio::test]
    async fn comparison_detects_missing_swapped_empty_and_accepts_proven_import_start() {
        let donor_key = SigningKey::from_bytes(&[13; 32]);

        // Missing known 42 -> caught before accounting calculation.
        let missing_egress = Arc::new(CompareEgress {
            donor_key: donor_key.clone(),
            seller: "seller_example_ooo".into(),
            stream: vec![41, 43],
            override_pages: None,
            call_idx: AtomicUsize::new(0),
            post_count: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        });
        let (st, sub, _) = setup_sub(missing_egress);
        let snap = sub
            .compare_to_watermark(&st, BilliumRouteProfile::SellerAccountingV1, 40, 43, 2)
            .await
            .unwrap();
        assert_eq!(
            verify_sequence_parity(&[41, 42, 43], &snap.cursors),
            Err(ComparisonError::MissingCursor {
                expected: 42,
                got: Some(43)
            })
        );

        // Swapped 43 and 42 -> caught immediately.
        let swapped_egress = Arc::new(CompareEgress {
            donor_key: donor_key.clone(),
            seller: "seller_example_ooo".into(),
            stream: Vec::new(),
            override_pages: Some(vec![vec![41, 43, 42]]),
            call_idx: AtomicUsize::new(0),
            post_count: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        });
        let (st, sub, _) = setup_sub(swapped_egress);
        assert_eq!(
            sub.compare_to_watermark(&st, BilliumRouteProfile::SellerAccountingV1, 40, 43, 3)
                .await,
            Err(ComparisonError::OutOfOrder {
                previous: 43,
                got: 42
            })
        );

        // Empty before H -> caught immediately.
        let empty_egress = Arc::new(CompareEgress {
            donor_key: donor_key.clone(),
            seller: "seller_example_ooo".into(),
            stream: Vec::new(),
            override_pages: None,
            call_idx: AtomicUsize::new(0),
            post_count: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        });
        let (st, sub, _) = setup_sub(empty_egress);
        assert_eq!(
            sub.compare_to_watermark(&st, BilliumRouteProfile::SellerAccountingV1, 40, 43, 2)
                .await,
            Err(ComparisonError::EmptyBeforeWatermark {
                after: 40,
                upper_bound: 43
            })
        );

        // Proven import start 41 (no fabricated position 1 required).
        let import_egress = Arc::new(CompareEgress {
            donor_key: donor_key.clone(),
            seller: "seller_example_ooo".into(),
            stream: vec![41, 42, 43],
            override_pages: None,
            call_idx: AtomicUsize::new(0),
            post_count: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        });
        let (st, sub, _) = setup_sub(import_egress);
        let imported = sub
            .compare_to_watermark(&st, BilliumRouteProfile::SellerAccountingV1, 40, 43, 2)
            .await
            .unwrap();
        assert_eq!(imported.cursors, vec![41, 42, 43]);

        // Unisolatable upper bound even at limit=1.
        let over_egress = Arc::new(CompareEgress {
            donor_key,
            seller: "seller_example_ooo".into(),
            stream: vec![44],
            override_pages: None,
            call_idx: AtomicUsize::new(0),
            post_count: AtomicUsize::new(0),
            targets: Mutex::new(Vec::new()),
        });
        let (st, sub, _) = setup_sub(over_egress);
        assert_eq!(
            sub.compare_to_watermark(&st, BilliumRouteProfile::SellerAccountingV1, 42, 43, 1)
                .await,
            Err(ComparisonError::CannotIsolateUpperBound {
                after: 42,
                upper_bound: 43,
                got: 44
            })
        );
    }
}
