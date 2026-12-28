use crate::tenancy::{SignableTarget, SodGovernanceMode, TaxHygieneArt86Guard};
use aifina_core::{CommandReceiptId, OrgId, ProblemDetails, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, CustodyBlobRef, CustodyHoldMode,
    CustodyHoldReceipt, CustodyIntegrityVerdict, CustodyPutReceipt, FileCustodyPort, QueryPage,
    QueryRequest, SemanticQuery,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

/// Default in-memory [`CommandBus`] validating CQRS wiring.
pub(super) struct DefaultInMemoryCommandBus;

impl CommandBus for DefaultInMemoryCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if cmd.command_key == "bank.batch_sign_payment_orders"
                || cmd.payload.get("targets").is_some()
            {
                let raw_targets = cmd
                    .payload
                    .get("targets")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            "batch signing requires a non-empty `targets` array",
                        )
                    })?;
                let mut targets = Vec::with_capacity(raw_targets.len());
                for (idx, item) in raw_targets.iter().enumerate() {
                    let inn = item
                        .get("inn")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.validation.invalid_payload",
                                format!("targets[{idx}] missing string field `inn`"),
                            )
                        })?
                        .to_owned();
                    let target_org = match item.get("legalEntityId").and_then(Value::as_str) {
                        Some(raw_org) => OrgId::parse(raw_org).map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.validation.invalid_payload",
                                format!("targets[{idx}] invalid legalEntityId: {e}"),
                            )
                        })?,
                        None => ctx.org_id.clone(),
                    };
                    targets.push(SignableTarget {
                        org_id: target_org,
                        inn,
                        document_id: item
                            .get("documentId")
                            .and_then(Value::as_str)
                            .unwrap_or("doc_unknown")
                            .to_owned(),
                        document_kind: item
                            .get("documentKind")
                            .and_then(Value::as_str)
                            .unwrap_or("payment_order")
                            .to_owned(),
                    });
                }
                TaxHygieneArt86Guard::assert_single_org_batch_sign(
                    &targets,
                    SodGovernanceMode::ControlledMatrix,
                    &ctx.active_role_id,
                )?;
            }
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            })
        })
    }
}

/// Default in-memory [`SemanticQuery`] validating CQRS read wiring.
pub(super) struct DefaultInMemorySemanticQuery;

impl SemanticQuery for DefaultInMemorySemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            Ok(QueryPage {
                data: json!({
                    "orgId": ctx.org_id.to_string(),
                    "tenantId": ctx.tenant_id.to_string(),
                    "activeRoleId": ctx.active_role_id,
                    "policyEpoch": ctx.policy_epoch,
                    "viewKey": query.view_key,
                }),
                next_cursor: None,
            })
        })
    }
}

type CustodyBlobMap = HashMap<(String, String), (Vec<u8>, String)>;
type CustodyHoldMap = HashMap<(String, String), (CustodyHoldMode, i64)>;

/// In-memory content-addressed WORM [`FileCustodyPort`] supporting `streaming_artifact` and 423 Legal Hold.
#[derive(Default)]
pub struct InMemoryFileCustody {
    blobs: Mutex<CustodyBlobMap>,
    holds: Mutex<CustodyHoldMap>,
}

impl FileCustodyPort for InMemoryFileCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        bytes: &'a [u8],
        _content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        let org = org_id.to_string();
        let data = bytes.to_vec();
        Box::pin(async move {
            let sha = hex::encode(Sha256::digest(&data));
            let blob_ref = CustodyBlobRef(format!("vault://sha256/{sha}"));
            let size_bytes = u64::try_from(data.len()).unwrap_or(0);
            let mut guard = self.blobs.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            let key = (org, blob_ref.0.clone());
            let deduplicated = guard.contains_key(&key);
            guard.entry(key).or_insert((data, sha.clone()));
            Ok(CustodyPutReceipt {
                blob_ref,
                sha256_hex: sha,
                size_bytes,
                deduplicated,
            })
        })
    }

    fn get_blob_stream<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        range_start: Option<u64>,
        range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        Box::pin(async move {
            let guard = self.blobs.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            let Some((data, _)) = guard.get(&key) else {
                return Err(ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    format!("custody blob `{}` not found", key.1),
                ));
            };
            if let (Some(s), Some(e)) = (range_start, range_end_inclusive) {
                let s_idx = usize::try_from(s).unwrap_or(0);
                let e_idx = usize::try_from(e)
                    .unwrap_or(0)
                    .min(data.len().saturating_sub(1));
                if s_idx > e_idx || s_idx >= data.len() {
                    return Ok(Vec::new());
                }
                return Ok(data[s_idx..=e_idx].to_vec());
            }
            Ok(data.clone())
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        let bref = blob_ref.clone();
        Box::pin(async move {
            let mut guard = self.holds.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            guard.insert(key, (mode, retain_until_epoch_seconds));
            Ok(CustodyHoldReceipt {
                blob_ref: bref,
                mode,
                retain_until_epoch_seconds,
                locked_http_423: true,
            })
        })
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        let bref = blob_ref.clone();
        Box::pin(async move {
            let guard = self.blobs.lock().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "custody lock poisoned",
                )
            })?;
            let Some((data, expected)) = guard.get(&key) else {
                return Err(ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    "custody blob not found",
                ));
            };
            let actual = hex::encode(Sha256::digest(data));
            Ok(CustodyIntegrityVerdict {
                blob_ref: bref,
                intact: actual == *expected,
                expected_sha256_hex: expected.clone(),
                actual_sha256_hex: actual,
            })
        })
    }

    fn delete_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let key = (org_id.to_string(), blob_ref.0.clone());
        Box::pin(async move {
            if let Ok(holds) = self.holds.lock()
                && holds.contains_key(&key)
            {
                return Err(aifina_core::problem_from_code(
                    "aifina.archive.legal_hold_locked",
                    format!("blob `{}` is protected by 402-FZ WORM/Legal Hold", key.1),
                ));
            }
            if let Ok(mut blobs) = self.blobs.lock() {
                blobs.remove(&key);
            }
            Ok(())
        })
    }
}
