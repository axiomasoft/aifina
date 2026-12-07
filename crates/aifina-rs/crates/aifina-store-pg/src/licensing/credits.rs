//! Durable crash-safe `ControLLM` AI credit ledger (`RESERVE -> SETTLE | EXPIRE_RELEASE`)
//! and `maxActiveOrgs` quota checking on PostgreSQL 19.

use aifina_core::{ProblemDetails, ProblemViolation, TenantCtx};
use aifina_licensing::{
    CreditReserveRequest, CreditSettleRequest, compute_operation_key_uuidv5,
    extract_period_ym_from_epoch_secs,
};
use aifina_ports::QuotaCheckVerdict;
use sqlx::Row;

use super::PgEntitlementStore;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

const DEFAULT_LEASE_TTL_SECS: i64 = 300;

/// Current credit ledger snapshot for diagnostics & assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgCreditLedgerState {
    /// Reserved minor units currently held by active leases.
    pub reserved_minor: i64,
    /// Permanently consumed minor units for the active period.
    pub spent_minor: i64,
    /// Effective ceiling in minor units.
    pub limit_minor: i64,
}

impl PgCreditLedgerState {
    /// Remaining available credits (`limit - reserved - spent`).
    #[must_use]
    pub const fn available_minor(&self) -> i64 {
        self.limit_minor
            .saturating_sub(self.reserved_minor.saturating_add(self.spent_minor))
    }
}

/// Result of `RESERVE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditReserveOutcome {
    /// Deterministic UUIDv5 (`plan_id`, `step`).
    pub operation_key_uuid: String,
    /// Opaque CSPRNG lease token bound to this reservation.
    pub lease_token: String,
    /// Whether this call reused an active reservation (`true`) or reserved fresh credits (`false`).
    pub idempotent_replayed: bool,
    /// Updated ledger counters.
    pub ledger: PgCreditLedgerState,
}

/// Result of `SETTLE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditSettleOutcome {
    /// Updated ledger counters.
    pub ledger: PgCreditLedgerState,
}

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
    .with_status(402)
    .with_violations(vec![ProblemViolation {
        field: "monthlyAiCreditsMinor".to_owned(),
        code: "ai_credits_exhausted".to_owned(),
        message: format!(
            "Available AI credits {available} minor insufficient for {requested} minor"
        ),
    }])
}

impl PgEntitlementStore {
    /// Evaluates quota checks (`max_active_orgs`/`max_orgs`, `monthly_ai_credits_minor`/`ai_tokens_month`).
    pub async fn check_quota_for_org(
        &self,
        ctx: &TenantCtx,
        quota_key: &str,
        requested_delta: i64,
    ) -> Result<QuotaCheckVerdict, ProblemDetails> {
        let diag = self.diagnose_for_org(ctx, Self::now_epoch_secs()).await?;
        let limit_credits = diag.monthly_ai_credits_minor.parse::<i64>().unwrap_or(0);
        match quota_key {
            "monthly_ai_credits_minor" | "ai_tokens_month" => {
                let Some(acc) = diag.account_id.as_deref() else {
                    return Ok(QuotaCheckVerdict {
                        quota_key: quota_key.to_owned(),
                        allowed: false,
                        used: 0,
                        limit: 0,
                    });
                };
                let ledger = self.current_credit_ledger(ctx, acc, limit_credits).await?;
                let used = ledger.reserved_minor.saturating_add(ledger.spent_minor);
                Ok(QuotaCheckVerdict {
                    quota_key: quota_key.to_owned(),
                    allowed: requested_delta <= ledger.available_minor(),
                    used,
                    limit: ledger.limit_minor,
                })
            }
            "max_active_orgs" | "max_orgs" => {
                let limit = i64::from(diag.max_active_orgs);
                Ok(QuotaCheckVerdict {
                    quota_key: quota_key.to_owned(),
                    allowed: requested_delta <= limit,
                    used: 0,
                    limit,
                })
            }
            _ => Ok(QuotaCheckVerdict {
                quota_key: quota_key.to_owned(),
                allowed: true,
                used: 0,
                limit: i64::MAX,
            }),
        }
    }

    /// Reads current AI credit ledger counters from CP shared budget (or pod budget).
    pub async fn current_credit_ledger(
        &self,
        ctx: &TenantCtx,
        account_id: &str,
        configured_limit_minor: i64,
    ) -> Result<PgCreditLedgerState, ProblemDetails> {
        if let Some(cp_pool) = self.cp_pool.as_ref() {
            let row = sqlx::query(
                "SELECT reserved_minor, spent_minor, LEAST(limit_minor, configured_limit_minor) AS eff_limit FROM aifina_cp.cp_account_ai_credit_budget WHERE tenant_account_id = $1",
            )
            .bind(account_id)
            .fetch_optional(cp_pool)
            .await
            .map_err(|e| map_sqlx_error(e, account_id).to_problem_details())?;
            return Ok(match row {
                Some(r) => PgCreditLedgerState {
                    reserved_minor: r.get("reserved_minor"),
                    spent_minor: r.get("spent_minor"),
                    limit_minor: r.get("eff_limit"),
                },
                None => PgCreditLedgerState {
                    reserved_minor: 0,
                    spent_minor: 0,
                    limit_minor: configured_limit_minor,
                },
            });
        }
        let route = self
            .router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let prologue =
            TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
                .map_err(|e| e.to_problem_details())?;
        let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::read(prologue))
            .await
            .map_err(|e| e.to_problem_details())?;
        let row = sqlx::query(
            "SELECT reserved_minor, spent_minor, LEAST(limit_minor, configured_limit_minor) AS eff_limit FROM public.lic_ai_credit_budget WHERE org_id = $1",
        )
        .bind(ctx.org_id.as_str())
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()).to_problem_details())?;
        let _ = tx.rollback().await;
        Ok(match row {
            Some(r) => PgCreditLedgerState {
                reserved_minor: r.get("reserved_minor"),
                spent_minor: r.get("spent_minor"),
                limit_minor: r.get("eff_limit"),
            },
            None => PgCreditLedgerState {
                reserved_minor: 0,
                spent_minor: 0,
                limit_minor: configured_limit_minor,
            },
        })
    }

    /// Durable `RESERVE` bound to `UUIDv5(plan_id, step)`, TX1 `cmd_receipt_id`, and `300s` TTL.
    pub async fn reserve_ai_credits(
        &self,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
    ) -> Result<CreditReserveOutcome, ProblemDetails> {
        let now_secs = Self::now_epoch_secs();
        self.enforce_http_admission(ctx, "POST", "/api/v1/ai/agent/reserve")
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
        let monthly_limit = diag.monthly_ai_credits_minor.parse::<i64>().unwrap_or(0);
        let op_key = compute_operation_key_uuidv5(&req.plan_id, &req.step);
        let token = generate_opaque_lease_token()?;
        let period_ym = if req.billing_month.is_empty() {
            extract_period_ym_from_epoch_secs(now_secs)
        } else {
            req.billing_month.clone()
        };
        let ttl = if req.requested_ttl_secs <= 0 {
            DEFAULT_LEASE_TTL_SECS
        } else {
            req.requested_ttl_secs
        };
        let amount = req.max_estimated_minor;
        if amount <= 0 {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "max_estimated_minor must be > 0",
            ));
        }
        let cmd_receipt_id = req.tx1_binding.as_ref().map(|(cid, _)| cid.as_str());

        let row = if let Some(cp_pool) = self.cp_pool.as_ref() {
            sqlx::query(
                "SELECT outcome, lease_token, reserved_minor, spent_minor, limit_minor FROM aifina_cp.cp_reserve_ai_credits($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            )
            .bind(&op_key)
            .bind(account_id)
            .bind(ctx.org_id.as_str())
            .bind(&req.plan_id)
            .bind(&req.step)
            .bind(&period_ym)
            .bind(monthly_limit)
            .bind(amount)
            .bind(ttl)
            .bind(&token)
            .bind(cmd_receipt_id)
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
            let b_id = Self::deterministic_ulid("aic", &format!("budget:{}", ctx.org_id.as_str()));
            let r_id =
                Self::deterministic_ulid("air", &format!("res:{}:{op_key}", ctx.org_id.as_str()));
            let row = sqlx::query(
                "SELECT outcome, lease_token, reserved_minor, spent_minor, limit_minor FROM axioma.lic_reserve_ai_credits($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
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
            .bind(ttl)
            .bind(&token)
            .bind(cmd_receipt_id)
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
            "ALREADY_SETTLED" => Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "AI credit operation already settled",
            )
            .with_status(409)),
            other => Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("unexpected credit reserve outcome `{other}`"),
            )),
        }
    }

    /// Durable `SETTLE` matching `(operation_key, lease_token)` and releasing unused reserve.
    pub async fn settle_ai_credits(
        &self,
        ctx: &TenantCtx,
        req: &CreditSettleRequest,
    ) -> Result<CreditSettleOutcome, ProblemDetails> {
        let op_key = &req.operation_key;
        let actual = req.actual_minor;
        let row = if let Some(cp_pool) = self.cp_pool.as_ref() {
            sqlx::query(
                "SELECT outcome, reserved_minor, spent_minor, limit_minor FROM aifina_cp.cp_settle_ai_credits($1,$2,$3)",
            )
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
                "SELECT outcome, reserved_minor, spent_minor, limit_minor FROM axioma.lic_settle_ai_credits($1,$2,$3,$4)",
            )
            .bind(ctx.org_id.as_str())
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
            "FOREIGN_LEASE_TOKEN" => Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "lease_token mismatch on AI credit SETTLE",
            )
            .with_status(409)),
            "LEASE_EXPIRED" | "EXPIRE_RELEASED" => Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "AI credit lease already expired and released",
            )
            .with_status(409)),
            "ALREADY_SETTLED" => Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "AI credit operation already settled",
            )
            .with_status(409)),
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
