//! Checked [`QuotaMeteringPort`] implementation backed by `erp_sdk_licensing::CreditBudgetInvariant`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::BoxFuture;
use aifina_ports::integrations::{
    QuotaBalanceSnapshot, QuotaMeteringPort, QuotaReservationReceipt, QuotaReservationRequest,
    QuotaSettlementRequest,
};

use crate::CreditBudgetInvariant;

fn lock_err() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "quota adapter lock poisoned",
    )
    .with_status(500)
}

/// Thread-safe quota metering adapter enforcing `CreditBudgetInvariant` with zero `saturating_*`.
#[derive(Default)]
pub struct AxlicQuotaMeteringAdapter {
    budgets: Mutex<BTreeMap<(String, String), CreditBudgetInvariant>>,
    reservations: Mutex<BTreeMap<String, (String, String, i64)>>,
}

impl AxlicQuotaMeteringAdapter {
    /// Creates a new empty quota adapter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures the hard quota ceiling for `(org_id, quota_key)`.
    pub fn configure_limit(
        &self,
        org_id: impl Into<String>,
        quota_key: impl Into<String>,
        limit_minor: i64,
    ) -> Result<(), ProblemDetails> {
        let mut map = self.budgets.lock().map_err(|_| lock_err())?;
        map.insert(
            (org_id.into(), quota_key.into()),
            CreditBudgetInvariant {
                limit_minor,
                reserved_minor: 0,
                spent_minor: 0,
            },
        );
        Ok(())
    }

    fn snapshot(
        quota_key: &str,
        inv: CreditBudgetInvariant,
    ) -> Result<QuotaBalanceSnapshot, ProblemDetails> {
        inv.verify()?;
        let used = inv
            .reserved_minor
            .checked_add(inv.spent_minor)
            .ok_or_else(lock_err)?;
        let available = inv.limit_minor.checked_sub(used).ok_or_else(lock_err)?;
        Ok(QuotaBalanceSnapshot {
            quota_key: quota_key.to_owned(),
            limit: inv.limit_minor,
            reserved: inv.reserved_minor,
            consumed: inv.spent_minor,
            available,
        })
    }
}

impl QuotaMeteringPort for AxlicQuotaMeteringAdapter {
    fn get_balance<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        quota_key: &'a str,
    ) -> BoxFuture<'a, Result<QuotaBalanceSnapshot, ProblemDetails>> {
        let key = (ctx.org_id.as_str().to_owned(), quota_key.to_owned());
        let label = quota_key.to_owned();
        Box::pin(async move {
            let map = self.budgets.lock().map_err(|_| lock_err())?;
            let inv = map.get(&key).copied().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.license.slot_not_entitled",
                    format!("quota `{label}` not entitled"),
                )
                .with_status(402)
            })?;
            Self::snapshot(&label, inv)
        })
    }

    fn reserve<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: QuotaReservationRequest,
    ) -> BoxFuture<'a, Result<QuotaReservationReceipt, ProblemDetails>> {
        let org = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut map = self.budgets.lock().map_err(|_| lock_err())?;
            let inv = map
                .get_mut(&(org.clone(), request.quota_key.clone()))
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.license.slot_not_entitled",
                        format!("quota `{}` not entitled", request.quota_key),
                    )
                    .with_status(402)
                })?;
            inv.check_can_reserve(request.amount)?;
            inv.reserved_minor = inv
                .reserved_minor
                .checked_add(request.amount)
                .ok_or_else(lock_err)?;
            let mut rsv = self.reservations.lock().map_err(|_| lock_err())?;
            let reservation_id = format!("axq_{}", rsv.len() + 1);
            rsv.insert(
                reservation_id.clone(),
                (org, request.quota_key.clone(), request.amount),
            );
            Ok(QuotaReservationReceipt {
                reservation_id,
                quota_key: request.quota_key,
                reserved_amount: request.amount,
                expires_at_utc_ms: 0,
            })
        })
    }

    fn commit<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        request: QuotaSettlementRequest,
    ) -> BoxFuture<'a, Result<QuotaBalanceSnapshot, ProblemDetails>> {
        Box::pin(async move {
            let (org, quota_key, reserved_amount) = self
                .reservations
                .lock()
                .map_err(|_| lock_err())?
                .remove(&request.reservation_id)
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.resource.not_found", "reservation not found")
                        .with_status(404)
                })?;
            if request.actual_consumed < 0 || request.actual_consumed > reserved_amount {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "actualConsumed outside reservation bounds",
                )
                .with_status(400));
            }
            let mut map = self.budgets.lock().map_err(|_| lock_err())?;
            let inv = map
                .get_mut(&(org, quota_key.clone()))
                .ok_or_else(lock_err)?;
            inv.reserved_minor = inv
                .reserved_minor
                .checked_sub(reserved_amount)
                .ok_or_else(lock_err)?;
            inv.spent_minor = inv
                .spent_minor
                .checked_add(request.actual_consumed)
                .ok_or_else(lock_err)?;
            Self::snapshot(&quota_key, *inv)
        })
    }

    fn release<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        reservation_id: &'a str,
    ) -> BoxFuture<'a, Result<QuotaBalanceSnapshot, ProblemDetails>> {
        let id = reservation_id.to_owned();
        Box::pin(async move {
            let (org, quota_key, reserved_amount) = self
                .reservations
                .lock()
                .map_err(|_| lock_err())?
                .remove(&id)
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.resource.not_found", "reservation not found")
                        .with_status(404)
                })?;
            let mut map = self.budgets.lock().map_err(|_| lock_err())?;
            let inv = map
                .get_mut(&(org, quota_key.clone()))
                .ok_or_else(lock_err)?;
            inv.reserved_minor = inv
                .reserved_minor
                .checked_sub(reserved_amount)
                .ok_or_else(lock_err)?;
            Self::snapshot(&quota_key, *inv)
        })
    }
}
