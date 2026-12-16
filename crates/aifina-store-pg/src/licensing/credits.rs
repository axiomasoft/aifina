//! Durable crash-safe `ControLLM` AI credit ledger (`HELD -> DISPATCHING -> SETTLED`)
//! scoped per `(account, billing_month, operation_key)` with mandatory TX1 lease verification,
//! and `maxActiveOrgs` quota checking on PostgreSQL 19.

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_licensing::{
    CreditReserveRequest, CreditSettleRequest, extract_period_ym_from_epoch_secs, parse_period_ym,
};
pub use aifina_store_sqlite::licensing::credits::CreditEvent;
use aifina_store_sqlite::licensing::credits::usage::{cap_exceeded, operation_key, tariff};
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
        self.reserve(ctx, req, false, None).await
    }

    /// Freeze the trusted quote for a token-priced hold.
    pub async fn reserve_token_credits(
        &self,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
        ticks_per_token: i64,
    ) -> Result<CreditReserveOutcome, ProblemDetails> {
        self.reserve(ctx, req, false, Some(ticks_per_token)).await
    }

    /// Reserve for a provider journal with an independently committed TX1.
    pub(crate) async fn reserve(
        &self,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
        managed: bool,
        rate: Option<i64>,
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
        let plan = tariff(|slot| diag.active_slots.iter().any(|s| s == slot))?;
        let tariff = format!("{plan}@{}", diag.tariffler_policy_epoch);
        let r_id = PrefixedUlid::generate("ail").map_err(|e| tx1_lease_conflict(e.to_string()))?;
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
        if amount <= 0 || rate.is_some_and(|n| n < 0) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid estimate or token rate",
            )
            .with_status(422));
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
        let op_key = operation_key(&req.plan_id, &req.step);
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
                 FROM aifina_cp.cp_reserve_ai_credits($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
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
            .bind(&tariff)
            .bind(r_id.as_str())
            .bind(rate)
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
            let row = sqlx::query(
                "SELECT outcome, lease_token, reserved_minor, spent_minor, limit_minor
                 FROM axioma.lic_reserve_ai_credits($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
            )
            .bind(&b_id)
            .bind(r_id.as_str())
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
            .bind(&tariff)
            .bind(rate)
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
            "HELD" | "IDEMPOTENT_ACTIVE_LEASE" => Ok(CreditReserveOutcome {
                operation_key_uuid: op_key,
                lease_token: row.get("lease_token"),
                idempotent_replayed: outcome == "IDEMPOTENT_ACTIVE_LEASE",
                ledger,
            }),
            "CAP_EXCEEDED" => Err(cap_exceeded()),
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
        self.apply_credit_event(ctx, req, CreditEvent::Settle).await
    }

    /// Apply a provider transition against the original period, even after restart.
    pub async fn apply_credit_event(
        &self,
        ctx: &TenantCtx,
        req: &CreditSettleRequest,
        event: CreditEvent,
    ) -> Result<CreditSettleOutcome, ProblemDetails> {
        let op_key = &req.operation_key;
        let (target, actual, ticks) = event.charge(req.actual_minor)?;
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
                 FROM aifina_cp.cp_settle_ai_credits($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(&verified_account)
            .bind(event.rate())
            .bind(op_key)
            .bind(req.lease_token.as_str())
            .bind(actual)
            .bind(target)
            .bind(ticks)
            .bind(ctx.org_id.as_str())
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
                 FROM axioma.lic_settle_ai_credits($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(ctx.org_id.as_str())
            .bind(event.rate())
            .bind(op_key)
            .bind(req.lease_token.as_str())
            .bind(actual)
            .bind(target)
            .bind(ticks)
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
            "CONFLICT_MISMATCH" => Err(tx1_lease_conflict("Credit transition or receipt mismatch")),
            "ACTUAL_EXCEEDS_RESERVED" => Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "actual_minor exceeds reserved_minor",
            )
            .with_status(422)),
            _ => Err(ProblemDetails::from_code(
                "aifina.validation.not_found",
                "AI credit reservation not found",
            )
            .with_status(404)),
        }
    }

    /// Runs `EXPIRE_RELEASE` across the control plane and active tenant placements.
    pub async fn expire_release_stale_credit_leases(&self) -> Result<i64, ProblemDetails> {
        let mut released = 0i64;
        if let Some(cp_pool) = self.cp_pool.as_ref() {
            let n: i32 = sqlx::query_scalar("SELECT aifina_cp.cp_expire_release_ai_credits()")
                .fetch_one(cp_pool)
                .await
                .map_err(|e| map_sqlx_error(e, "cp_expire_release").to_problem_details())?;
            released += i64::from(n);
        }
        // Even a zero-row UPDATE fires the pod's statement-level admission guard.
        for ctx in self.assistant_recovery_contexts().await? {
            let org = ctx.org_id.as_str();
            let route = self
                .router
                .resolve(org)
                .await
                .map_err(|e| e.to_problem_details())?;
            let scope =
                TenantPrologueCtx::from_verified_tenant_ctx(&ctx, route.placement_epoch, false)
                    .map_err(|e| e.to_problem_details())?;
            let mut tx = crate::begin_write_tx(&route.rw_pool, &scope)
                .await
                .map_err(|e| e.to_problem_details())?;
            let n: i32 = sqlx::query_scalar("SELECT axioma.lic_expire_release_ai_credits()")
                .fetch_one(tx.conn())
                .await
                .map_err(|e| map_sqlx_error(e, org).to_problem_details())?;
            tx.commit().await.map_err(|e| e.to_problem_details())?;
            released += i64::from(n);
        }
        Ok(released)
    }
}
