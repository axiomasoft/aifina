//! Durable crash-safe `ControLLM` AI credit ledger (`RESERVE -> SETTLE | EXPIRE_RELEASE`)
//! scoped per `(account, billing_month, operation_key)` with mandatory TX1 lease verification,
//! and `maxActiveOrgs` quota checking on PostgreSQL 19.

use aifina_core::{ProblemDetails, ProblemViolation, TenantCtx};
use aifina_licensing::{
    CreditReserveRequest, CreditSettleRequest, compute_operation_key_uuidv5,
    extract_period_ym_from_epoch_secs, parse_period_ym,
};
use sqlx::Row;

use super::PgEntitlementStore;
pub use super::credits_types::{CreditReserveOutcome, CreditSettleOutcome, PgCreditLedgerState};
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

const DEFAULT_LEASE_TTL_SECS: i64 = 300;

fn generate_opaque_lease_token() -> Result<String, ProblemDetails> {
    let mut rnd = [0u8; 16];
    getrandom::fill(&mut rnd).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("CSPRNG error generating lease token: {e}"),
        )
    })?;
    Ok(format!("lt_{}", hex::encode(rnd)))
}

fn credits_exhausted_problem(available: i64, requested: i64) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.license.slot_not_entitled",
        format!("AI credits exhausted: requested {requested} minor > available {available} minor"),
    )
    .with_hint("Continue in Deterministic mode or replenish AI credits.")
    .with_status(402)
    .with_violations(vec![ProblemViolation {
        field: "monthlyAiCreditsMinor".to_owned(),
        code: "ai_credits_exhausted".to_owned(),
        message: format!(
            "Available AI credits {available} minor insufficient for {requested} minor"
        ),
    }])
}

fn tx1_lease_conflict(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.conflict.revision_mismatch", detail).with_status(409)
}

impl PgEntitlementStore {
    /// Durable `RESERVE` scoped to `(account_id, billing_month, UUIDv5(plan_id, step))`,
    /// bound to an active verified TX1 `cmd_receipt` (`id`, `lease_token`, DB deadline).
    pub async fn reserve_ai_credits(
        &self,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
    ) -> Result<CreditReserveOutcome, ProblemDetails> {
        self.reserve(ctx, req, false).await
    }

    /// Reserve for a provider journal with an independently committed TX1. Its hold remains
    /// until explicit reconciliation, including when provider acknowledgement arrives late.
    pub(crate) async fn reserve(
        &self,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
        managed: bool,
    ) -> Result<CreditReserveOutcome, ProblemDetails> {
        let now_secs = Self::now_epoch_secs();
        self.enforce_http_admission(
            ctx,
            "POST",
            "/api/v1/ai/agent/reserve",
            &serde_json::Value::Null,
        )
        .await?;
        let diag = self.diagnose_for_org(ctx, now_secs).await?;
        if !diag.active_slots.iter().any(|s| s == "addon:ai_autopilot") {
            return Err(ProblemDetails::from_code(
                "aifina.license.slot_not_entitled",
                "addon:ai_autopilot slot is not active in signed .axlic",
            ));
        }
        let account_id = diag.account_id.as_deref().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.license.read_only_grace_expired",
                "no verified .axlic envelope bound to organization",
            )
        })?;
        if !req.org_id.is_empty() && req.org_id != ctx.org_id.as_str() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "CreditReserveRequest org_id does not match authenticated org",
            )
            .with_status(403));
        }
        if !req.tenant_account_id.is_empty() && req.tenant_account_id != account_id {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "CreditReserveRequest tenant_account_id does not match verified org account",
            )
            .with_status(403));
        }

        let Some(ref tx1) = req.tx1_binding else {
            return Err(tx1_lease_conflict(
                "AI credit RESERVE requires an active durable TX1 lease binding",
            ));
        };
        if tx1.cmd_receipt_id.trim().is_empty() || tx1.lease_token.trim().is_empty() {
            return Err(tx1_lease_conflict(
                "TX1 lease binding requires non-empty cmd_receipt_id and lease_token",
            ));
        }
        if req.request_fingerprint.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "request_fingerprint must be non-empty",
            ));
        }
        let amount = req.max_estimated_minor;
        if amount <= 0 {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "max_estimated_minor must be > 0",
            ));
        }
        let period_ym = if req.billing_month.is_empty() {
            extract_period_ym_from_epoch_secs(now_secs)
        } else {
            req.billing_month.trim().to_owned()
        };
        let _ = parse_period_ym(&period_ym)?;
        let requested_ttl = if req.requested_ttl_secs <= 0 {
            DEFAULT_LEASE_TTL_SECS
        } else {
            req.requested_ttl_secs
        };
        let monthly_limit = diag.monthly_ai_credits_minor.parse::<i64>().unwrap_or(0);
        let op_key = compute_operation_key_uuidv5(&req.plan_id, &req.step);
        let mut token = generate_opaque_lease_token()?;
        if managed {
            token = format!("amt_{}", tx1.lease_token);
        }

        let route = self
            .router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let prologue =
            TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
                .map_err(|e| e.to_problem_details())?;

        let row = if let Some(cp_pool) = self.cp_pool.as_ref() {
            // Hold a FOR SHARE lock on the pod's `cmd_receipt` while validating TX1 ownership
            // and invoking CP `cp_reserve_ai_credits`, preventing superseded/expired TX1 workers
            // from acquiring a credit reservation.
            let mut tx_pod = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                .await
                .map_err(|e| e.to_problem_details())?;
            let rcpt = sqlx::query(
                "SELECT status, lease_token, lease_until_epoch_secs, EXTRACT(EPOCH FROM now())::BIGINT AS db_now_secs
                 FROM public.cmd_receipt
                 WHERE org_id = $1 AND id = $2
                 FOR SHARE",
            )
            .bind(ctx.org_id.as_str())
            .bind(&tx1.cmd_receipt_id)
            .fetch_optional(tx_pod.conn())
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;

            let Some(r) = rcpt else {
                let _ = tx_pod.rollback().await;
                return Err(tx1_lease_conflict(
                    "TX1 cmd_receipt not found for AI credit RESERVE",
                ));
            };
            let rcpt_status: String = r.get("status");
            let rcpt_token: Option<String> = r.get("lease_token");
            let rcpt_until: Option<i64> = r.get("lease_until_epoch_secs");
            let db_now_secs: i64 = r.get("db_now_secs");
            if rcpt_status != "IN_PROGRESS"
                || rcpt_token.as_deref() != Some(tx1.lease_token.as_str())
            {
                let _ = tx_pod.rollback().await;
                return Err(tx1_lease_conflict(
                    "TX1 lease is superseded, completed, or owned by another worker",
                ));
            }
            let db_deadline = rcpt_until.unwrap_or(0);
            let eff_deadline = tx1
                .deadline_epoch_secs
                .map_or(db_deadline, |d| db_deadline.min(d));
            if eff_deadline <= db_now_secs {
                let _ = tx_pod.rollback().await;
                return Err(tx1_lease_conflict(
                    "TX1 idempotency lease has expired before AI credit RESERVE",
                ));
            }
            let eff_ttl = requested_ttl
                .min(eff_deadline.saturating_sub(db_now_secs))
                .max(1);

            let cp_res = sqlx::query(
                "SELECT outcome, lease_token, reserved_minor, spent_minor, limit_minor
                 FROM aifina_cp.cp_reserve_ai_credits($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
            )
            .bind(&op_key)
            .bind(account_id)
            .bind(ctx.org_id.as_str())
            .bind(&req.plan_id)
            .bind(&req.step)
            .bind(&period_ym)
            .bind(monthly_limit)
            .bind(amount)
            .bind(eff_ttl)
            .bind(&token)
            .bind(&tx1.cmd_receipt_id)
            .bind(&tx1.lease_token)
            .bind(eff_deadline)
            .bind(&req.request_fingerprint)
            .fetch_one(cp_pool)
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details());
            let _ = tx_pod.rollback().await;
            cp_res?
        } else {
            let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                .await
                .map_err(|e| e.to_problem_details())?;
            let b_id = Self::deterministic_ulid(
                "aic",
                &format!("budget:{}:{period_ym}", ctx.org_id.as_str()),
            );
            let r_id = Self::deterministic_ulid(
                "air",
                &format!("res:{}:{period_ym}:{op_key}", ctx.org_id.as_str()),
            );
            let row = sqlx::query(
                "SELECT outcome, lease_token, reserved_minor, spent_minor, limit_minor
                 FROM axioma.lic_reserve_ai_credits($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
            )
            .bind(&b_id)
            .bind(&r_id)
            .bind(ctx.org_id.as_str())
            .bind(&op_key)
            .bind(&req.plan_id)
            .bind(&req.step)
            .bind(&period_ym)
            .bind(monthly_limit)
            .bind(amount)
            .bind(requested_ttl)
            .bind(&token)
            .bind(&tx1.cmd_receipt_id)
            .bind(&tx1.lease_token)
            .bind(tx1.deadline_epoch_secs)
            .bind(&req.request_fingerprint)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, account_id).to_problem_details())?;
            tx.commit().await.map_err(|e| e.to_problem_details())?;
            row
        };

        let outcome: String = row.get("outcome");
        let ledger = PgCreditLedgerState {
            reserved_minor: row.get("reserved_minor"),
            spent_minor: row.get("spent_minor"),
            limit_minor: row.get("limit_minor"),
        };
        match outcome.as_str() {
            "RESERVED" | "IDEMPOTENT_ACTIVE_LEASE" => Ok(CreditReserveOutcome {
                operation_key_uuid: op_key,
                lease_token: row.get("lease_token"),
                idempotent_replayed: outcome == "IDEMPOTENT_ACTIVE_LEASE",
                ledger,
            }),
            "EXHAUSTED" => Err(credits_exhausted_problem(ledger.available_minor(), amount)),
            "ALREADY_SETTLED" => Err(tx1_lease_conflict("AI credit operation already settled")),
            "CONFLICT_MISMATCH" => Err(tx1_lease_conflict(
                "AI credit operation key already active with different owner, fingerprint, estimate, or TX1 lease",
            )),
            "TX1_LEASE_INVALID" | "TX1_LEASE_EXPIRED" => Err(tx1_lease_conflict(format!(
                "AI credit RESERVE rejected: {outcome}"
            ))),
            other => Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("unexpected credit reserve outcome `{other}`"),
            )),
        }
    }

    /// Durable `SETTLE` matching `(account_id, period_ym, operation_key, lease_token)`.
    pub async fn settle_ai_credits(
        &self,
        ctx: &TenantCtx,
        req: &CreditSettleRequest,
    ) -> Result<CreditSettleOutcome, ProblemDetails> {
        let now_secs = Self::now_epoch_secs();
        let op_key = &req.operation_key;
        let actual = req.actual_minor;
        let period_ym = if req.billing_month.is_empty() {
            extract_period_ym_from_epoch_secs(now_secs)
        } else {
            req.billing_month.trim().to_owned()
        };
        let _ = parse_period_ym(&period_ym)?;

        let row = if let Some(cp_pool) = self.cp_pool.as_ref() {
            let verified_account = self
                .router
                .lookup_tenant_id_for_org(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.auth.permission_denied",
                        "organization has no verified Control Plane account placement",
                    )
                    .with_status(403)
                })?;
            if !req.tenant_account_id.is_empty() && req.tenant_account_id != verified_account {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "CreditSettleRequest tenant_account_id does not match verified placement",
                )
                .with_status(403));
            }
            sqlx::query(
                "SELECT outcome, reserved_minor, spent_minor, limit_minor
                 FROM aifina_cp.cp_settle_ai_credits($1,$2,$3,$4,$5)",
            )
            .bind(&verified_account)
            .bind(&period_ym)
            .bind(op_key)
            .bind(req.lease_token.as_str())
            .bind(actual)
            .fetch_one(cp_pool)
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?
        } else {
            let route = self
                .router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let prologue =
                TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
                    .map_err(|e| e.to_problem_details())?;
            let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                .await
                .map_err(|e| e.to_problem_details())?;
            let row = sqlx::query(
                "SELECT outcome, reserved_minor, spent_minor, limit_minor
                 FROM axioma.lic_settle_ai_credits($1,$2,$3,$4,$5)",
            )
            .bind(ctx.org_id.as_str())
            .bind(&period_ym)
            .bind(op_key)
            .bind(req.lease_token.as_str())
            .bind(actual)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;
            tx.commit().await.map_err(|e| e.to_problem_details())?;
            row
        };

        let outcome: String = row.get("outcome");
        let ledger = PgCreditLedgerState {
            reserved_minor: row.get("reserved_minor"),
            spent_minor: row.get("spent_minor"),
            limit_minor: row.get("limit_minor"),
        };
        match outcome.as_str() {
            "SETTLED" => Ok(CreditSettleOutcome { ledger }),
            "FOREIGN_LEASE_TOKEN" => Err(tx1_lease_conflict(
                "lease_token mismatch on AI credit SETTLE",
            )),
            "LEASE_EXPIRED" | "EXPIRE_RELEASED" => Err(tx1_lease_conflict(
                "AI credit lease already expired and released",
            )),
            "ALREADY_SETTLED" => Err(tx1_lease_conflict("AI credit operation already settled")),
            "ACTUAL_EXCEEDS_RESERVED" => Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "actual_minor exceeds reserved_minor",
            )),
            _ => Err(ProblemDetails::from_code(
                "aifina.validation.not_found",
                format!("AI credit reservation `{op_key}` not found (`{outcome}`)"),
            )),
        }
    }

    /// Runs `EXPIRE_RELEASE` across Control Plane and all registered pod RW pools (`0` background leaks).
    pub async fn expire_release_stale_credit_leases(&self) -> Result<i64, ProblemDetails> {
        let mut released = 0i64;
        if let Some(cp_pool) = self.cp_pool.as_ref() {
            let n: i32 = sqlx::query_scalar("SELECT aifina_cp.cp_expire_release_ai_credits()")
                .fetch_one(cp_pool)
                .await
                .map_err(|e| map_sqlx_error(e, "cp_expire_release").to_problem_details())?;
            released += i64::from(n);
        }
        for (pod_id, rw_pool) in self.router.registered_pod_rw_pools() {
            let n: i32 = sqlx::query_scalar("SELECT axioma.lic_expire_release_ai_credits()")
                .fetch_one(&rw_pool)
                .await
                .map_err(|e| map_sqlx_error(e, &pod_id).to_problem_details())?;
            released += i64::from(n);
        }
        Ok(released)
    }
}
