//! Crash-safe `ControLLM` AI credit ledger (`HELD -> DISPATCHING -> SETTLED`) on SQLite 3.54,
//! scoped per `(org_id, period_ym, operation_key_uuid)` with mandatory TX1 lease binding.

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_licensing::{
    CreditReserveRequest, CreditSettleRequest, extract_period_ym_from_epoch_secs, parse_period_ym,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::SqliteEntitlementStore;
use super::state::sqlite_err;

/// Shared pricing and lifecycle events.
pub mod usage;
pub use usage::CreditEvent;
#[cfg(test)]
mod tests;

const DEFAULT_LEASE_TTL_SECS: i64 = 300;

/// Current SQLite AI credit ledger counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteCreditLedgerState {
    /// Active reserved minor units.
    pub reserved_minor: i64,
    /// Permanently settled spent minor units.
    pub spent_minor: i64,
    /// Effective ceiling.
    pub limit_minor: i64,
}

impl SqliteCreditLedgerState {
    /// Checked available minor units (`limit - reserved - spent`), returning `None` on overflow.
    #[must_use]
    pub const fn checked_available_minor(&self) -> Option<i64> {
        let Some(used) = self.reserved_minor.checked_add(self.spent_minor) else {
            return None;
        };
        self.limit_minor.checked_sub(used)
    }

    /// Available minor units (`limit - reserved - spent`); fails closed to `0` on overflow.
    #[must_use]
    pub const fn available_minor(&self) -> i64 {
        match self.checked_available_minor() {
            Some(v) => v,
            None => 0,
        }
    }
}

/// SQLite `RESERVE` outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteCreditReserveOutcome {
    /// UUIDv5 key (`plan_id`, `step`).
    pub operation_key_uuid: String,
    /// Opaque CSPRNG lease token.
    pub lease_token: String,
    /// Updated ledger counters.
    pub ledger: SqliteCreditLedgerState,
}

fn conflict_409(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.conflict.revision_mismatch", msg).with_status(409)
}

impl SqliteEntitlementStore {
    /// Reserve inside the immediate writer. A journal-owned TX1 uses the signed account limit (None).
    pub fn reserve_ai_credits_on_conn(
        &self,
        conn: &Connection,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
        limit: impl Into<Option<i64>>,
        now_secs: i64,
    ) -> Result<SqliteCreditReserveOutcome, ProblemDetails> {
        self.reserve_quoted_on_conn(conn, ctx, req, limit.into(), now_secs, None)
    }

    /// Freeze a trusted token quote. None indicates provider-confirmed minor units.
    pub fn reserve_quoted_on_conn(
        &self,
        conn: &Connection,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
        caller_limit: Option<i64>,
        now_secs: i64,
        rate: Option<i64>,
    ) -> Result<SqliteCreditReserveOutcome, ProblemDetails> {
        let org = ctx.org_id.as_str();
        let problem = |rej| match rej {
            super::state::SqliteLicenseReject::Tamper { problem, .. }
            | super::state::SqliteLicenseReject::Problem(problem) => problem,
        };
        let admission = self
            .command_entitlement(
                conn,
                org,
                "controllm.reserve",
                &serde_json::Value::Null,
                now_secs,
            )
            .map_err(problem)?
            .ok_or_else(crate::adapters::hitl::denied)?;
        if (!req.org_id.is_empty() && req.org_id != org)
            || (!req.tenant_account_id.is_empty() && req.tenant_account_id != admission.account)
        {
            return Err(crate::adapters::hitl::denied());
        }
        let slot = admission
            .ai_slot
            .ok_or_else(crate::adapters::hitl::denied)?;
        let tariff = format!("{slot}@{}", admission.seq);
        let limit_minor = caller_limit.map_or(admission.limit, |l| l.min(admission.limit));
        let Some(ref tx1) = req.tx1_binding else {
            return Err(conflict_409(
                "AI credit RESERVE requires an active durable TX1 lease binding",
            ));
        };
        if caller_limit.is_none() {
            let valid:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM cmd_receipt WHERE org_id=?1 AND id=?2 AND lease_token=?3 AND command_type='agent.provider_round' AND status='IN_PROGRESS' AND payload_sha256=?4 AND lease_until_epoch_secs>?5)",params![ctx.org_id.as_str(),tx1.cmd_receipt_id,tx1.lease_token,req.request_fingerprint,now_secs],|r|r.get(0)).map_err(sqlite_err)?;
            if !valid {
                return Err(conflict_409("Invalid assistant TX1"));
            }
        }
        if tx1.cmd_receipt_id.trim().is_empty() || tx1.lease_token.trim().is_empty() {
            return Err(conflict_409(
                "TX1 lease binding requires non-empty cmd_receipt_id and lease_token",
            ));
        }
        if req.request_fingerprint.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "request_fingerprint must be non-empty",
            ));
        }
        let op_key = usage::operation_key(&req.plan_id, &req.step);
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
        let lease_expires_at = if let Some(deadline) = tx1.deadline_epoch_secs {
            if deadline <= now_secs {
                return Err(conflict_409("TX1 lease expired before AI credit RESERVE"));
            }
            (now_secs.saturating_add(requested_ttl)).min(deadline)
        } else {
            now_secs.saturating_add(requested_ttl)
        };
        let amount = req.max_estimated_minor;
        if amount <= 0 || rate.is_some_and(|n| n < 0) || limit_minor < 0 {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid estimate, limit or token rate",
            )
            .with_status(422));
        }
        let mut rnd = [0u8; 16];
        getrandom::fill(&mut rnd).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
        let token = if caller_limit.is_none() {
            format!("amt_{}", tx1.lease_token)
        } else {
            format!("lt_{}", hex::encode(rnd))
        };

        conn.execute(
            r#"
            INSERT INTO lic_ai_credit_budget (org_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at)
            VALUES (?1, ?2, ?3, ?3, 0, 0, ?4)
            ON CONFLICT (org_id, period_ym) DO NOTHING
            "#,
            params![ctx.org_id.as_str(), period_ym, limit_minor, now_secs],
        )
        .map_err(sqlite_err)?;

        let (reserved,spent,eff_limit,debt):(i64,i64,i64,i64)=conn.query_row(
            "SELECT reserved_minor,spent_minor,min(limit_minor,configured_limit_minor,?3),debt_minor FROM lic_ai_credit_budget WHERE org_id=?1 AND period_ym=?2",
            params![org,period_ym,limit_minor],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(sqlite_err)?;
        let existing=conn.query_row(
            "SELECT lease_token,state='HELD' AND period_ym=?3 AND plan_id=?4 AND step_id=?5 AND cmd_receipt_id=?6
            AND tx1_lease_token=?7 AND request_fingerprint=?8 AND reserved_minor=?9 AND lease_expires_at_epoch>?10 AND ticks_per_token IS ?11
            FROM lic_ai_credit_reservation WHERE org_id=?1 AND operation_key_uuid=?2",
            params![org,op_key,period_ym,req.plan_id,req.step,tx1.cmd_receipt_id,tx1.lease_token,req.request_fingerprint,amount,now_secs,rate],
            |r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional().map_err(sqlite_err)?;
        if let Some((lease_token, matched)) = existing {
            if !matched {
                return Err(conflict_409("AI credit operation mismatch"));
            }
            return Ok(SqliteCreditReserveOutcome {
                operation_key_uuid: op_key,
                lease_token,
                ledger: SqliteCreditLedgerState {
                    reserved_minor: reserved,
                    spent_minor: spent,
                    limit_minor: eff_limit,
                },
            });
        }
        let avail = reserved
            .checked_add(spent)
            .and_then(|used| eff_limit.checked_sub(used));
        if debt > 0 || avail.is_none_or(|rem| amount > rem) {
            return Err(usage::cap_exceeded());
        }
        let new_reserved = reserved
            .checked_add(amount)
            .ok_or_else(usage::cap_exceeded)?;
        let id = PrefixedUlid::generate("ail").map_err(|e| conflict_409(e.to_string()))?;
        conn.execute("INSERT INTO lic_ai_credit_reservation
            (id,org_id,period_ym,operation_key_uuid,plan_id,step_id,lease_token,cmd_receipt_id,tx1_lease_token,
            request_fingerprint,reserved_minor,state,lease_expires_at_epoch,created_at,tariff,ticks_per_token)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'HELD',?12,?13,?14,?15)",
            params![id.as_str(),org,period_ym,op_key,req.plan_id,req.step,token,tx1.cmd_receipt_id,tx1.lease_token,
            req.request_fingerprint,amount,lease_expires_at,now_secs,tariff,rate]).map_err(sqlite_err)?;
        conn.execute("UPDATE lic_ai_credit_budget SET reserved_minor=?3,updated_at=?4 WHERE org_id=?1 AND period_ym=?2",
            params![org,period_ym,new_reserved,now_secs]).map_err(sqlite_err)?;
        Ok(SqliteCreditReserveOutcome {
            operation_key_uuid: op_key,
            lease_token: token,
            ledger: SqliteCreditLedgerState {
                reserved_minor: new_reserved,
                spent_minor: spent,
                limit_minor: eff_limit,
            },
        })
    }

    /// Executes `SETTLE` matching `(org_id, period_ym, operation_key, lease_token)` inside caller's TX.
    pub fn settle_ai_credits_on_conn(
        &self,
        conn: &Connection,
        org_id: &str,
        req: &CreditSettleRequest,
        now_secs: i64,
    ) -> Result<SqliteCreditLedgerState, ProblemDetails> {
        self.apply_credit_event_on_conn(conn, org_id, req, CreditEvent::Settle, now_secs)
    }

    /// Apply a provider transition inside the immediate writer. Receipt counters are historical.
    pub fn apply_credit_event_on_conn(
        &self,
        conn: &Connection,
        org: &str,
        req: &CreditSettleRequest,
        event: CreditEvent,
        now: i64,
    ) -> Result<SqliteCreditLedgerState, ProblemDetails> {
        let (target, minor, ticks) = event.charge(req.actual_minor)?;
        let mismatch = || conflict_409("Credit transition or receipt mismatch");
        let row=conn.query_row(
            "SELECT r.id,r.period_ym,r.state,r.reserved_minor,r.lease_expires_at_epoch,
                b.reserved_minor,b.spent_minor,min(b.configured_limit_minor,b.limit_minor),b.carry_ticks,b.cap_minor,
                r.state=?4 AND r.usage_minor=?5 AND r.usage_ticks=?6,r.receipt_reserved,r.receipt_spent,r.receipt_limit,r.ticks_per_token
             FROM lic_ai_credit_reservation r JOIN lic_ai_credit_budget b USING(org_id,period_ym)
             WHERE r.org_id=?1 AND r.operation_key_uuid=?2 AND r.lease_token=?3",
            params![org,req.operation_key,req.lease_token,target,minor,ticks],
            |r| {
                let ledger=|i|Ok::<_,rusqlite::Error>(SqliteCreditLedgerState{
                    reserved_minor:r.get(i)?,spent_minor:r.get(i+1)?,limit_minor:r.get(i+2)?});
                let receipt=if r.get::<_,Option<bool>>(10)?.unwrap_or(false){Some(ledger(11usize)?)}else{None};
                Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?,
                    ledger(5)?,r.get::<_,i64>(8)?,r.get::<_,i64>(9)?,receipt,r.get::<_,Option<i64>>(14)?))
            }).optional().map_err(sqlite_err)?;
        let Some((id, period, state, held, deadline, mut ledger, carry, cap, receipt, rate)) = row
        else {
            return Err(ProblemDetails::from_code(
                "aifina.validation.not_found",
                "AI credit reservation not found",
            )
            .with_status(404));
        };
        if matches!(event, CreditEvent::Settle | CreditEvent::Usage { .. }) && rate != event.rate()
        {
            return Err(mismatch());
        }
        if let Some(saved) = receipt {
            return Ok(saved);
        }
        match event {
            CreditEvent::Dispatch | CreditEvent::Cancel => {
                if state == target {
                    return Ok(ledger);
                }
                let changed=conn.execute("UPDATE lic_ai_credit_reservation SET state=?3 WHERE org_id=?1 AND id=?2 AND
                  ((?3='DISPATCHING' AND state = 'HELD' AND lease_expires_at_epoch>?4)
                    OR (?3='PENDING_RECONCILIATION' AND state IN ('HELD','DISPATCHING')))",
                    params![org,id,target,now]).map_err(sqlite_err)?;
                return if changed == 1 {
                    Ok(ledger)
                } else {
                    Err(mismatch())
                };
            }
            CreditEvent::Release
                if !matches!(state.as_str(), "HELD" | "PENDING_RECONCILIATION") =>
            {
                return Err(mismatch());
            }
            _ if !matches!(
                state.as_str(),
                "HELD" | "DISPATCHING" | "PENDING_RECONCILIATION" | "EXPIRED"
            ) =>
            {
                return Err(mismatch());
            }
            _ => {}
        }
        let ticks_total = carry + ticks;
        let charge = minor
            .checked_add(ticks_total / usage::D)
            .filter(|n| *n <= held)
            .ok_or_else(|| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", "Usage exceeds hold")
                    .with_status(422)
            })?;
        let late = state == "EXPIRED" || (state == "HELD" && deadline <= now);
        if state != "EXPIRED" {
            ledger.reserved_minor -= held;
        }
        let debit = charge.min(cap - ledger.reserved_minor - ledger.spent_minor);
        ledger.spent_minor += debit;
        let remainder = if period < extract_period_ym_from_epoch_secs(now) {
            0
        } else {
            ticks_total % usage::D
        };
        let changed=conn.execute("UPDATE lic_ai_credit_reservation SET state=?4,settled_minor=?5,usage_minor=?6,usage_ticks=?7,
            settled_at=?8,debt_debit_minor=?9,receipt_reserved=?10,receipt_spent=?11,receipt_limit=?12
            WHERE org_id=?1 AND id=?2 AND state=?3",params![org,id,state,target,charge,minor,ticks,now,if late{charge}else{0},
            ledger.reserved_minor,ledger.spent_minor,ledger.limit_minor]).map_err(sqlite_err)?;
        if changed != 1 {
            return Err(mismatch());
        }
        conn.execute("UPDATE lic_ai_credit_budget SET reserved_minor=?3,spent_minor=?4,debt_minor=debt_minor+?5,carry_ticks=?6,updated_at=?7
            WHERE org_id=?1 AND period_ym=?2", params![org,period,ledger.reserved_minor,ledger.spent_minor,charge-debit,remainder,now]).map_err(sqlite_err)?;
        Ok(ledger)
    }

    /// Release only undispatched holds inside the caller's immediate transaction.
    pub fn expire_release_stale_on_conn(
        conn: &Connection,
        now: i64,
    ) -> Result<usize, ProblemDetails> {
        conn.execute(
            "UPDATE lic_ai_credit_budget SET carry_ticks=0 WHERE period_ym<?1 AND carry_ticks>0",
            [extract_period_ym_from_epoch_secs(now)],
        )
        .map_err(sqlite_err)?;
        let mut stmt=conn.prepare("UPDATE lic_ai_credit_reservation SET state='EXPIRED',settled_at=?1
            WHERE state = 'HELD' AND lease_expires_at_epoch<=?1 RETURNING org_id,period_ym,reserved_minor").map_err(sqlite_err)?;
        let expired = stmt
            .query_map([now], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        for (org, period, amount) in &expired {
            conn.execute("UPDATE lic_ai_credit_budget SET reserved_minor=reserved_minor-?3,updated_at=?4 WHERE org_id=?1 AND period_ym=?2",
                params![org,period,amount,now]).map_err(sqlite_err)?;
        }
        Ok(expired.len())
    }
}
