//! One authenticated selection per scoped stream. The transaction owns its successor.
use super::{service::*, *};
use aifina_bridges::finbridge::{CollectionMember, DeliveryRecord, FactValidator};
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize)]
struct Evidence {
    collection: SignedCollection,
    grant: String,
    positions: Vec<String>,
    refusal: Option<Refusal>,
}
#[derive(Serialize, Deserialize)]
struct Refusal {
    index: usize,
    previous: String,
    cursor: String,
    reason: String,
}

pub(super) struct Slot {
    evidence: Evidence,
    digest: String,
    index: usize,
}

fn conflict(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.retained_conflict", detail).with_status(409)
}

impl Slot {
    pub(super) fn resume(self, ctx: &TenantCtx) -> Result<Value> {
        if self.evidence.grant != grant(ctx)? {
            return Err(denied());
        }
        Ok(json!({"collection":self.evidence.collection, "index":self.index}))
    }

    pub(super) fn check(&self, ctx: &TenantCtx, proof: &mut SignedDelivery) -> Result<()> {
        if self.evidence.grant != grant(ctx)? {
            return Err(denied());
        }
        let collection = &self.evidence.collection;
        let exact = match proof {
            SignedDelivery::Collection {
                collection: c,
                index,
                ..
            } => c == collection && *index == self.index,
            SignedDelivery::Page {
                after,
                body,
                signature,
                index,
            } => {
                collection.manifest.is_none()
                    && *after == collection.after
                    && body == &collection.body
                    && signature == &collection.signature
                    && *index == self.index
            }
            SignedDelivery::Single { .. } => false,
        };
        if !exact {
            return Err(conflict("ingest differs from the retained successor"));
        }
        if let Some(refusal) = &self.evidence.refusal
            && self.index >= refusal.index
        {
            return Err(conflict(&refusal.reason));
        }
        if matches!(proof, SignedDelivery::Page { .. }) {
            *proof = SignedDelivery::Collection {
                collection: collection.clone(),
                grant: Some(self.evidence.grant.clone()),
                index: self.index,
            };
        }
        Ok(())
    }
}

pub(super) fn inspect(
    source: &Service,
    collection: &SignedCollection,
) -> Result<Vec<CollectionMember>> {
    FactValidator::new()
        .map_err(invalid)?
        .inspect_collection(&source.source, collection)
        .map_err(admission_error)
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    // Before the slot existed, a GL refusal reserved the predecessor in the
    // bus receipt. Recover the signed collection even if the next GET would omit it.
    pub(super) async fn legacy_selection(
        &mut self,
        stream: &str,
        source: &Service,
        ctx: &TenantCtx,
        processed: i64,
        local: bool,
    ) -> Result<Option<SignedCollection>> {
        // A pre-upgrade crash could leave only the last committed WORM proof
        // carrying the rest of its signed selection.
        if processed > 0
            && let Some(row) = self.delivery(stream, processed).await?
        {
            let raw: Value =
                serde_json::from_str(&row["signature_evidence_jcs"]).map_err(invalid)?;
            if raw["collection"]["after"].is_number() {
                let proof = serde_json::from_value(raw).map_err(invalid)?;
                if let SignedDelivery::Collection {
                    collection,
                    grant: old,
                    index,
                } = proof
                {
                    let members = inspect(source, &collection)?;
                    if members.get(index).is_none_or(|m| m.cursor != processed) {
                        return Err(invalid("invalid historical member"));
                    }
                    if index + 1 < members.len() {
                        if old.as_deref() != Some(&grant(ctx)?) {
                            return Err(denied());
                        }
                        return Ok(Some(collection));
                    }
                }
            }
        }
        if processed > aifina_core::IJSON_MAX_SAFE_INT {
            return Ok(None);
        }
        let key = source
            .envelope(
                ctx,
                INGEST,
                Value::Null,
                Some(json!({"previous":processed})),
            )?
            .idempotency_key;
        let sql = if local {
            include_str!("../../../sql/finbridge/legacy_refusal_sqlite.sql")
        } else {
            include_str!("../../../sql/finbridge/legacy_refusal_pg.sql")
        };
        let row = self.rows(sql, [stream.into(), key.into()]).await?.pop();
        let Some(row) = row else { return Ok(None) };
        let receipt: Value = serde_json::from_str(
            row.get("result")
                .ok_or_else(|| conflict("unresolved legacy receipt"))?,
        )
        .map_err(invalid)?;
        if receipt["outcome"] != "REFUSED_GL_RANGE" {
            return Err(conflict("unexpected legacy successor receipt"));
        }
        let proof = serde_json::from_value(receipt["evidence"].clone()).map_err(invalid)?;
        let SignedDelivery::Collection {
            collection,
            grant: old,
            ..
        } = proof
        else {
            return Err(invalid("missing legacy collection"));
        };
        if old.as_deref() != Some(&grant(ctx)?) {
            return Err(denied());
        }
        Ok(Some(collection))
    }
    pub(super) async fn slot(&mut self, stream: &str) -> Result<Option<Slot>> {
        let Some(row) = self
            .rows(
                include_str!("../../../sql/finbridge/retained_selection.sql"),
                [stream.into()],
            )
            .await?
            .pop()
        else {
            return Ok(None);
        };
        if row["item_type"] != "finbridge.signed_collection" {
            return Err(invalid("stream inbox slot is occupied"));
        }
        let evidence: Evidence = serde_json::from_str(&row["payload"]).map_err(invalid)?;
        let digest = jcs_sha256_hex(&evidence.collection).map_err(invalid)?;
        let index = row["status"].parse().map_err(invalid)?;
        if digest != row["idempotency_key"] || index >= evidence.positions.len() {
            return Err(invalid("invalid retained evidence"));
        }
        Ok(Some(Slot {
            evidence,
            digest,
            index,
        }))
    }

    pub(super) async fn advance_slot(
        &mut self,
        stream: &str,
        slot: Slot,
        cursor: i64,
    ) -> Result<()> {
        if slot.evidence.positions[slot.index] != cursor.to_string() {
            return Err(invalid("retained cursor mismatch"));
        }
        let next = slot.index + 1;
        let mut args = vec![
            stream.into(),
            slot.digest.as_str().into(),
            slot.index.to_string().into(),
        ];
        let sql = if next == slot.evidence.positions.len() {
            include_str!("../../../sql/finbridge/release_selection.sql")
        } else {
            args.push(next.to_string().into());
            include_str!("../../../sql/finbridge/advance_selection.sql")
        };
        self.write(sql, args).await
    }
}
impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn retain(
        &mut self,
        source: &Service,
        ctx: &TenantCtx,
        raw: &str,
        now: i64,
    ) -> Result<String> {
        let request: Value = serde_json::from_str(raw).map_err(invalid)?;
        let collection = SELECTION.try_with(Clone::clone).map_err(|_| denied())?;
        let members = inspect(source, &collection)?;
        let digest = jcs_sha256_hex(&collection).map_err(invalid)?;
        let grant = grant(ctx)?;
        if members.is_empty() || request["selection"] != digest || request["grant"] != grant {
            return Err(denied());
        }
        let stream = self.lock_stream(source).await?;
        let processed = self
            .progress(&stream)
            .await?
            .ok_or_else(|| invalid("missing stream"))?
            .processed;
        let index = members.partition_point(|m| m.cursor <= processed);
        if let Some(slot) = self.slot(&stream).await? {
            if slot.evidence.grant != grant {
                return Err(denied());
            }
            if slot.digest != digest || index != slot.index {
                return Err(conflict("a different selection is retained"));
            }
        } else {
            if let Some(old) = self
                .legacy_selection(&stream, source, ctx, processed, D::STANDALONE)
                .await?
                && old != collection
            {
                return Err(conflict("different legacy refusal"));
            }
            // Recover an exact, partially applied legacy collection or completed archive.
            for (i, m) in members[..index].iter().enumerate() {
                let row = self
                    .delivery(&stream, m.cursor)
                    .await?
                    .ok_or_else(|| conflict("missing historical member"))?;
                let proof: SignedDelivery =
                    serde_json::from_str(&row["signature_evidence_jcs"]).map_err(invalid)?;
                if !matches!(proof,SignedDelivery::Collection {collection: ref c, grant: Some(ref g), index: n} if *c == collection && g == &grant && i == n)
                {
                    return Err(conflict("different historical collection"));
                }
            }
            if let Some(next) = members.get(index) {
                if next.previous != processed {
                    return Err(conflict("stale collection start"));
                }
                let refusal = members.iter().enumerate().find_map(|(index, m)| {
                    let reason = match &m.delivery {
                        Err(e) => e.to_string(),
                        Ok(d) if matches!(d.record(), DeliveryRecord::OutsideLedger(..)) => {
                            "REFUSED_GL_RANGE".into()
                        }
                        _ => return None,
                    };
                    Some(Refusal {
                        index,
                        previous: m.previous.to_string(),
                        cursor: m.cursor.to_string(),
                        reason,
                    })
                });
                let evidence = Evidence {
                    collection,
                    grant,
                    positions: members.iter().map(|m| m.cursor.to_string()).collect(),
                    refusal,
                };
                let payload = canonicalize_jcs_string(&evidence).map_err(invalid)?;
                self.write(
                    include_str!("../../../sql/finbridge/retain_selection.sql"),
                    [
                        stream.as_str().into(),
                        now.into(),
                        digest.into(),
                        payload.into(),
                        index.to_string().into(),
                    ],
                )
                .await?;
            }
        }
        canonicalize_jcs_string(&json!({"aggregateId":stream,"index":index})).map_err(invalid)
    }
}
