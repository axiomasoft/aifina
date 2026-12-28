//! Apply or re-evaluate evidence on the command bus transaction.
use super::{
    service::{self, CACHE_MISS, SignedDelivery, admission_error, outcome},
    *,
};
use aifina_bridges::finbridge::*;
use futures_util::FutureExt;
use aifina_core::canonicalize_jcs_string;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Replay {
    opening: String,
    #[serde(rename = "attempt")]
    _attempt: aifina_core::CommandReceiptId,
}

/// Native bus dispatch on the original reserved writer.
pub fn write_local(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String> {
    async {
        let mut store = FinBridgeStore::bind(
            super::super::tax::transaction::Transaction(tx.conn().map_err(invalid)?),
            ctx,
        )
        .await?;
        store.apply(ctx, key, raw, now).await
    }
    .now_or_never()
    .ok_or_else(|| invalid("SQLite admission yielded"))?
}

impl<D: JournalTx> FinBridgeStore<D> {
    /// Dispatch an authenticated internal mutation on an already scoped transaction.
    pub async fn apply(
        &mut self,
        ctx: &TenantCtx,
        key: &str,
        raw: &str,
        now: i64,
    ) -> Result<String> {
        let source = service::current(ctx, key)?;
        if service::CACHE_ONLY.try_with(|()| ()).is_ok() {
            return Err(ProblemDetails::from_code(
                CACHE_MISS,
                "legacy receipt not found",
            ));
        }
        if key == service::CONFIGURE {
            return self.configure(&source, ctx, raw, now).await;
        }
        if key == service::OWNER_CONTROL {
            return self.owner_control(&source, raw, now).await;
        }
        if key == service::RECONCILE {
            return self.reconcile_checkpoint(&source, raw, now).await;
        }
        if key == service::RETAIN {
            return self.retain(&source, ctx, raw, now).await;
        }
        let mut linked = Vec::new();
        let (mut proof, replay): (SignedDelivery, _) = match key {
            service::INGEST => (service::command(ctx, raw)?, None),
            service::WAKEUP => return self.wakeup(&source, raw, now).await,
            service::CONFIRM => {
                let proof = super::delivery::AckEvidence::decode(
                    &source.source,
                    &serde_json::from_str(raw).map_err(invalid)?,
                )?;
                let stream = self.lock_stream(&source).await?;
                self.verify_active_owner(Some(&stream), &source).await?;
                let pending = self
                    .progress(&stream)
                    .await?
                    .ok_or_else(|| invalid("missing progress"))?
                    .pending;
                if pending != proof.cursor {
                    return Err(invalid("receipt does not confirm the pending ACK"));
                }
                self.confirm_ack(&stream, proof.cursor, raw).await?;
                return outcome(&stream, "CONFIRMED");
            }
            service::RECOGNIZE => {
                let stream = self.lock_stream(&source).await?;
                self.verify_active_owner(Some(&stream), &source).await?;
                return self
                    .recognize(
                        ctx,
                        &stream,
                        serde_json::from_str(raw).map_err(invalid)?,
                        now,
                    )
                    .await;
            }
            service::REPLAY => {
                let stream = self.lock_stream(&source).await?;
                self.verify_active_owner(Some(&stream), &source).await?;
                let Replay { opening, .. } = serde_json::from_str(raw).map_err(invalid)?;
                self.db.lock(self.scope.org_id.as_str(), &opening).await?;
                let rows = self.opening_deliveries(&stream, &opening).await?;
                let (first, rest) = rows
                    .split_first()
                    .ok_or_else(|| invalid("opening outside subscription"))?;
                for row in rest {
                    let other: SignedDelivery =
                        serde_json::from_str(&row["signature_evidence_jcs"]).map_err(invalid)?;
                    linked.push(
                        other
                            .admit_indexed(&source.source)
                            .map_err(admission_error)?,
                    );
                }
                (
                    serde_json::from_str(&first["signature_evidence_jcs"]).map_err(invalid)?,
                    Some((stream, opening)),
                )
            }
            _ => return Err(invalid("unknown internal mutation")),
        };
        // A legacy refusal historically created no stream. Serialize the empty-stream
        // lookup with creation, then use the installed stream lock for every occupied slot.
        let mut slot = None;
        if replay.is_none() {
            self.lock_binding(&source).await?;
            let stream = self.existing_stream(&source).await?;
            if let Some(id) = &stream {
                self.db.lock(self.scope.org_id.as_str(), id).await?;
                slot = self.slot(id, ctx).await?;
            }
            self.verify_active_owner(stream.as_deref(), &source).await?;
            if let Some(slot) = &slot {
                slot.check(&mut proof)?;
            } else {
                let old = self
                    .legacy_selection(stream.as_deref(), &source, ctx, D::STANDALONE)
                    .await?;
                if old.is_some() {
                    return Err(invalid("unfinished legacy selection").with_status(409));
                }
                if !matches!(proof, SignedDelivery::Single { .. }) {
                    return Err(invalid("collection must be retained before apply"));
                }
            }
        }
        let indexed = replay.is_some()
            || (slot.is_some()
                && service::SELECTION
                    .try_with(|input| matches!(input, retained::Input::Historical(_)))
                    .unwrap_or(false));
        let admitted = if indexed {
            proof.admit_indexed(&source.source)
        } else {
            proof.admit(&source.source)
        };
        let member = match admitted.map_err(admission_error) {
            Ok(member) => member,
            Err(error) if service::authenticated_refusal(&error) =>
                return canonicalize_jcs_string(&serde_json::json!({"aggregateId":ctx.org_id, "outcome":error.code,"evidence":proof})).map_err(invalid),
            Err(error) => return Err(error),
        };
        let fact = match member.record() {
            DeliveryRecord::Known(f) => Some(f.as_ref()),
            DeliveryRecord::Opaque(_) => None,
            DeliveryRecord::OutsideLedger(_, _) => {
                // The internal command receipt retains original bytes and signature even on refusal.
                return canonicalize_jcs_string(&serde_json::json!({"aggregateId":ctx.org_id,"outcome":"REFUSED_GL_RANGE","evidence":proof})).map_err(invalid);
            }
        };
        if let Some(f) = fact {
            exposure::authorize(ctx, f.details().fact_type)?;
        }
        let (stream, opening) = match replay {
            Some((stream, opening)) => (stream, Some(opening)),
            None => (self.lock_stream(&source).await?, None),
        };
        self.verify_active_owner(Some(&stream), &source).await?;
        let mut refs = Vec::new();
        if let Some(f) = fact {
            let d = f.details();
            refs.push(d.source_fact_ref.as_str());
            refs.extend(d.original_fact_ref.as_deref());
            refs.extend(d.advance_payment_refs.iter().map(String::as_str));
            refs.extend(
                d.settled_advance_refs
                    .iter()
                    .filter_map(|a| a.source_fact_ref.as_deref()),
            );
        }
        self.claim(refs).await?;
        let p = self
            .progress(&stream)
            .await?
            .ok_or_else(|| invalid("missing progress"))?;
        if let Some(opening) = &opening {
            let open = self.open_at(&stream, p.processed, p.version).await?;
            if !open.iter().any(|r| &r["id"] == opening) {
                return outcome(opening, "ALREADY_RESOLVED");
            }
        } else if p.processed != member.previous() {
            return Err(invalid("stale delivered prefix"));
        }
        let cursor = member.cursor();
        let cutoff = if opening.is_some() {
            p.processed
        } else {
            cursor
        };
        let version = p
            .version
            .checked_add(1)
            .ok_or_else(|| invalid("effects version exhausted"))?;
        let mut discrepancy_source = None;
        let decision = if let Some(f) = fact {
            let s = self.snapshot(ctx, &source, f, now).await?;
            let decision = match &proof {
                _ if s.missing_payment => Ok(ProjectionDecision::Quarantine(
                    QuarantineReason::MissingOriginalFactRef,
                )),
                SignedDelivery::Single {
                    body, signature, ..
                } => project_envelope(
                    &FactValidator::for_profile(&source.source.profile).map_err(invalid)?,
                    &source.source.source,
                    body.as_bytes(),
                    signature,
                    &s,
                ),
                SignedDelivery::Page { .. } | SignedDelivery::Collection { .. } => project(f, &s),
            }
            .map_err(invalid)?;
            if matches!(decision, ProjectionDecision::NoopAlreadyApplied)
                && f.details().fact_type == FactType::PaymentCaptured
            {
                self.verify_capture(
                    f,
                    s.receipt
                        .as_ref()
                        .ok_or_else(|| invalid("missing applied capture"))?,
                )
                .await?;
            }
            for delivery in &linked {
                let DeliveryRecord::Known(other) = delivery.record() else {
                    return Err(invalid("opening member changed classification"));
                };
                if !f.same_economic_content(other)
                    || other.details().source_fact_ref != f.details().source_fact_ref
                {
                    return Err(invalid("opening member has different economic identity"));
                }
                if !s.missing_payment
                    && let ProjectionDecision::Quarantine(reason) =
                        project(other, &s).map_err(invalid)?
                {
                    return outcome(
                        opening
                            .as_deref()
                            .ok_or_else(|| invalid("missing opening"))?,
                        reason.as_str(),
                    );
                }
            }
            discrepancy_source = s.discrepancy_source;
            decision
        } else {
            ProjectionDecision::Quarantine(QuarantineReason::UnknownSchemaVersion)
        };
        let bytes = match member.record() {
            DeliveryRecord::Known(f) | DeliveryRecord::OutsideLedger(f, _) => f.canonical_bytes(),
            DeliveryRecord::Opaque(e) => e.canonical_bytes(),
        };
        let envelope = std::str::from_utf8(bytes).map_err(invalid)?;
        let evidence = canonicalize_jcs_string(&proof).map_err(invalid)?;
        let reference = fact.map(|f| f.details().source_fact_ref.as_str());
        let (state, aggregate, parked) = match decision {
            ProjectionDecision::NoopAlreadyApplied => ("DUPLICATE", stream.clone(), None),
            ProjectionDecision::Quarantine(reason) => {
                if let Some(open) = opening {
                    return outcome(&open, reason.as_str());
                }
                let identity = fact.map_or(QuarantineIdentity::Opaque, |f| {
                    QuarantineIdentity::Economic(
                        &f.details().source_fact_ref,
                        f.economic_content_sha256(),
                    )
                });
                let q = self
                    .open_quarantine(&Quarantine {
                        stream: &stream,
                        cursor,
                        identity,
                        envelope,
                        proof: &evidence,
                        reason: reason.as_str(),
                        adjustments: None,
                        opened_ms: now,
                        version,
                    })
                    .await?;
                ("QUARANTINED", q.clone(), Some(q))
            }
            ProjectionDecision::Planned(mut plan) => {
                let f = fact.ok_or_else(|| invalid("opaque posting"))?;
                let kind = f.details().fact_type;
                let settlement = self
                    .prepare_settlement(ctx, f, &mut plan, &source, now)
                    .await?;
                let discrepancy_key = discrepancy_source.map(|(key, doc)| {
                    plan.dimensions.legal_document = Some(doc);
                    key
                });
                let other = self.prepare_exposure(ctx, f, &mut plan, &source).await?;
                let (group, mut additional) = self
                    .post_fact(ctx, &plan, f, &settlement, discrepancy_key.as_deref(), now)
                    .await?;
                self.apply_exposure(ctx, &plan, other, &group, &mut additional, now)
                    .await?;
                self.settle(ctx, f, &plan, &settlement, &group, &additional, now)
                    .await?;
                let receipt = AppliedReceipt::from(plan.as_ref());
                let capture = if kind == FactType::PaymentCaptured {
                    Some(
                        self.capture(ctx, f, &plan, &group, additional.first(), now)
                            .await?,
                    )
                } else {
                    None
                };
                self.insert_receipt_with_groups(
                    &stream,
                    f,
                    &receipt,
                    group.id.as_str(),
                    &additional,
                    now,
                )
                .await?;
                if let Some(result) = capture
                    && self.verify_capture(f, &receipt).await? != result
                {
                    return Err(invalid("persisted advance differs from register receipt"));
                }
                self.settlement_balances(f, &plan).await?;
                for sealed in std::iter::once(&group).chain(&additional) {
                    self.link_group(&plan.source_fact_ref, sealed, cutoff, version)
                        .await?;
                }
                ("POSTED", group.id.to_string(), None)
            }
        };
        if let Some(q) = opening {
            self.resolve_quarantine(&stream, &q, cutoff, version, now)
                .await?;
        } else {
            self.record_delivery(
                &stream,
                &Delivery {
                    cursor,
                    reference,
                    envelope,
                    proof: &evidence,
                    outcome: state,
                    quarantine: parked.as_deref(),
                },
            )
            .await?;
        }
        self.set_progress(&stream, &p, cutoff, cutoff, version)
            .await?;
        if let Some(slot) = slot {
            self.advance_slot(&stream, slot, cursor).await?;
        }
        outcome(&aggregate, state)
    }
    async fn post_fact(
        &mut self,
        ctx: &TenantCtx,
        plan: &PostingPlan,
        f: &ValidatedFact,
        settlement: &settlement::Settlement,
        discrepancy_key: Option<&str>,
        now: i64,
    ) -> Result<(SealedGroup, Vec<SealedGroup>)> {
        for period in std::iter::once(&plan.target_period).chain(plan.original_period.as_ref()) {
            let live = self.period(period.dates.start()).await?;
            if live.lock_epoch != period.lock_epoch || live.state != period.state {
                return Err(invalid("period epoch changed"));
            }
        }
        if f.details().fact_type == FactType::CreditNoteIssued
            && plan.movements.iter().any(|m| m.is_red_storno)
        {
            return self.credit_storno(ctx, plan, now).await;
        }
        let split = matches!(
            f.details().fact_type,
            FactType::AllocationApplied
                | FactType::AllocationReversed
                | FactType::ExposureOverCapture
        ) || plan
            .movements
            .iter()
            .map(|m| i128::from(m.amount.minor))
            .sum::<i128>()
            > i128::from(aifina_core::MAX_GL_MINOR);
        let (ordinary, extra) = if split {
            plan.movements.split_at(1)
        } else {
            (plan.movements.as_slice(), &[][..])
        };
        let (management_accounts, direction, article) =
            self.journal_dimensions(&plan.dimensions).await?;
        let event = JournalEvent {
            management_accounts: &management_accounts,
            direction,
            article,
            date: plan.posting_date,
            economic: f.details().economic_date,
            dims: &plan.dimensions,
            movements: ordinary,
            valuation: match settlement {
                settlement::Settlement::Credit(source) if source.recognized_expense.minor > 0 => {
                    journal::RevenueValuation::CreditExpense(source.recognized_expense)
                }
                _ => journal::RevenueValuation::None,
            },
            currency: f.details().money.currency,
        };
        let key = &plan.source_fact_ref;
        let primary = if let Some(entry) = settlement.original_entry() {
            let cmd = aifina_ledger::application::red_storno_service::ReverseCommand {
                entry_id: entry.clone(),
                occurred_on: plan.posting_date,
                reason: key.clone(),
                mode: None,
                partial: None,
                tax_period_nu: None,
                vat_period: None,
                vat_sheet_kind: None,
            };
            self.db.reverse(ctx, cmd, key, now).await?
        } else {
            self.db
                .post(ctx, &event, discrepancy_key.unwrap_or(key), now)
                .await?
        };
        let mut additional = Vec::new();
        if let Some(obs) = &plan.observation {
            additional.push(
                self.db
                    .post(
                        ctx,
                        &JournalEvent {
                            movements: std::slice::from_ref(&obs.movement),
                            ..event
                        },
                        &format!("{key}:observation"),
                        now,
                    )
                    .await?,
            );
        } else if !extra.is_empty() && f.details().fact_type != FactType::ExposureOverCapture {
            additional.push(
                self.db
                    .post(
                        ctx,
                        &JournalEvent {
                            movements: extra,
                            ..event
                        },
                        &format!("{key}:advance-vat"),
                        now,
                    )
                    .await?,
            );
        }
        Ok((primary, additional))
    }
}
