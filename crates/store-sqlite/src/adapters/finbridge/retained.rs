//! One authenticated selection per scoped stream. The transaction owns its successor.
use super::{service::*, *};
use aifina_bridges::finbridge::{AdmittedDelivery, CollectionMember, DeliveryRecord, FactError};
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// A legacy Page signed the JCS projection of its original bytes. Only recovery from
// committed evidence can install that format, or an individually signed refusal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Input {
    Collection(SignedCollection),
    Historical(SignedDelivery),
}
impl Input {
    fn from_proof(
        mut proof: SignedDelivery,
        ctx: &TenantCtx,
        members: &[CollectionMember],
        payload_key: bool,
    ) -> Result<Self> {
        for d in members.iter().filter_map(|m| m.delivery.as_ref().ok()) {
            authorize_member(ctx, d)?;
        }
        if let SignedDelivery::Collection {
            collection,
            grant: old,
            ..
        } = proof
        {
            if old.as_deref() != Some(&grant(ctx)?) && !(old.is_none() && payload_key) {
                return Err(denied());
            }
            return Ok(Self::Collection(collection));
        }
        if let SignedDelivery::Page { index, .. } = &mut proof {
            *index = 0;
        }
        Ok(Self::Historical(proof))
    }

    pub(super) fn member(&self, index: usize, grant: Option<String>) -> SignedDelivery {
        match self {
            Self::Collection(c) => SignedDelivery::Collection {
                collection: c.clone(),
                grant,
                index,
            },
            Self::Historical(p) => {
                let mut p = p.clone();
                if let SignedDelivery::Page { index: n, .. } = &mut p {
                    *n = index;
                }
                p
            }
        }
    }
    pub(super) fn members(&self, source: &Service) -> Result<Vec<CollectionMember>> {
        self.member(0, None)
            .inspect(&source.source)
            .map_err(admission_error)
    }
}
#[derive(Serialize, Deserialize)]
struct Evidence {
    collection: Input,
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

fn outside_ledger(member: &AdmittedDelivery) -> bool {
    matches!(member.record(), DeliveryRecord::OutsideLedger(..))
}

fn conflict(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.retained_conflict", detail).with_status(409)
}

impl Slot {
    pub(super) fn resume(self) -> Value {
        json!({"collection":self.evidence.collection, "index":self.index})
    }

    pub(super) fn check(&self, proof: &mut SignedDelivery) -> Result<()> {
        let input = &self.evidence.collection;
        let expected = input.member(self.index, Some(self.evidence.grant.clone()));
        let page_matches = matches!(input, Input::Collection(c) if c.manifest.is_none() && *proof == c.page_member(self.index));
        if *proof != expected && !page_matches {
            return Err(conflict("ingest differs from the retained successor"));
        }
        if let Some(refusal) = &self.evidence.refusal
            && self.index >= refusal.index
        {
            return Err(conflict(&refusal.reason));
        }
        *proof = expected;
        Ok(())
    }
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    async fn processed(&mut self, stream: Option<&str>) -> Result<i64> {
        let Some(id) = stream else { return Ok(0) };
        let p = self
            .progress(id)
            .await?
            .ok_or_else(|| invalid("missing progress"))?;
        Ok(p.processed)
    }
    pub(super) async fn legacy_selection(
        &mut self,
        stream: Option<&str>,
        source: &Service,
        ctx: &TenantCtx,
        local: bool,
    ) -> Result<Option<Input>> {
        let mut selected = None;
        let processed = self.processed(stream).await?;
        if let Some(stream) = stream
            && processed > 0
            && let Some(row) = self.delivery(stream, processed).await?
        {
            let raw: Value =
                serde_json::from_str(&row["signature_evidence_jcs"]).map_err(invalid)?;
            if raw["collection"]["after"].is_number()
                || (raw["kind"] == "page" && raw["after"].is_number())
            {
                let proof: SignedDelivery = serde_json::from_value(raw).map_err(invalid)?;
                let members = proof.inspect(&source.source).map_err(admission_error)?;
                let i = proof.index();
                if members.get(i).is_none_or(|m| m.cursor != processed) {
                    return Err(conflict("invalid historical member"));
                }
                if i + 1 < members.len() {
                    selected = Some(Input::from_proof(proof, ctx, &members, false)?);
                }
            }
        }
        let predecessor = if processed <= aifina_core::IJSON_MAX_SAFE_INT {
            let slot = Some(json!({"previous":processed}));
            let command = source.envelope(ctx, INGEST, Value::Null, slot)?;
            command.idempotency_key
        } else {
            String::new()
        };
        let sql = if local {
            include_str!("../../../sql/finbridge/legacy_refusal_sqlite.sql")
        } else {
            include_str!("../../../sql/finbridge/legacy_refusal_pg.sql")
        };
        for row in self.rows(sql, [predecessor.as_str().into()]).await? {
            let result = row
                .get("result")
                .ok_or_else(|| conflict("unresolved legacy receipt"))?;
            let result: Value = serde_json::from_str(result).map_err(invalid)?;
            let raw = &result["evidence"];
            let expected = if local {
                canonicalize_jcs_string(raw)
            } else {
                jcs_sha256_hex(&json!({"commandKey":INGEST,"orgId":ctx.org_id,"payload":raw}))
            }
            .map_err(invalid)?;
            if row["fingerprint"] != expected {
                return Err(conflict("legacy refusal fingerprint mismatch"));
            }
            let proof = SignedDelivery::deserialize(raw).map_err(invalid)?;
            let key = &row["idempotency_key"];
            let by_previous = key == &predecessor;
            let payload_cmd = source.envelope(ctx, INGEST, raw.clone(), None)?;
            let by_payload = key == &payload_cmd.idempotency_key;
            // A different cache key can also mean a changed disclosure grant. Only
            // discard it when the stored envelope explicitly identifies a different route.
            use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
            let container = raw.get("collection").unwrap_or(raw);
            let wire: Option<Value> = match container["manifest"].as_str() {
                Some(header) => URL_SAFE_NO_PAD
                    .decode(header)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
                None => container["body"]
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok()),
            };
            let route = source.source.envelope("");
            if wire.is_some_and(|w| {
                route.iter().any(|(&k, &v)| {
                    k != "schema"
                        && w.get(k)
                            .and_then(Value::as_str)
                            .is_some_and(|field| field != v)
                })
            }) {
                if by_previous || by_payload {
                    return Err(denied());
                }
                continue;
            }
            let members = proof.inspect(&source.source).map_err(admission_error)?;
            let member = members
                .get(proof.index())
                .ok_or_else(|| conflict("invalid legacy refusal index"))?;
            if member.previous != processed && !by_previous {
                continue;
            }
            let reason = match members.iter().find_map(|m| m.delivery.as_ref().err()) {
                None if member.delivery.as_ref().is_ok_and(outside_ledger) => "REFUSED_GL_RANGE",
                Some(FactError::Digest) => "aifina.finbridge.digest_mismatch",
                Some(FactError::Identity) => "aifina.finbridge.identity_mismatch",
                _ => return Err(conflict("invalid legacy refusal outcome")),
            };
            let used_slot =
                matches!(proof, SignedDelivery::Collection { .. }) && reason == "REFUSED_GL_RANGE";
            if (used_slot && !by_previous) || (!used_slot && !by_payload) {
                return Err(denied());
            }
            if member.previous != processed
                || result["aggregateId"] != ctx.org_id.as_str()
                || result["outcome"] != reason
            {
                return Err(conflict("legacy refusal outcome or position mismatch"));
            }
            let candidate = Input::from_proof(proof, ctx, &members, by_payload)?;
            if selected.as_ref().is_some_and(|c| c != &candidate) {
                return Err(conflict("ambiguous historical successor"));
            }
            selected = Some(candidate);
        }
        Ok(selected)
    }
    pub(super) async fn slot(&mut self, stream: &str, ctx: &TenantCtx) -> Result<Option<Slot>> {
        let sql = include_str!("../../../sql/finbridge/retained_selection.sql");
        let Some(row) = self.rows(sql, [stream.into()]).await?.pop() else {
            return Ok(None);
        };
        if row["item_type"] != "finbridge.signed_collection" {
            return Err(invalid("stream inbox slot is occupied"));
        }
        let evidence: Evidence = serde_json::from_str(&row["payload"]).map_err(invalid)?;
        if evidence.grant != grant(ctx)? {
            return Err(denied());
        }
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
    pub(super) async fn recover_tail(
        &mut self,
        stream: &str,
        source: &Service,
        ctx: &TenantCtx,
        now: i64,
    ) -> Result<()> {
        let selection = match self.slot(stream, ctx).await? {
            Some(slot) => Some(slot.evidence.collection),
            None => {
                self.legacy_selection(Some(stream), source, ctx, D::STANDALONE)
                    .await?
            }
        };
        if let Some(selection) = selection
            && let Some(last) = selection.members(source)?.last()
        {
            self.setting(stream, "tail", last.cursor.to_string(), now)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn retain(
        &mut self,
        source: &Service,
        ctx: &TenantCtx,
        raw: &str,
        now: i64,
    ) -> Result<String> {
        let request: Value = serde_json::from_str(raw).map_err(invalid)?;
        let collection = SELECTION.try_with(Clone::clone).map_err(|_| denied())?;
        let members = collection.members(source)?;
        let digest = jcs_sha256_hex(&collection).map_err(invalid)?;
        let grant = grant(ctx)?;
        if members.is_empty() || request["selection"] != digest || request["grant"] != grant {
            return Err(denied());
        }
        let stream = self.lock_stream(source).await?;
        self.verify_active_owner(Some(&stream), source).await?;
        let processed = self.processed(Some(&stream)).await?;
        let index = members.partition_point(|m| m.cursor <= processed);
        if let Some(slot) = self.slot(&stream, ctx).await? {
            if slot.digest != digest || index != slot.index {
                return Err(conflict("a different selection is retained"));
            }
        } else {
            let old = self
                .legacy_selection(Some(&stream), source, ctx, D::STANDALONE)
                .await?;
            if old.as_ref().is_some_and(|c| c != &collection)
                || (matches!(collection, Input::Historical(_)) && old.is_none())
            {
                return Err(conflict("different legacy selection"));
            }
            // Recover an exact, partially applied legacy collection or completed archive.
            for (i, m) in members[..index].iter().enumerate() {
                let row = self
                    .delivery(&stream, m.cursor)
                    .await?
                    .ok_or_else(|| conflict("missing historical member"))?;
                let proof: SignedDelivery =
                    serde_json::from_str(&row["signature_evidence_jcs"]).map_err(invalid)?;
                if proof != collection.member(i, Some(grant.clone())) {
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
                        Ok(d) if outside_ledger(d) => "REFUSED_GL_RANGE".into(),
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
                let args = [
                    stream.as_str().into(),
                    now.into(),
                    digest.into(),
                    payload.into(),
                    index.to_string().into(),
                ];
                self.write(
                    include_str!("../../../sql/finbridge/retain_selection.sql"),
                    args,
                )
                .await?;
            }
        }
        if let Some(last) = members.last() {
            self.setting(&stream, "tail", last.cursor.to_string(), now)
                .await?;
        }
        canonicalize_jcs_string(&json!({"aggregateId":stream,"index":index})).map_err(invalid)
    }
}
