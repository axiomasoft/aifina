//! AI credit ledger types, quota checks, and per-period budget queries on PostgreSQL 19.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_licensing::{extract_period_ym_from_epoch_secs, parse_period_ym};
use aifina_ports::QuotaCheckVerdict;
use sqlx::Row;

use super::PgEntitlementStore;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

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
    /// Checked remaining available credits (`limit - reserved - spent`), `None` on overflow.
    #[must_use]
    pub const fn checked_available_minor(&self) -> Option<i64> {
        let Some(used) = self.reserved_minor.checked_add(self.spent_minor) else {
            return None;
        };
        self.limit_minor.checked_sub(used)
    }

    /// Remaining available credits (`limit - reserved - spent`); fails closed to `0` on overflow.
    #[must_use]
    pub const fn available_minor(&self) -> i64 {
        match self.checked_available_minor() {
            Some(v) => v,
            None => 0,
        }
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

impl PgEntitlementStore {
    /// Evaluates quota checks (`max_active_orgs`/`max_orgs`, `monthly_ai_credits_minor`/`ai_tokens_month`).
    pub async fn check_quota_for_org(
        &self,
        ctx: &TenantCtx,
        quota_key: &str,
        requested_delta: i64,
    ) -> Result<QuotaCheckVerdict, ProblemDetails> {
        if matches!(
            quota_key,
            "max_active_orgs" | "max_orgs" | "max_concurrent_seats" | "max_users"
        ) {
            let tenant = ctx.tenant_id.as_str();
            let route = self
                .router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let scope =
                TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
                    .map_err(|e| e.to_problem_details())?;
            let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::read(scope))
                .await
                .map_err(|e| e.to_problem_details())?;
            let (diag, _, _) = self
                .evaluate_org_in_tx(&mut tx, ctx.org_id.as_str(), Self::now_epoch_secs())
                .await?;
            let (used, limit) = if diag.account_id.as_deref() != Some(tenant) {
                (0, 0)
            } else if matches!(quota_key, "max_users" | "max_concurrent_seats") {
                let instance = diag
                    .verified_payload
                    .as_ref()
                    .and_then(|p| p.plane_a_instance.instance_id.as_deref())
                    .unwrap_or("cloud-global");
                (
                    super::seat_lease_repo::active_count(tx.conn(), tenant, instance).await?,
                    diag.max_concurrent_seats,
                )
            } else {
                let used = if let Some(cp) = &self.cp_pool {
                    sqlx::query_scalar(
                        "SELECT count(*) FROM aifina_cp.cp_tenant_placement
                        WHERE tenant_account_id=$1 AND freeze_state='ACTIVE'",
                    )
                    .bind(tenant)
                    .fetch_one(cp)
                    .await
                } else {
                    sqlx::query_scalar("SELECT axioma.lic_active_org_count()")
                        .fetch_one(tx.conn())
                        .await
                }
                .map_err(|e| map_sqlx_error(e, tenant).to_problem_details())?;
                (used, diag.max_active_orgs)
            };
            let limit = i64::from(limit);
            return Ok(QuotaCheckVerdict {
                quota_key: quota_key.into(),
                allowed: limit > 0 && requested_delta >= 0 && requested_delta <= limit - used,
                used,
                limit,
            });
        }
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
                let used = ledger
                    .reserved_minor
                    .checked_add(ledger.spent_minor)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.license.slot_not_entitled",
                            "AI credit usage counter overflow",
                        )
                        .with_status(402)
                    })?;
                let allowed = ledger
                    .checked_available_minor()
                    .is_some_and(|avail| requested_delta <= avail);
                Ok(QuotaCheckVerdict {
                    quota_key: quota_key.to_owned(),
                    allowed,
                    used,
                    limit: ledger.limit_minor,
                })
            }
            _ => Ok(QuotaCheckVerdict {
                quota_key: quota_key.into(),
                allowed: false,
                used: 0,
                limit: 0,
            }),
        }
    }

    /// Reads current UTC month AI credit ledger counters from CP shared budget (or pod budget).
    pub async fn current_credit_ledger(
        &self,
        ctx: &TenantCtx,
        account_id: &str,
        configured_limit_minor: i64,
    ) -> Result<PgCreditLedgerState, ProblemDetails> {
        let period_ym = extract_period_ym_from_epoch_secs(Self::now_epoch_secs());
        self.current_credit_ledger_for_period(ctx, account_id, &period_ym, configured_limit_minor)
            .await
    }

    /// Reads AI credit ledger counters for an explicit `period_ym` (`YYYY-MM`).
    pub async fn current_credit_ledger_for_period(
        &self,
        ctx: &TenantCtx,
        account_id: &str,
        period_ym: &str,
        configured_limit_minor: i64,
    ) -> Result<PgCreditLedgerState, ProblemDetails> {
        let _ = parse_period_ym(period_ym)?;
        if let Some(cp_pool) = self.cp_pool.as_ref() {
            let row = sqlx::query(
                "SELECT reserved_minor, spent_minor, LEAST(limit_minor, configured_limit_minor) AS eff_limit
                 FROM aifina_cp.cp_account_ai_credit_budget
                 WHERE tenant_account_id = $1 AND period_ym = $2",
            )
            .bind(account_id)
            .bind(period_ym)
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
            "SELECT reserved_minor, spent_minor, LEAST(limit_minor, configured_limit_minor) AS eff_limit
             FROM public.lic_ai_credit_budget
             WHERE org_id = $1 AND period_ym = $2",
        )
        .bind(ctx.org_id.as_str())
        .bind(period_ym)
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
}
