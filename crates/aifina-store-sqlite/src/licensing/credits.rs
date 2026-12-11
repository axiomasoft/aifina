//! Crash-safe `ControLLM` AI credit ledger (`RESERVE -> SETTLE | EXPIRE_RELEASE`) on SQLite 3.54,
//! scoped per `(org_id, period_ym, operation_key_uuid)` with mandatory TX1 lease binding.

use aifina_core::{ProblemDetails, ProblemViolation, TenantCtx};
use aifina_licensing::{
    CreditReserveRequest, CreditSettleRequest, compute_operation_key_uuidv5,
    extract_period_ym_from_epoch_secs, parse_period_ym,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::SqliteEntitlementStore;
use super::state::sqlite_err;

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
    /// Available minor units (`limit - reserved - spent`).
    #[must_use]
    pub const fn available_minor(&self) -> i64 {
        self.limit_minor
            .saturating_sub(self.reserved_minor.saturating_add(self.spent_minor))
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
        let caller_limit = limit.into();
        let admission = self
            .command_entitlement(
                conn,
                ctx.org_id.as_str(),
                "controllm.reserve",
                &serde_json::Value::Null,
                now_secs,
            )
            .map_err(|rej| match rej {
                super::state::SqliteLicenseReject::Tamper { problem, .. }
                | super::state::SqliteLicenseReject::Problem(problem) => problem,
            })?;

        let limit_minor = caller_limit
            .or_else(|| admission.map(|(_, limit)| limit))
            .ok_or_else(super::super::adapters::hitl::denied)?;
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
        let op_key = compute_operation_key_uuidv5(&req.plan_id, &req.step);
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
            (now_secs + requested_ttl).min(deadline)
        } else {
            now_secs + requested_ttl
        };
        let amount = req.max_estimated_minor;
        if amount <= 0 {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "max_estimated_minor must be > 0",
            ));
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

        let (cfg_lim, mut cur_lim, mut reserved, spent): (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT configured_limit_minor, limit_minor, reserved_minor, spent_minor FROM lic_ai_credit_budget WHERE org_id = ?1 AND period_ym = ?2",
                params![ctx.org_id.as_str(), period_ym],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(sqlite_err)?;

        if cfg_lim != limit_minor {
            cur_lim = limit_minor.max(reserved + spent);
            conn.execute(
                "UPDATE lic_ai_credit_budget SET configured_limit_minor = ?3, limit_minor = ?4, updated_at = ?5 WHERE org_id = ?1 AND period_ym = ?2",
                params![ctx.org_id.as_str(), period_ym, limit_minor, cur_lim, now_secs],
            )
            .map_err(sqlite_err)?;
        }

        let eff_limit = cur_lim.min(limit_minor);
        #[allow(clippy::type_complexity)]
        let existing: Option<(String, String, String, String, String, String, String, i64, i64)> =
            conn.query_row(
                "SELECT state, lease_token, plan_id, step_id, cmd_receipt_id, tx1_lease_token, request_fingerprint, reserved_minor, lease_expires_at_epoch
                 FROM lic_ai_credit_reservation
                 WHERE org_id = ?1 AND period_ym = ?2 AND operation_key_uuid = ?3",
                params![ctx.org_id.as_str(), period_ym, op_key],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()
            .map_err(sqlite_err)?;

        if let Some((st, old_tok, old_plan, old_step, old_cid, old_tx1, old_fp, old_res, exp_at)) =
            existing
        {
            if st == "SETTLED" {
                return Err(conflict_409("AI credit operation already settled"));
            }
            if st == "RESERVED" && (exp_at > now_secs || old_tok.starts_with("amt_")) {
                if old_plan == req.plan_id
                    && old_step == req.step
                    && old_cid == tx1.cmd_receipt_id
                    && old_tx1 == tx1.lease_token
                    && old_fp == req.request_fingerprint
                    && old_res == amount
                {
                    return Ok(SqliteCreditReserveOutcome {
                        operation_key_uuid: op_key,
                        lease_token: old_tok,
                        ledger: SqliteCreditLedgerState {
                            reserved_minor: reserved,
                            spent_minor: spent,
                            limit_minor: eff_limit,
                        },
                    });
                }
                return Err(conflict_409(
                    "AI credit operation key already active with different fingerprint, estimate, or TX1 lease",
                ));
            }
            if st == "RESERVED" {
                reserved = (reserved - old_res).max(0);
            }
        }

        if i128::from(reserved) + i128::from(spent) + i128::from(amount) > i128::from(eff_limit) {
            conn.execute(
                "UPDATE lic_ai_credit_budget SET reserved_minor = ?3, updated_at = ?4 WHERE org_id = ?1 AND period_ym = ?2",
                params![ctx.org_id.as_str(), period_ym, reserved, now_secs],
            )
            .map_err(sqlite_err)?;
            conn.execute(
                "UPDATE lic_ai_credit_reservation SET state = 'EXPIRE_RELEASED', settled_at = ?4 WHERE org_id = ?1 AND period_ym = ?2 AND operation_key_uuid = ?3 AND state = 'RESERVED'",
                params![ctx.org_id.as_str(), period_ym, op_key, now_secs],
            )
            .map_err(sqlite_err)?;
            return Err(ProblemDetails::from_code(
                "aifina.license.slot_not_entitled",
                "AI credits exhausted",
            )
            .with_hint("Continue in Deterministic mode or replenish AI credits.")
            .with_status(402)
            .with_violations(vec![ProblemViolation {
                field: "monthlyAiCreditsMinor".to_owned(),
                code: "ai_credits_exhausted".to_owned(),
                message: format!("Requested {amount} minor > remaining available credits"),
            }]));
        }

        let new_reserved = reserved + amount;
        conn.execute(
            "UPDATE lic_ai_credit_budget SET reserved_minor = ?3, updated_at = ?4 WHERE org_id = ?1 AND period_ym = ?2",
            params![ctx.org_id.as_str(), period_ym, new_reserved, now_secs],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            r#"
            INSERT INTO lic_ai_credit_reservation (
                org_id, period_ym, operation_key_uuid, plan_id, step_id, lease_token, cmd_receipt_id,
                tx1_lease_token, request_fingerprint, reserved_minor, settled_minor, state,
                lease_expires_at_epoch, created_at, settled_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0,'RESERVED',?11,?12,NULL)
            ON CONFLICT (org_id, period_ym, operation_key_uuid) DO UPDATE SET
                plan_id = excluded.plan_id,
                step_id = excluded.step_id,
                lease_token = excluded.lease_token,
                cmd_receipt_id = excluded.cmd_receipt_id,
                tx1_lease_token = excluded.tx1_lease_token,
                request_fingerprint = excluded.request_fingerprint,
                reserved_minor = excluded.reserved_minor,
                settled_minor = 0,
                state = 'RESERVED',
                lease_expires_at_epoch = excluded.lease_expires_at_epoch,
                settled_at = NULL
            "#,
            params![
                ctx.org_id.as_str(),
                period_ym,
                op_key,
                req.plan_id,
                req.step,
                token,
                tx1.cmd_receipt_id,
                tx1.lease_token,
                req.request_fingerprint,
                amount,
                lease_expires_at,
                now_secs,
            ],
        )
        .map_err(sqlite_err)?;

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
        let actual = req.actual_minor;
        let period_ym = if req.billing_month.is_empty() {
            extract_period_ym_from_epoch_secs(now_secs)
        } else {
            req.billing_month.trim().to_owned()
        };
        let _ = parse_period_ym(&period_ym)?;

        let row: Option<(String, String, i64, i64)> = conn
            .query_row(
                "SELECT state, lease_token, reserved_minor, lease_expires_at_epoch
                 FROM lic_ai_credit_reservation
                 WHERE org_id = ?1 AND period_ym = ?2 AND operation_key_uuid = ?3",
                params![org_id, period_ym, req.operation_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(sqlite_err)?;

        let Some((state, tok, res_minor, exp_at)) = row else {
            return Err(ProblemDetails::from_code(
                "aifina.validation.not_found",
                "AI credit reservation not found",
            ));
        };
        if state != "RESERVED" || tok != req.lease_token {
            return Err(conflict_409(
                "AI credit lease invalid, already settled, or expired",
            ));
        }
        if exp_at <= now_secs && !tok.starts_with("amt_") {
            conn.execute(
                "UPDATE lic_ai_credit_budget SET reserved_minor = MAX(reserved_minor - ?3, 0), updated_at = ?4 WHERE org_id = ?1 AND period_ym = ?2",
                params![org_id, period_ym, res_minor, now_secs],
            )
            .map_err(sqlite_err)?;
            conn.execute(
                "UPDATE lic_ai_credit_reservation SET state = 'EXPIRE_RELEASED', settled_at = ?4 WHERE org_id = ?1 AND period_ym = ?2 AND operation_key_uuid = ?3",
                params![org_id, period_ym, req.operation_key, now_secs],
            )
            .map_err(sqlite_err)?;
            return Err(conflict_409("AI credit lease expired before SETTLE"));
        }
        if actual < 0 || actual > res_minor {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "actual_minor exceeds reserved_minor",
            ));
        }

        conn.execute(
            "UPDATE lic_ai_credit_budget SET reserved_minor = MAX(reserved_minor - ?3, 0), spent_minor = spent_minor + ?4, updated_at = ?5 WHERE org_id = ?1 AND period_ym = ?2",
            params![org_id, period_ym, res_minor, actual, now_secs],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "UPDATE lic_ai_credit_reservation SET state = 'SETTLED', settled_minor = ?4, settled_at = ?5 WHERE org_id = ?1 AND period_ym = ?2 AND operation_key_uuid = ?3",
            params![org_id, period_ym, req.operation_key, actual, now_secs],
        )
        .map_err(sqlite_err)?;

        let (r, s, l): (i64, i64, i64) = conn
            .query_row(
                "SELECT reserved_minor, spent_minor, MIN(limit_minor, configured_limit_minor) FROM lic_ai_credit_budget WHERE org_id = ?1 AND period_ym = ?2",
                params![org_id, period_ym],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(sqlite_err)?;
        Ok(SqliteCreditLedgerState {
            reserved_minor: r,
            spent_minor: s,
            limit_minor: l,
        })
    }

    /// Expires stale `RESERVED` leases across SQLite DB returning count released.
    pub fn expire_release_stale_on_conn(
        conn: &Connection,
        now_secs: i64,
    ) -> Result<usize, ProblemDetails> {
        let mut stmt = conn
            .prepare(
                "SELECT org_id, period_ym, operation_key_uuid, reserved_minor
                 FROM lic_ai_credit_reservation
                 WHERE state = 'RESERVED' AND substr(lease_token,1,4)<>'amt_' AND lease_expires_at_epoch <= ?1",
            )
            .map_err(sqlite_err)?;
        let rows: Vec<(String, String, String, i64)> = stmt
            .query_map(params![now_secs], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        let count = rows.len();
        for (org_id, period_ym, op_key, amt) in rows {
            conn.execute(
                "UPDATE lic_ai_credit_budget SET reserved_minor = MAX(reserved_minor - ?3, 0), updated_at = ?4 WHERE org_id = ?1 AND period_ym = ?2",
                params![org_id, period_ym, amt, now_secs],
            )
            .map_err(sqlite_err)?;
            conn.execute(
                "UPDATE lic_ai_credit_reservation SET state = 'EXPIRE_RELEASED', settled_at = ?4 WHERE org_id = ?1 AND period_ym = ?2 AND operation_key_uuid = ?3",
                params![org_id, period_ym, op_key, now_secs],
            )
            .map_err(sqlite_err)?;
        }
        Ok(count)
    }
}
