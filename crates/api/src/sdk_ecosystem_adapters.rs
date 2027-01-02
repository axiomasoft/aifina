//! Real host adapters implementing `aifina-sdk-domain::ecosystem` ports without in-memory
//! business-state stubs:
//! - [`HostPiiVaultAdapter`] (`XChaCha20-Poly1305` + `ExternalRetentionKeyringPort` + `FileCustodyPort`)
//! - [`HostWormArchiveAdapter`] (`FileCustodyPort` + `CustodyHoldMode::WormRetention`)
//! - [`HostHitlApprovalAdapter`] (`FileCustodyPort` org-scoped immutable HITL records)
//! - [`HostOpeningBalanceLoaderAdapter`] (balanced batch validation + `LedgerPostingPort`)
//! - [`HostOutboundWebhookAdapter`] (`EventBus` integration envelope → outbox)
//! - [`HostRealtimeIntentAdapter`] (`WsIntentHub`)
//! - [`HostPartnerContextAdapter`] (read-only partner context from `ActivePartnerContext`)
//! - [`run_sdk_consolidation_hooks`] (holding intercompany elimination runner)

#![forbid(unsafe_code)]

use std::sync::Arc;

use aifina_core::{
    ActorKind, BusinessDate, CurrencyCode, EventEnvelope, EventKind, EventMetadata, Money, OrgId,
    ProblemDetails, TenantCtx,
};
use aifina_org::pii_vault::{AadContextParts, PiiEnvelopeCrypto};
use aifina_ports::{BoxFuture, CustodyBlobRef, CustodyHoldMode, FileCustodyPort};
use aifina_sdk::AifinaHost;
use aifina_sdk::aifina_sdk_domain::{
    EliminationAdjustment, HitlApprovalPort, HitlApprovalReceipt, HitlApprovalRequest,
    JournalPostRequest, LedgerPostingPort, OpeningBalanceImportReceipt, OpeningBalanceLine,
    OpeningBalanceLoaderPort, OutboundWebhookMessage, OutboundWebhookPort, PartnerContext,
    PartnerContextPort, PiiVaultPort, PiiVaultToken, RealtimeIntentPort, WormArchivePort,
    WormArchiveReceipt,
};
use aifina_sdk::aifina_sdk_workflow::{LedgerLeg, PostingSide};
use aifina_sdk::erp_sdk_core::PrefixedUlid;
use aifina_sdk::erp_sdk_ports::EventBus;
use aifina_sdk::erp_sdk_runtime::ServiceContainer;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::pii_vault_runtime::PiiVaultRuntime;
use crate::ws::WsIntentHub;

type HmacSha256 = Hmac<Sha256>;

const PII_BUCKET_PREFIX: &str = "sdk_pii_";
const PII_KEY_SLOT: &str = "SDK_FIELD_DEK";
const PII_BIK_SALT: &[u8] = b"aifina.sdk.pii.bik.salt.v1";

fn err_internal(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", msg).with_status(500)
}

fn err_bad_req(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422)
}

fn pii_bucket_id(org_id: &OrgId) -> String {
    format!("{PII_BUCKET_PREFIX}{}", org_id.as_str())
}

fn pii_slot(org_id: &OrgId, subject_id: &str) -> aifina_ports::SubjectKeySlotRef {
    aifina_ports::SubjectKeySlotRef::new(
        org_id.as_str(),
        pii_bucket_id(org_id),
        subject_id,
        PII_KEY_SLOT,
    )
}

fn derive_sdk_bik(
    pii_vault: &PiiVaultRuntime,
    org_id: &OrgId,
) -> Result<zeroize::Zeroizing<[u8; 32]>, ProblemDetails> {
    let bucket_key = pii_vault
        .keyring()
        .get_or_create_bucket_key(&pii_bucket_id(org_id))
        .map_err(|e| err_internal(format!("pii bucket key failure: {e}")))?;
    PiiEnvelopeCrypto::derive_bik_org(org_id.as_str(), &bucket_key, 1, PII_BIK_SALT)
        .map_err(|e| err_internal(format!("pii BIK derivation failure: {e}")))
}

fn compute_blind_index_hex(
    pii_vault: &PiiVaultRuntime,
    org_id: &OrgId,
    field_name: &str,
    value: &str,
) -> Result<String, ProblemDetails> {
    let bik = derive_sdk_bik(pii_vault, org_id)?;
    let mut mac = HmacSha256::new_from_slice(&bik[..])
        .map_err(|e| err_internal(format!("HMAC init error: {e}")))?;
    mac.update(field_name.as_bytes());
    mac.update(&[0]);
    mac.update(value.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SealedPiiEnvelope {
    subject_id: String,
    field_name: String,
    wrapped_dek_hex: String,
    nonce_hex: String,
    ciphertext_hex: String,
}

// -----------------------------------------------------------------------------
// 1. PII Vault Host Adapter (real AEAD + ExternalRetentionKeyring + Custody)
// -----------------------------------------------------------------------------

/// Keyless tenant-isolated [`PiiVaultPort`] backed by [`PiiVaultRuntime`],
/// [`PiiEnvelopeCrypto`], and [`FileCustodyPort`].
pub struct HostPiiVaultAdapter {
    pii_vault: Arc<PiiVaultRuntime>,
    custody: Arc<dyn FileCustodyPort>,
}

impl HostPiiVaultAdapter {
    /// Creates a new [`HostPiiVaultAdapter`].
    #[must_use]
    pub fn new(pii_vault: Arc<PiiVaultRuntime>, custody: Arc<dyn FileCustodyPort>) -> Self {
        Self { pii_vault, custody }
    }
}

impl PiiVaultPort for HostPiiVaultAdapter {
    fn seal_field<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        subject_id: &'a str,
        field_name: &'a str,
        plaintext: &'a str,
    ) -> BoxFuture<'a, Result<PiiVaultToken, ProblemDetails>> {
        Box::pin(async move {
            let slot = pii_slot(&ctx.org_id, subject_id);
            let dek = PiiEnvelopeCrypto::generate_nonzero_key_32()
                .map_err(|e| err_internal(format!("DEK generation failed: {e}")))?;
            let wrapped_dek = PiiEnvelopeCrypto::wrap_dek_external(
                self.pii_vault.keyring().as_ref(),
                &slot,
                &dek,
            )
            .map_err(|e| err_internal(format!("DEK wrap failed: {e}")))?;
            let aad = AadContextParts {
                org_id: ctx.org_id.as_str(),
                subject_id,
                key_id: field_name,
                schema_version: 1,
            };
            let (nonce, _aad_str, ct) =
                PiiEnvelopeCrypto::encrypt_payload(&dek, &aad, plaintext.as_bytes())
                    .map_err(|e| err_internal(format!("PII encryption failed: {e}")))?;
            let envelope = SealedPiiEnvelope {
                subject_id: subject_id.to_owned(),
                field_name: field_name.to_owned(),
                wrapped_dek_hex: hex::encode(wrapped_dek),
                nonce_hex: hex::encode(nonce),
                ciphertext_hex: hex::encode(ct),
            };
            let bytes = serde_json::to_vec(&envelope)
                .map_err(|e| err_internal(format!("envelope encode failed: {e}")))?;
            let idem = format!("pii:{}:{}:{}", ctx.org_id.as_str(), subject_id, field_name);
            let receipt = self
                .custody
                .put_immutable_blob(&ctx.org_id, &bytes, "application/json", &idem)
                .await?;
            let blind_index_hex =
                compute_blind_index_hex(&self.pii_vault, &ctx.org_id, field_name, plaintext)?;
            Ok(PiiVaultToken {
                token_id: format!("pii_v1_{}", receipt.sha256_hex),
                subject_id: subject_id.to_owned(),
                blind_index_hex,
            })
        })
    }

    fn unseal_field<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        token_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, ProblemDetails>> {
        Box::pin(async move {
            let Some(sha) = token_id.strip_prefix("pii_v1_") else {
                return Ok(None);
            };
            let blob_ref = CustodyBlobRef(format!("vault://sha256/{sha}"));
            let bytes = match self
                .custody
                .get_blob_stream(&ctx.org_id, &blob_ref, None, None)
                .await
            {
                Ok(b) => b,
                Err(_) => return Ok(None),
            };
            let env: SealedPiiEnvelope =
                serde_json::from_slice(&bytes).map_err(|e| err_internal(e.to_string()))?;
            let slot = pii_slot(&ctx.org_id, &env.subject_id);
            let wrapped = hex::decode(&env.wrapped_dek_hex)
                .map_err(|e| err_internal(format!("wrapped DEK hex invalid: {e}")))?;
            let dek = match PiiEnvelopeCrypto::unwrap_dek_external(
                self.pii_vault.keyring().as_ref(),
                &slot,
                &wrapped,
            ) {
                Ok(k) => k,
                Err(_) => return Ok(None),
            };
            let nonce = hex::decode(&env.nonce_hex)
                .map_err(|e| err_internal(format!("nonce hex invalid: {e}")))?;
            let ct = hex::decode(&env.ciphertext_hex)
                .map_err(|e| err_internal(format!("ciphertext hex invalid: {e}")))?;
            let aad = AadContextParts {
                org_id: ctx.org_id.as_str(),
                subject_id: &env.subject_id,
                key_id: &env.field_name,
                schema_version: 1,
            };
            let plain = PiiEnvelopeCrypto::decrypt_payload(&dek, &aad, &nonce, &ct)
                .map_err(|e| err_internal(format!("PII decrypt failed: {e}")))?;
            let s = String::from_utf8(plain.to_vec())
                .map_err(|e| err_internal(format!("PII plaintext not UTF-8: {e}")))?;
            Ok(Some(s))
        })
    }

    fn blind_index<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        field_name: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        Box::pin(
            async move { compute_blind_index_hex(&self.pii_vault, &ctx.org_id, field_name, value) },
        )
    }

    fn shred_subject<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<u64, ProblemDetails>> {
        Box::pin(async move {
            let slot = pii_slot(&ctx.org_id, subject_id);
            let already = self
                .pii_vault
                .keyring()
                .is_subject_slot_revoked(&slot)
                .map_err(|e| err_internal(format!("keyring check failed: {e}")))?;
            if already {
                return Ok(0);
            }
            self.pii_vault
                .keyring()
                .revoke_subject_slot(&slot)
                .map_err(|e| err_internal(format!("keyring revoke failed: {e}")))?;
            Ok(1)
        })
    }
}

// -----------------------------------------------------------------------------
// 2. WORM Archive Host Adapter (`FileCustodyPort` + WORM hold)
// -----------------------------------------------------------------------------

/// Immutable [`WormArchivePort`] backed by [`FileCustodyPort`] with `WormRetention` lock.
pub struct HostWormArchiveAdapter {
    custody: Arc<dyn FileCustodyPort>,
}

impl HostWormArchiveAdapter {
    /// Creates a new [`HostWormArchiveAdapter`].
    #[must_use]
    pub fn new(custody: Arc<dyn FileCustodyPort>) -> Self {
        Self { custody }
    }
}

fn retain_until_epoch_secs(date: BusinessDate) -> Result<i64, ProblemDetails> {
    let dt = date.inner().at(23, 59, 59, 0);
    dt.to_zoned(jiff::tz::TimeZone::UTC)
        .map(|z| z.timestamp().as_second())
        .map_err(|e| err_bad_req(format!("invalid retain_until date: {e}")))
}

impl WormArchivePort for HostWormArchiveAdapter {
    fn seal_package<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        package_key: &'a str,
        payload_bytes: Vec<u8>,
        retain_until: BusinessDate,
    ) -> BoxFuture<'a, Result<WormArchiveReceipt, ProblemDetails>> {
        Box::pin(async move {
            let retain_secs = retain_until_epoch_secs(retain_until)?;
            let idem = format!("worm:{}:{package_key}", ctx.org_id.as_str());
            let receipt = self
                .custody
                .put_immutable_blob(
                    &ctx.org_id,
                    &payload_bytes,
                    "application/octet-stream",
                    &idem,
                )
                .await?;
            self.custody
                .apply_retention_hold(
                    &ctx.org_id,
                    &receipt.blob_ref,
                    CustodyHoldMode::WormRetention,
                    retain_secs,
                )
                .await?;
            Ok(WormArchiveReceipt {
                archive_id: receipt.blob_ref.0,
                sha256_hex: receipt.sha256_hex,
                retain_until,
                size_bytes: receipt.size_bytes,
            })
        })
    }

    fn verify_package<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        archive_id: &'a str,
        expected_sha256_hex: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProblemDetails>> {
        Box::pin(async move {
            let blob_ref = CustodyBlobRef(archive_id.to_owned());
            let verdict = match self
                .custody
                .verify_custody_integrity(&ctx.org_id, &blob_ref)
                .await
            {
                Ok(v) => v,
                Err(_) => return Ok(false),
            };
            let matches = verdict
                .actual_sha256_hex
                .as_bytes()
                .ct_eq(expected_sha256_hex.as_bytes())
                .into();
            Ok(verdict.intact && matches)
        })
    }
}

// -----------------------------------------------------------------------------
// 3. HITL Approval Host Adapter (org-scoped immutable custody records)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredHitlRecord {
    org_id: String,
    request_id: String,
    status: String,
    request: HitlApprovalRequest,
}

/// Org-scoped [`HitlApprovalPort`] storing immutable approval requests in [`FileCustodyPort`].
pub struct HostHitlApprovalAdapter {
    custody: Arc<dyn FileCustodyPort>,
}

impl HostHitlApprovalAdapter {
    /// Creates a new [`HostHitlApprovalAdapter`].
    #[must_use]
    pub fn new(custody: Arc<dyn FileCustodyPort>) -> Self {
        Self { custody }
    }
}

impl HitlApprovalPort for HostHitlApprovalAdapter {
    fn create_request<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: HitlApprovalRequest,
    ) -> BoxFuture<'a, Result<HitlApprovalReceipt, ProblemDetails>> {
        Box::pin(async move {
            let raw_seed = serde_json::to_vec(&(&ctx.org_id, &request))
                .map_err(|e| err_internal(format!("HITL encode failed: {e}")))?;
            let seed_sha = hex::encode(Sha256::digest(&raw_seed));
            let request_id_tmp = format!("hitl_v1_{seed_sha}");
            let record = StoredHitlRecord {
                org_id: ctx.org_id.as_str().to_owned(),
                request_id: request_id_tmp,
                status: "pending".to_owned(),
                request: request.clone(),
            };
            let bytes = serde_json::to_vec(&record)
                .map_err(|e| err_internal(format!("HITL record encode failed: {e}")))?;
            let idem = format!("hitl:{}:{}", ctx.org_id.as_str(), seed_sha);
            let stored = self
                .custody
                .put_immutable_blob(&ctx.org_id, &bytes, "application/json", &idem)
                .await?;
            Ok(HitlApprovalReceipt {
                request_id: format!("hitl_v1_{}", stored.sha256_hex),
                status: "pending".to_owned(),
                target_id: request.target_id,
            })
        })
    }

    fn get_status<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<HitlApprovalReceipt>, ProblemDetails>> {
        Box::pin(async move {
            let Some(sha) = request_id.strip_prefix("hitl_v1_") else {
                return Ok(None);
            };
            let blob_ref = CustodyBlobRef(format!("vault://sha256/{sha}"));
            let bytes = match self
                .custody
                .get_blob_stream(&ctx.org_id, &blob_ref, None, None)
                .await
            {
                Ok(b) => b,
                Err(_) => return Ok(None),
            };
            let rec: StoredHitlRecord =
                serde_json::from_slice(&bytes).map_err(|e| err_internal(e.to_string()))?;
            if rec.org_id != ctx.org_id.as_str() {
                return Ok(None);
            }
            Ok(Some(HitlApprovalReceipt {
                request_id: request_id.to_owned(),
                status: rec.status,
                target_id: rec.request.target_id,
            }))
        })
    }
}

// -----------------------------------------------------------------------------
// 4. Opening Balance Loader Host Adapter (delegates to LedgerPostingPort)
// -----------------------------------------------------------------------------

/// Transactional [`OpeningBalanceLoaderPort`] committing opening entries through
/// the host's [`LedgerPostingPort`] with checked arithmetic and suspense-account balancing.
pub struct HostOpeningBalanceLoaderAdapter {
    ledger: Arc<dyn LedgerPostingPort>,
}

impl HostOpeningBalanceLoaderAdapter {
    /// Creates a new [`HostOpeningBalanceLoaderAdapter`] wrapping `ledger`.
    #[must_use]
    pub fn new(ledger: Arc<dyn LedgerPostingPort>) -> Self {
        Self { ledger }
    }
}

impl OpeningBalanceLoaderPort for HostOpeningBalanceLoaderAdapter {
    fn load_opening_balances<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        batch_id: &'a str,
        as_of: BusinessDate,
        lines: Vec<OpeningBalanceLine>,
    ) -> BoxFuture<'a, Result<OpeningBalanceImportReceipt, ProblemDetails>> {
        Box::pin(async move {
            if lines.is_empty() {
                return Err(err_bad_req("opening balance batch must not be empty"));
            }
            let ledger = &self.ledger;
            let line_count = lines.len();
            let mut legs = Vec::with_capacity(
                lines
                    .len()
                    .checked_add(1)
                    .ok_or_else(|| err_bad_req("opening balance batch size overflow"))?,
            );
            let currency: CurrencyCode = lines[0].signed_amount.currency;
            let mut net_minor: i64 = 0;

            for line in &lines {
                if line.signed_amount.currency != currency {
                    return Err(err_bad_req(
                        "all opening balance lines in one batch must share currency",
                    ));
                }
                if line.signed_amount.minor == 0 {
                    continue;
                }
                let (side, abs_minor) = if line.signed_amount.minor > 0 {
                    (PostingSide::Debit, line.signed_amount.minor)
                } else {
                    let abs = line
                        .signed_amount
                        .minor
                        .checked_neg()
                        .ok_or_else(|| err_bad_req("opening balance amount overflow"))?;
                    (PostingSide::Credit, abs)
                };
                net_minor = net_minor
                    .checked_add(line.signed_amount.minor)
                    .ok_or_else(|| err_bad_req("opening balance total overflow"))?;
                let amount = Money::new(abs_minor, currency)
                    .map_err(|e| err_bad_req(format!("invalid money: {e}")))?;
                legs.push(LedgerLeg {
                    line_id: PrefixedUlid::generate("jln")
                        .map_err(|e| err_internal(e.to_string()))?,
                    side,
                    account_code: line.account_code.clone(),
                    amount,
                    memo: format!("Opening balance {batch_id}"),
                    dimensions: line.dimensions.clone(),
                });
            }

            if net_minor != 0 {
                let (offset_side, offset_abs) = if net_minor > 0 {
                    (PostingSide::Credit, net_minor)
                } else {
                    let abs = net_minor
                        .checked_neg()
                        .ok_or_else(|| err_bad_req("opening balance offset overflow"))?;
                    (PostingSide::Debit, abs)
                };
                let offset_amount = Money::new(offset_abs, currency)
                    .map_err(|e| err_bad_req(format!("invalid offset money: {e}")))?;
                legs.push(LedgerLeg {
                    line_id: PrefixedUlid::generate("jln")
                        .map_err(|e| err_internal(e.to_string()))?,
                    side: offset_side,
                    account_code: "000".to_owned(),
                    amount: offset_amount,
                    memo: format!("Opening suspense offset {batch_id}"),
                    dimensions: Default::default(),
                });
            }

            if !legs.is_empty() {
                let doc_id = aifina_core::DocumentId::generate();
                ledger
                    .post_journal(
                        ctx,
                        JournalPostRequest {
                            idempotency_key: format!("opening_bal:{}:{batch_id}", ctx.org_id),
                            source_document_id: doc_id,
                            economic_date: as_of,
                            legs,
                        },
                    )
                    .await?;
            }

            Ok(OpeningBalanceImportReceipt {
                batch_id: batch_id.to_owned(),
                line_count,
                as_of,
            })
        })
    }
}

// -----------------------------------------------------------------------------
// 5. Outbound Webhook Host Adapter (EventBus integration envelope -> outbox)
// -----------------------------------------------------------------------------

/// Durable [`OutboundWebhookPort`] publishing outbound deliveries onto the host [`EventBus`].
pub struct HostOutboundWebhookAdapter {
    event_bus: Arc<dyn EventBus>,
}

impl HostOutboundWebhookAdapter {
    /// Creates a new [`HostOutboundWebhookAdapter`].
    #[must_use]
    pub fn new(event_bus: Arc<dyn EventBus>) -> Self {
        Self { event_bus }
    }
}

impl OutboundWebhookPort for HostOutboundWebhookAdapter {
    fn enqueue_webhook<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        message: OutboundWebhookMessage,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        Box::pin(async move {
            let event_id = aifina_core::EventId::generate();
            let delivery_id = format!("wh_{}", event_id.as_str());
            let envelope = EventEnvelope {
                meta: EventMetadata {
                    event_id,
                    event_type: format!("sdk.webhook.outbound.{}", message.endpoint_key),
                    schema_version: 1,
                    kind: EventKind::Integration,
                    tenant_id: ctx.tenant_id.clone(),
                    org_id: ctx.org_id.clone(),
                    actor_id: ctx.actor_id.clone(),
                    actor_kind: ctx.actor_kind,
                    correlation_id: ctx.correlation_id.clone(),
                    causation_id: None,
                    idempotency_key: Some(message.idempotency_key.clone()),
                    occurred_at_utc_ms: 0,
                    producer: "aifina.sdk.webhooks".to_owned(),
                    partition_key: Some(ctx.org_id.as_str().to_owned()),
                    policy_epoch: ctx.policy_epoch,
                    headers: Default::default(),
                },
                payload: json!({
                    "deliveryId": delivery_id,
                    "endpointKey": message.endpoint_key,
                    "eventType": message.event_type,
                    "payloadJcs": message.payload_jcs,
                    "idempotencyKey": message.idempotency_key,
                }),
            };
            self.event_bus.publish(ctx, envelope).await?;
            Ok(delivery_id)
        })
    }
}

// -----------------------------------------------------------------------------
// 6. Real-Time Intent Adapter (`WsIntentHub`)
// -----------------------------------------------------------------------------

/// [`RealtimeIntentPort`] forwarding module updates to org-scoped [`WsIntentHub`].
pub struct HostRealtimeIntentAdapter {
    ws_hub: Arc<WsIntentHub>,
}

impl HostRealtimeIntentAdapter {
    /// Creates a new [`HostRealtimeIntentAdapter`].
    #[must_use]
    pub fn new(ws_hub: Arc<WsIntentHub>) -> Self {
        Self { ws_hub }
    }
}

impl RealtimeIntentPort for HostRealtimeIntentAdapter {
    fn emit_intent<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        channel: &'a str,
        event_type: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let _ = self.ws_hub.publish_event(
                &ctx.org_id,
                channel.to_owned(),
                event_type.to_owned(),
                payload,
            );
            Ok(())
        })
    }
}

// -----------------------------------------------------------------------------
// 7. Partner Context Host Adapter (read-only from ActivePartnerContext)
// -----------------------------------------------------------------------------

/// Read-only [`PartnerContextPort`] exposing active delegated partner context without
/// bypassing host authz boundaries.
#[derive(Default)]
pub struct HostPartnerContextAdapter;

impl PartnerContextPort for HostPartnerContextAdapter {
    fn resolve_partner_context<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Option<PartnerContext>, ProblemDetails>> {
        Box::pin(async move {
            let active = crate::partner_runtime::current_active_partner_ctx();
            Ok(active
                .filter(|p| p.org_id == ctx.org_id.as_str() || ctx.actor_kind == ActorKind::Human)
                .map(|p| PartnerContext {
                    partner_id: p.partner_firm_id,
                    brand_slug: "aifina".to_owned(),
                    staff_epoch: u64::try_from(p.staff_epoch).unwrap_or(0),
                    delegated_read_only: p.lane_role.is_none(),
                }))
        })
    }
}

// -----------------------------------------------------------------------------
// 8. Holding Consolidation Hook Runner
// -----------------------------------------------------------------------------

/// Executes all registered holding [`aifina_sdk::aifina_sdk_domain::ConsolidationHook`]s
/// under `ctx` scope and returns aggregated elimination adjustments.
pub async fn run_sdk_consolidation_hooks(
    host: &AifinaHost,
    ctx: &TenantCtx,
    as_of: BusinessDate,
) -> Result<Vec<EliminationAdjustment>, ProblemDetails> {
    let mut out = Vec::new();
    for hook in host.consolidation_hooks() {
        let mut items = hook.compute_eliminations(ctx, as_of).await?;
        out.append(&mut items);
    }
    Ok(out)
}

/// Verifies an HMAC-SHA256 webhook signature header in constant time.
#[must_use]
pub fn verify_webhook_hmac_sha256(secret: &[u8], raw_body: &[u8], signature_hex: &str) -> bool {
    let Ok(expected) = hex::decode(signature_hex.trim()) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return false;
    };
    mac.update(raw_body);
    let actual = mac.finalize().into_bytes();
    actual.as_slice().ct_eq(expected.as_slice()).into()
}

/// Registers all ecosystem host adapters on the SDK [`ServiceContainer`].
pub fn register_default_ecosystem_ports(
    di: &ServiceContainer,
    pii_vault: Arc<PiiVaultRuntime>,
    custody: Arc<dyn FileCustodyPort>,
    ws_hub: Arc<WsIntentHub>,
    event_bus: Arc<dyn EventBus>,
) -> Result<(), ProblemDetails> {
    di.register_default::<dyn PiiVaultPort>(
        "ecosystem.pii_vault",
        Arc::new(HostPiiVaultAdapter::new(pii_vault, Arc::clone(&custody))),
    )?;
    di.register_default::<dyn WormArchivePort>(
        "ecosystem.worm_archive",
        Arc::new(HostWormArchiveAdapter::new(Arc::clone(&custody))),
    )?;
    di.register_default::<dyn HitlApprovalPort>(
        "ecosystem.hitl",
        Arc::new(HostHitlApprovalAdapter::new(custody)),
    )?;
    register_opening_balance_loader(di)?;
    di.register_default::<dyn OutboundWebhookPort>(
        "ecosystem.outbound_webhooks",
        Arc::new(HostOutboundWebhookAdapter::new(event_bus)),
    )?;
    di.register_default::<dyn RealtimeIntentPort>(
        "ecosystem.realtime_intents",
        Arc::new(HostRealtimeIntentAdapter::new(ws_hub)),
    )?;
    di.register_default::<dyn PartnerContextPort>(
        "ecosystem.partner_context",
        Arc::new(HostPartnerContextAdapter),
    )?;
    Ok(())
}

// This adapter captures the ledger, so every domain reattachment must refresh it.
pub(crate) fn register_opening_balance_loader(di: &ServiceContainer) -> Result<(), ProblemDetails> {
    if let Some(ledger) = di.resolve::<dyn LedgerPostingPort>() {
        di.register_default::<dyn OpeningBalanceLoaderPort>(
            "ecosystem.opening_balances",
            Arc::new(HostOpeningBalanceLoaderAdapter::new(ledger)),
        )?;
    }
    Ok(())
}
