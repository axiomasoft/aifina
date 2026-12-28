//! Durable per-subscription owner generation and transactional write fencing.
use super::{
    service::{self, Service},
    *,
};
use aifina_core::{CommandReceiptId, canonicalize_jcs_string};
use aifina_ports::{CommandBus, SemanticQuery};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

/// Durable write-admission state of a FinBridge subscription owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OwnerState {
    /// Only the active owner and generation may commit intake, decisions, or ACK receipts.
    Active,
    /// Local writes and ACK confirmations are closed pending reconciliation or handover.
    Frozen,
}

/// Late ACK response archived in append-only owner history without advancing C/Q/P.
#[derive(Clone, Copy, Debug)]
pub struct LateAckRecord<'a> {
    /// Owner that sent the late ACK.
    pub owner: &'a str,
    /// Generation claimed by the late ACK.
    pub generation: u64,
    /// Cursor position referenced by the late ACK.
    pub cursor: i64,
    /// Operation reference for audit correlation.
    pub operation_ref: &'a str,
    /// Raw response body from the remote producer.
    pub body: &'a str,
    /// Signature header from the remote producer.
    pub signature: &'a str,
}

/// Persisted owner lease bound to one subscription stream.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerLease {
    /// Authenticated logical owner identifier (e.g. `old`, `new`, installation worker).
    pub owner: String,
    /// Strictly monotonic handover generation (`>= 1`).
    pub generation: u64,
    /// Current admission state (`ACTIVE` or `FROZEN`).
    pub state: OwnerState,
    /// Idempotency/correlation reference of the handover operation that produced this state.
    pub operation_ref: String,
    /// UTC timestamp in milliseconds when this lease state was persisted.
    pub updated_at: i64,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "SCREAMING_SNAKE_CASE")]
enum OwnerControlRequest {
    Freeze {
        #[serde(rename = "operationRef")]
        operation_ref: String,
        #[serde(rename = "expectedGeneration")]
        expected_generation: Option<u64>,
        #[serde(rename = "expectedOwner")]
        expected_owner: Option<String>,
    },
    Activate {
        owner: String,
        generation: u64,
        #[serde(rename = "expectedGeneration")]
        expected_generation: u64,
        #[serde(rename = "operationRef")]
        operation_ref: String,
    },
    ArchiveLateAck {
        owner: String,
        generation: u64,
        cursor: String,
        #[serde(rename = "operationRef")]
        operation_ref: String,
        body: String,
        signature: String,
    },
}

fn owner_denied(code: &'static str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(403)
}

fn owner_conflict(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.owner_conflict", detail.to_string())
        .with_status(409)
}

fn owner_key(stream: &str) -> String {
    format!("finbridge.owner.{stream}")
}

fn owner_log_key(stream: &str, event_id: &str) -> String {
    format!("finbridge.owner_log.{stream}.{event_id}")
}

fn owner_log_prefix(stream: &str) -> String {
    format!("finbridge.owner_log.{stream}.%")
}

/// Verify inside the caller's SQLite IMMEDIATE write transaction that the active
/// in-memory `Service` owner lease matches the persisted subscription owner.
/// Callers implementing a local `CommandBus` should invoke this before returning
/// any cached `local_cmd_receipt` for FinBridge mutations.
pub fn verify_local_owner(tx: &LocalImmediateTx, ctx: &TenantCtx, key: &str) -> Result<()> {
    if !service::mutation(key) || key == service::OWNER_CONTROL {
        return Ok(());
    }
    async {
        let source = service::current(ctx, key)?;
        let mut store = FinBridgeStore::bind(
            super::super::tax::transaction::Transaction(tx.conn().map_err(invalid)?),
            ctx,
        )
        .await?;
        let stream = store.existing_stream(&source).await?;
        store.verify_active_owner(stream.as_deref(), &source).await
    }
    .now_or_never()
    .ok_or_else(|| invalid("SQLite owner check yielded"))?
}

impl Service {
    /// Freeze local writes and ACK commits for this subscription inside one transaction.
    pub async fn freeze_owner(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        expected_owner: Option<&str>,
        expected_generation: Option<u64>,
        operation_ref: &str,
    ) -> Result<OwnerLease> {
        self.revoke();
        let mut req_ctx = ctx.clone();
        req_ctx.correlation_id = CommandReceiptId::generate();
        let receipt = self
            .send(
                bus,
                &req_ctx,
                service::OWNER_CONTROL,
                json!({
                    "action": "FREEZE",
                    "operationRef": operation_ref,
                    "expectedGeneration": expected_generation,
                    "expectedOwner": expected_owner,
                }),
            )
            .await?;
        serde_json::from_value(receipt.data["ownerLease"].clone()).map_err(invalid)
    }

    /// Activate a strictly newer owner generation for this subscription and bind it in-memory.
    pub async fn activate_owner(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        owner: &str,
        generation: u64,
        expected_generation: u64,
        operation_ref: &str,
    ) -> Result<OwnerLease> {
        let mut req_ctx = ctx.clone();
        req_ctx.correlation_id = CommandReceiptId::generate();
        let receipt = self
            .send(
                bus,
                &req_ctx,
                service::OWNER_CONTROL,
                json!({
                    "action": "ACTIVATE",
                    "owner": owner,
                    "generation": generation,
                    "expectedGeneration": expected_generation,
                    "operationRef": operation_ref,
                }),
            )
            .await?;
        let lease: OwnerLease =
            serde_json::from_value(receipt.data["ownerLease"].clone()).map_err(invalid)?;
        self.admission
            .bind_owner(lease.owner.clone(), lease.generation);
        Ok(lease)
    }

    /// Archive a late ACK response into the append-only owner log without advancing C/Q/P.
    pub async fn archive_late_ack(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        record: LateAckRecord<'_>,
    ) -> Result<()> {
        let mut req_ctx = ctx.clone();
        req_ctx.correlation_id = CommandReceiptId::generate();
        self.send(
            bus,
            &req_ctx,
            service::OWNER_CONTROL,
            json!({
                "action": "ARCHIVE_LATE_ACK",
                "owner": record.owner,
                "generation": record.generation,
                "cursor": record.cursor.to_string(),
                "operationRef": record.operation_ref,
                "body": record.body,
                "signature": record.signature,
            }),
        )
        .await?;
        Ok(())
    }

    /// Read the persisted owner lease and append-only handover history via `SemanticQuery`.
    pub async fn owner_state(
        self: &Arc<Self>,
        query: &dyn SemanticQuery,
        ctx: &TenantCtx,
    ) -> Result<Value> {
        Ok(self
            .inspect(query, ctx, json!({"ownerOnly": true}))
            .await?
            .data)
    }
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    /// Load the persisted owner lease for a subscription, if one has been installed.
    pub(super) async fn owner_lease(&mut self, stream: &str) -> Result<Option<OwnerLease>> {
        let key = owner_key(stream);
        let row = self
            .rows(
                "SELECT k.value FROM org_setting k \
                 JOIN finbridge_stream s ON s.org_id=k.org_id \
                 WHERE s.tenant_id=$1 AND s.org_id=$2 AND s.id=$3 AND k.key=$4",
                [stream.into(), key.into()],
            )
            .await?
            .pop();
        let Some(row) = row else {
            return Ok(None);
        };
        let lease: OwnerLease = serde_json::from_str(&row["value"]).map_err(invalid)?;
        Ok(Some(lease))
    }

    /// Load append-only owner transition and late-ACK history for a subscription.
    pub(super) async fn owner_history(&mut self, stream: &str) -> Result<Vec<Value>> {
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/read_owner_log.sql"),
                [stream.into(), owner_log_prefix(stream).into()],
            )
            .await?;
        rows.into_iter()
            .map(|r| serde_json::from_str(&r["value"]).map_err(invalid))
            .collect()
    }

    /// Enforce that the caller's bound owner/generation matches the active persisted lease
    /// inside the current database transaction.
    pub(super) async fn verify_active_owner(
        &mut self,
        stream: Option<&str>,
        source: &Service,
    ) -> Result<()> {
        let claimed = source.admission.claimed_owner();
        let persisted = match stream {
            Some(id) => self.owner_lease(id).await?,
            None => None,
        };
        match (persisted, claimed) {
            (None, None) => Ok(()),
            (None, Some((owner, generation))) => Err(owner_denied(
                "aifina.finbridge.owner_unactivated",
                format!(
                    "claimed FinBridge owner {owner} generation {generation} is not active in storage"
                ),
            )),
            (Some(lease), _) if lease.state != OwnerState::Active => Err(owner_denied(
                "aifina.finbridge.owner_frozen",
                format!(
                    "FinBridge subscription writes are frozen at generation {} ({})",
                    lease.generation, lease.owner
                ),
            )),
            (Some(lease), None) => Err(owner_denied(
                "aifina.finbridge.owner_unverified",
                format!(
                    "FinBridge writer has not verified active owner {} generation {}",
                    lease.owner, lease.generation
                ),
            )),
            (Some(lease), Some((owner, generation)))
                if owner != lease.owner || generation != lease.generation =>
            {
                Err(owner_denied(
                    "aifina.finbridge.stale_owner_generation",
                    format!(
                        "stale FinBridge owner {owner}/gen {generation}; active is {}/gen {}",
                        lease.owner, lease.generation
                    ),
                ))
            }
            (Some(_), Some(_)) => Ok(()),
        }
    }

    async fn persist_owner_lease(
        &mut self,
        stream: &str,
        lease: &OwnerLease,
        expected_version: i64,
        now: i64,
    ) -> Result<()> {
        let new_version = i64::try_from(lease.generation).map_err(invalid)?;
        let value = canonicalize_jcs_string(lease).map_err(invalid)?;
        self.write(
            include_str!("../../../sql/finbridge/upsert_owner.sql"),
            [
                id()?.into(),
                now.into(),
                owner_key(stream).into(),
                value.into(),
                new_version.into(),
                stream.into(),
                expected_version.into(),
            ],
        )
        .await
    }

    async fn append_owner_event(
        &mut self,
        stream: &str,
        generation: u64,
        entry: &Value,
        now: i64,
    ) -> Result<()> {
        let event_id = id()?;
        let version = i64::try_from(generation).map_err(invalid)?;
        let value = canonicalize_jcs_string(entry).map_err(invalid)?;
        self.write(
            include_str!("../../../sql/finbridge/append_owner_log.sql"),
            [
                event_id.clone().into(),
                now.into(),
                owner_log_key(stream, &event_id).into(),
                value.into(),
                version.into(),
                stream.into(),
            ],
        )
        .await
    }
}

impl<D: JournalTx> FinBridgeStore<D> {
    /// Acquire the dedicated transaction-scoped owner fence lock and verify that
    /// the caller's bound owner/generation matches the active persisted lease.
    /// Transactional `CommandBus` adapters invoke this before returning any
    /// cached idempotency receipt or running `enforce_command_in_tx`, establishing
    /// a strict acyclic lock order:
    /// `owner_fence_lock < lic_clock_anchor/lic_scope_state < lock_close < lock_binding < stream`.
    /// `OWNER_CONTROL` also acquires `owner_fence_lock` here (and skips the active
    /// owner check) so handover and progress writes serialize without AB-BA deadlocks.
    pub async fn verify_tx_owner(&mut self, ctx: &TenantCtx, key: &str) -> Result<()> {
        if !service::mutation(key) {
            return Ok(());
        }
        let source = service::current(ctx, key)?;
        self.lock_owner_fence(&source).await?;
        if key == service::OWNER_CONTROL {
            return Ok(());
        }
        let stream = self.existing_stream(&source).await?;
        self.verify_active_owner(stream.as_deref(), &source).await
    }

    pub(super) async fn owner_control(
        &mut self,
        source: &Service,
        raw: &str,
        now: i64,
    ) -> Result<String> {
        let req: OwnerControlRequest = serde_json::from_str(raw).map_err(invalid)?;
        let stream = self.lock_stream(source).await?;
        let progress = self
            .progress(&stream)
            .await?
            .ok_or_else(|| invalid("missing progress"))?;
        let existing = self.owner_lease(&stream).await?;

        match req {
            OwnerControlRequest::Freeze {
                operation_ref,
                expected_generation,
                expected_owner,
            } => {
                if operation_ref.trim().is_empty() {
                    return Err(invalid("empty owner operationRef"));
                }
                if let Some(current) = &existing
                    && current.operation_ref == operation_ref
                {
                    if current.state == OwnerState::Frozen
                        && expected_generation.is_none_or(|g| g == current.generation)
                        && expected_owner.as_deref().is_none_or(|o| o == current.owner)
                    {
                        return canonicalize_jcs_string(&json!({
                            "aggregateId": stream,
                            "outcome": "FROZEN",
                            "ownerLease": current,
                        }))
                        .map_err(invalid);
                    }
                    return Err(owner_conflict(
                        "operationRef already used with a different owner transition",
                    ));
                }
                let (owner, generation, prev_ver) = match existing {
                    Some(current) => {
                        if let Some(exp_gen) = expected_generation
                            && current.generation != exp_gen
                        {
                            return Err(owner_conflict(format!(
                                "expected owner generation {exp_gen}, found {}",
                                current.generation
                            )));
                        }
                        if let Some(exp_owner) = expected_owner.as_deref()
                            && current.owner != exp_owner
                        {
                            return Err(owner_conflict(format!(
                                "expected owner {exp_owner}, found {}",
                                current.owner
                            )));
                        }
                        let ver = i64::try_from(current.generation).map_err(invalid)?;
                        (current.owner, current.generation, ver)
                    }
                    None => {
                        let generation = expected_generation.unwrap_or(0);
                        let own = expected_owner.unwrap_or_else(|| "legacy".to_owned());
                        (own, generation, 0)
                    }
                };
                let frozen = OwnerLease {
                    owner,
                    generation,
                    state: OwnerState::Frozen,
                    operation_ref: operation_ref.clone(),
                    updated_at: now,
                };
                self.persist_owner_lease(&stream, &frozen, prev_ver, now)
                    .await?;
                self.append_owner_event(
                    &stream,
                    generation,
                    &json!({
                        "event": "FROZEN",
                        "owner": frozen.owner,
                        "generation": frozen.generation,
                        "operationRef": operation_ref,
                        "processed": progress.processed.to_string(),
                        "pending": progress.pending.to_string(),
                        "confirmed": progress.confirmed.to_string(),
                        "effectVersion": progress.version.to_string(),
                        "recordedAt": now,
                    }),
                    now,
                )
                .await?;
                canonicalize_jcs_string(&json!({
                    "aggregateId": stream,
                    "outcome": "FROZEN",
                    "ownerLease": frozen,
                }))
                .map_err(invalid)
            }
            OwnerControlRequest::Activate {
                owner,
                generation,
                expected_generation,
                operation_ref,
            } => {
                if owner.trim().is_empty() || operation_ref.trim().is_empty() || generation == 0 {
                    return Err(invalid("invalid owner activation parameters"));
                }
                if let Some(current) = &existing
                    && current.operation_ref == operation_ref
                {
                    if current.state == OwnerState::Active
                        && current.owner == owner
                        && current.generation == generation
                    {
                        return canonicalize_jcs_string(&json!({
                            "aggregateId": stream,
                            "outcome": "ACTIVATED",
                            "ownerLease": current,
                        }))
                        .map_err(invalid);
                    }
                    return Err(owner_conflict(
                        "operationRef already used with a different owner activation",
                    ));
                }
                let prev_ver = match existing {
                    None => {
                        if expected_generation != 0 {
                            return Err(owner_conflict(format!(
                                "expected generation {expected_generation} on uninitialized subscription"
                            )));
                        }
                        0
                    }
                    Some(current) => {
                        if current.state != OwnerState::Frozen {
                            return Err(owner_conflict(
                                "subscription must be frozen before activating a new owner generation",
                            ));
                        }
                        if current.generation != expected_generation {
                            return Err(owner_conflict(format!(
                                "expected frozen generation {expected_generation}, found {}",
                                current.generation
                            )));
                        }
                        if generation <= current.generation {
                            return Err(owner_conflict(format!(
                                "new generation {generation} must exceed {}",
                                current.generation
                            )));
                        }
                        i64::try_from(current.generation).map_err(invalid)?
                    }
                };
                let active = OwnerLease {
                    owner,
                    generation,
                    state: OwnerState::Active,
                    operation_ref: operation_ref.clone(),
                    updated_at: now,
                };
                self.persist_owner_lease(&stream, &active, prev_ver, now)
                    .await?;
                self.append_owner_event(
                    &stream,
                    generation,
                    &json!({
                        "event": "ACTIVATED",
                        "owner": active.owner,
                        "generation": active.generation,
                        "expectedGeneration": expected_generation,
                        "operationRef": operation_ref,
                        "processed": progress.processed.to_string(),
                        "pending": progress.pending.to_string(),
                        "confirmed": progress.confirmed.to_string(),
                        "effectVersion": progress.version.to_string(),
                        "recordedAt": now,
                    }),
                    now,
                )
                .await?;
                canonicalize_jcs_string(&json!({
                    "aggregateId": stream,
                    "outcome": "ACTIVATED",
                    "ownerLease": active,
                }))
                .map_err(invalid)
            }
            OwnerControlRequest::ArchiveLateAck {
                owner,
                generation,
                cursor,
                operation_ref,
                body,
                signature,
            } => {
                if owner.trim().is_empty() || operation_ref.trim().is_empty() {
                    return Err(invalid("invalid late ACK archive parameters"));
                }
                self.append_owner_event(
                    &stream,
                    generation,
                    &json!({
                        "event": "LATE_ACK_ARCHIVED",
                        "owner": owner,
                        "generation": generation,
                        "cursor": cursor,
                        "operationRef": operation_ref,
                        "body": body,
                        "signature": signature,
                        "processed": progress.processed.to_string(),
                        "pending": progress.pending.to_string(),
                        "confirmed": progress.confirmed.to_string(),
                        "recordedAt": now,
                    }),
                    now,
                )
                .await?;
                canonicalize_jcs_string(&json!({
                    "aggregateId": stream,
                    "outcome": "LATE_ACK_ARCHIVED",
                }))
                .map_err(invalid)
            }
        }
    }
}
