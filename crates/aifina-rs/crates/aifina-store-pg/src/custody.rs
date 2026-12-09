//! PostgreSQL-backed WORM / Content-Addressed [`FileCustodyPort`] (`public.custody_blob`)
//! shared across server restarts and peer replicas under Paired `FORCE RLS`.

use std::future::Future;
use std::sync::Arc;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort,
};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::placement_router::PlacementRouter;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, begin_read_tx};
use crate::token_bucket::PerOrgTokenBucket;

#[derive(Clone)]
struct PgCustodyCallContext {
    tenant_ctx: TenantCtx,
    held_shared_pod_permit: bool,
}

tokio::task_local! {
    static PG_CUSTODY_CALL_CTX: PgCustodyCallContext;
}

/// Runs `fut` with a verified [`TenantCtx`] and Shared-Pod permit ownership flag scoped for
/// [`PgFileCustody`] operations invoked during HTTP request handling.
pub async fn with_pg_custody_context<F: Future>(
    tenant_ctx: TenantCtx,
    held_shared_pod_permit: bool,
    fut: F,
) -> F::Output {
    PG_CUSTODY_CALL_CTX
        .scope(
            PgCustodyCallContext {
                tenant_ctx,
                held_shared_pod_permit,
            },
            fut,
        )
        .await
}

/// Shared PostgreSQL 19 [`FileCustodyPort`] persisting content-addressed immutable blobs and
/// 402-FZ WORM/Legal Holds in `public.custody_blob` (Paired `FORCE RLS` on `org_id`).
pub struct PgFileCustody {
    router: Arc<PlacementRouter>,
    admission: Arc<PerOrgTokenBucket>,
}

impl PgFileCustody {
    /// Constructs a [`PgFileCustody`] backed by `router` and `admission`.
    #[must_use]
    pub fn new(router: Arc<PlacementRouter>, admission: Arc<PerOrgTokenBucket>) -> Self {
        Self { router, admission }
    }

    fn resolve_call_ctx(org_id: &OrgId) -> (TenantCtx, bool) {
        if let Ok(scoped) = PG_CUSTODY_CALL_CTX.try_with(Clone::clone)
            && scoped.tenant_ctx.org_id == *org_id
        {
            return (scoped.tenant_ctx, scoped.held_shared_pod_permit);
        }
        let fallback_ctx = TenantCtx {
            tenant_id: TenantId::from_parts(1_700_000_000_000, 0, 1),
            org_id: org_id.clone(),
            actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
            actor_kind: ActorKind::Service,
            session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
            active_role_id: "system_custody".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: String::new(),
            read_sensitive: false,
        };
        (fallback_ctx, false)
    }
}

impl aifina_ports::custody::ArchiveCustodyPort for PgFileCustody {}

impl FileCustodyPort for PgFileCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        bytes: &'a [u8],
        content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        let org = org_id.clone();
        let data = bytes.to_vec();
        let ctype = content_type.to_owned();
        Box::pin(async move {
            let sha = hex::encode(Sha256::digest(&data));
            let blob_ref = CustodyBlobRef(format!("vault://sha256/{sha}"));
            let size_bytes = u64::try_from(data.len()).unwrap_or(0);
            let size_i64 = i64::try_from(data.len()).map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.http.payload_too_large",
                    "custody blob exceeds i64 size bound",
                )
            })?;
            let (ctx, held_permit) = Self::resolve_call_ctx(&org);
            let org_str = org.as_str().to_owned();
            let bref_str = blob_ref.0.clone();
            let sha_c = sha.clone();

            let (inserted, _lsn) = self
                .router
                .execute_fenced_write_with_admission(
                    &ctx,
                    &self.admission,
                    held_permit,
                    ctx.visible_direction_ids.as_str(),
                    ctx.read_sensitive,
                    move |tx| {
                        let o = org_str.clone();
                        let br = bref_str.clone();
                        let s = sha_c.clone();
                        let ct = ctype.clone();
                        let payload = data.clone();
                        Box::pin(async move {
                            let row = sqlx::query(
                                "INSERT INTO public.custody_blob
                                     (org_id, blob_ref, sha256_hex, content_type, size_bytes, payload_bytes)
                                 VALUES ($1, $2, $3, $4, $5, $6)
                                 ON CONFLICT (org_id, blob_ref) DO NOTHING
                                 RETURNING blob_ref",
                            )
                            .bind(&o)
                            .bind(&br)
                            .bind(&s)
                            .bind(&ct)
                            .bind(size_i64)
                            .bind(&payload)
                            .fetch_optional(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            Ok(row.is_some())
                        })
                    },
                )
                .await
                .map_err(|e| e.to_problem_details())?;

            Ok(CustodyPutReceipt {
                blob_ref,
                sha256_hex: sha,
                size_bytes,
                deduplicated: !inserted,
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
        let org = org_id.clone();
        let bref = blob_ref.0.clone();
        Box::pin(async move {
            let (ctx, _) = Self::resolve_call_ctx(&org);
            let route = self
                .router
                .resolve(org.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let prologue =
                TenantPrologueCtx::from_verified_tenant_ctx(&ctx, route.placement_epoch, false)
                    .map_err(|e| e.to_problem_details())?;
            let mut tx = begin_read_tx(&route.rw_pool, &prologue)
                .await
                .map_err(|e| e.to_problem_details())?;

            let res: Result<Option<Vec<u8>>, PgStoreError> =
                if let (Some(s), Some(e)) = (range_start, range_end_inclusive) {
                    if s > e {
                        Ok(Some(Vec::new()))
                    } else {
                        let pg_start = i32::try_from(s.saturating_add(1)).unwrap_or(i32::MAX);
                        let pg_len = i32::try_from(e.saturating_sub(s).saturating_add(1))
                            .unwrap_or(i32::MAX);
                        sqlx::query_scalar(
                            "SELECT substring(payload_bytes FROM $3 FOR $4)
                             FROM public.custody_blob
                             WHERE org_id = $1 AND blob_ref = $2",
                        )
                        .bind(org.as_str())
                        .bind(&bref)
                        .bind(pg_start)
                        .bind(pg_len)
                        .fetch_optional(tx.conn())
                        .await
                        .map_err(|err| PgStoreError::Backend(err.to_string()))
                    }
                } else {
                    sqlx::query_scalar(
                        "SELECT payload_bytes
                         FROM public.custody_blob
                         WHERE org_id = $1 AND blob_ref = $2",
                    )
                    .bind(org.as_str())
                    .bind(&bref)
                    .fetch_optional(tx.conn())
                    .await
                    .map_err(|err| PgStoreError::Backend(err.to_string()))
                };

            match res {
                Ok(Some(bytes)) => {
                    tx.commit().await.map_err(|e| e.to_problem_details())?;
                    Ok(bytes)
                }
                Ok(None) => {
                    tx.commit().await.map_err(|e| e.to_problem_details())?;
                    Err(ProblemDetails::from_code(
                        "aifina.resource.not_found",
                        format!("custody blob `{bref}` not found"),
                    ))
                }
                Err(err) => {
                    let _ = tx.rollback().await;
                    Err(err.to_problem_details())
                }
            }
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        let org = org_id.clone();
        let bref = blob_ref.clone();
        let mode_sql = match mode {
            CustodyHoldMode::WormRetention => "WORM_RETENTION",
            CustodyHoldMode::LegalHold => "LEGAL_HOLD",
        };
        Box::pin(async move {
            let (ctx, held_permit) = Self::resolve_call_ctx(&org);
            let org_str = org.as_str().to_owned();
            let bref_str = bref.0.clone();

            let (updated, _lsn) = self
                .router
                .execute_fenced_write_with_admission(
                    &ctx,
                    &self.admission,
                    held_permit,
                    ctx.visible_direction_ids.as_str(),
                    ctx.read_sensitive,
                    move |tx| {
                        let o = org_str.clone();
                        let br = bref_str.clone();
                        Box::pin(async move {
                            let res = sqlx::query_as::<_, (String, i64)>(
                                "UPDATE public.custody_blob
                                 SET hold_mode = CASE
                                         WHEN hold_mode = 'LEGAL_HOLD' THEN 'LEGAL_HOLD'
                                         ELSE $3
                                     END,
                                     retain_until_epoch_secs = GREATEST(
                                         COALESCE(retain_until_epoch_secs, $4),
                                         $4
                                     )
                                 WHERE org_id = $1 AND blob_ref = $2 RETURNING hold_mode, retain_until_epoch_secs",
                            )
                            .bind(&o)
                            .bind(&br)
                            .bind(mode_sql)
                            .bind(retain_until_epoch_seconds)
                            .fetch_optional(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            Ok(res)
                        })
                    },
                )
                .await
                .map_err(|e| e.to_problem_details())?;

            let Some((stored_mode, retain_until_epoch_seconds)) = updated else {
                return Err(ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    format!("custody blob `{}` not found", bref.0),
                ));
            };
            let mode = if stored_mode == "LEGAL_HOLD" {
                CustodyHoldMode::LegalHold
            } else {
                CustodyHoldMode::WormRetention
            };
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
        let org = org_id.clone();
        let bref = blob_ref.clone();
        Box::pin(async move {
            let (ctx, _) = Self::resolve_call_ctx(&org);
            let route = self
                .router
                .resolve(org.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let prologue =
                TenantPrologueCtx::from_verified_tenant_ctx(&ctx, route.placement_epoch, false)
                    .map_err(|e| e.to_problem_details())?;
            let mut tx = begin_read_tx(&route.rw_pool, &prologue)
                .await
                .map_err(|e| e.to_problem_details())?;

            let row = sqlx::query(
                "SELECT sha256_hex, payload_bytes
                 FROM public.custody_blob
                 WHERE org_id = $1 AND blob_ref = $2",
            )
            .bind(org.as_str())
            .bind(&bref.0)
            .fetch_optional(tx.conn())
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()).to_problem_details());

            match row {
                Ok(Some(r)) => {
                    tx.commit().await.map_err(|e| e.to_problem_details())?;
                    let expected: String = r.get("sha256_hex");
                    let payload: Vec<u8> = r.get("payload_bytes");
                    let actual = hex::encode(Sha256::digest(&payload));
                    Ok(CustodyIntegrityVerdict {
                        blob_ref: bref,
                        intact: actual == expected,
                        expected_sha256_hex: expected,
                        actual_sha256_hex: actual,
                    })
                }
                Ok(None) => {
                    tx.commit().await.map_err(|e| e.to_problem_details())?;
                    Err(ProblemDetails::from_code(
                        "aifina.resource.not_found",
                        format!("custody blob `{}` not found", bref.0),
                    ))
                }
                Err(prob) => {
                    let _ = tx.rollback().await;
                    Err(prob)
                }
            }
        })
    }

    fn delete_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let org = org_id.clone();
        let bref = blob_ref.0.clone();
        Box::pin(async move {
            let (ctx, held_permit) = Self::resolve_call_ctx(&org);
            let org_str = org.as_str().to_owned();
            let bref_c = bref.clone();

            let (locked, _lsn) = self
                .router
                .execute_fenced_write_with_admission(
                    &ctx,
                    &self.admission,
                    held_permit,
                    ctx.visible_direction_ids.as_str(),
                    ctx.read_sensitive,
                    move |tx| {
                        let o = org_str.clone();
                        let br = bref_c.clone();
                        Box::pin(async move {
                            let hold: Option<bool> = sqlx::query_scalar(
                                "SELECT COALESCE(hold_mode = 'LEGAL_HOLD' OR (hold_mode='WORM_RETENTION' AND (retain_until_epoch_secs IS NULL OR retain_until_epoch_secs >= $3)),FALSE)
                                 FROM public.custody_blob
                                 WHERE org_id = $1 AND blob_ref = $2
                                 FOR UPDATE",
                            )
                            .bind(&o)
                            .bind(&br)
                            .bind(jiff::Timestamp::now().as_second())
                            .fetch_optional(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            if hold == Some(true) {
                                return Ok(true);
                            }
                            sqlx::query(
                                "DELETE FROM public.custody_blob
                                 WHERE org_id = $1 AND blob_ref = $2",
                            )
                            .bind(&o)
                            .bind(&br)
                            .execute(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            Ok(false)
                        })
                    },
                )
                .await
                .map_err(|e| e.to_problem_details())?;

            if locked {
                return Err(ProblemDetails::from_code(
                    "aifina.archive.legal_hold_locked",
                    format!("blob `{bref}` is protected by 402-FZ WORM/Legal Hold"),
                )
                .with_status(423));
            }
            Ok(())
        })
    }
}
