//! Crash-safe `ControLLM` AI credit ledger (`RESERVE -> SETTLE | EXPIRE_RELEASE`) on SQLite 3.54.

use aifina_core::{ProblemDetails, ProblemViolation, TenantCtx};
use aifina_licensing::{
    CreditReserveRequest, CreditSettleRequest, compute_operation_key_uuidv5,
    extract_period_ym_from_epoch_secs,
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

impl SqliteEntitlementStore {
    /// Executes atomic `RESERVE` inside caller's `BEGIN IMMEDIATE` transaction.
    pub fn reserve_ai_credits_on_conn(
        &self,
        conn: &Connection,
        ctx: &TenantCtx,
        req: &CreditReserveRequest,
        limit_minor: i64,
        now_secs: i64,
    ) -> Result<SqliteCreditReserveOutcome, ProblemDetails> {
        self.enforce_command_on_conn(
            conn,
            ctx.org_id.as_str(),
            "controllm.reserve",
            None,
            now_secs,
        )
        .map_err(|rej| match rej {
            super::state::SqliteLicenseReject::Tamper { problem, .. }
            | super::state::SqliteLicenseReject::Problem(problem) => problem,
        })?;

        let op_key = compute_operation_key_uuidv5(&req.plan_id, &req.step);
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
        let mut rnd = [0u8; 16];
        getrandom::fill(&mut rnd).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
        let token = format!("lt_{}", hex::encode(rnd));
        let cmd_receipt_id = req.tx1_binding.as_ref().map(|(cid, _)| cid.as_str());

        conn.execute(
            r#"
            INSERT INTO lic_ai_credit_budget (org_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at)
            VALUES (?1, ?2, ?3, ?3, 0, 0, ?4)
            ON CONFLICT (org_id) DO NOTHING
            "#,
            params![ctx.org_id.as_str(), period_ym, limit_minor, now_secs],
        )
        .map_err(sqlite_err)?;

        let (cur_period, _cfg_lim, cur_lim, mut reserved, mut spent): (String, i64, i64, i64, i64) =
            conn.query_row(
                "SELECT period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor FROM lic_ai_credit_budget WHERE org_id = ?1",
                params![ctx.org_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(sqlite_err)?;

        if cur_period != period_ym {
            reserved = 0;
            spent = 0;
            conn.execute(
                "UPDATE lic_ai_credit_budget SET period_ym = ?2, configured_limit_minor = ?3, limit_minor = ?3, reserved_minor = 0, spent_minor = 0, updated_at = ?4 WHERE org_id = ?1",
                params![ctx.org_id.as_str(), period_ym, limit_minor, now_secs],
            )
            .map_err(sqlite_err)?;
        } else if cur_lim < limit_minor {
            conn.execute(
                "UPDATE lic_ai_credit_budget SET configured_limit_minor = ?2, limit_minor = MAX(?2, reserved_minor + spent_minor), updated_at = ?3 WHERE org_id = ?1",
                params![ctx.org_id.as_str(), limit_minor, now_secs],
            )
            .map_err(sqlite_err)?;
        }

        let eff_limit = cur_lim.min(limit_minor);
        let existing: Option<(String, String, i64, i64)> = conn
            .query_row(
                "SELECT state, lease_token, reserved_minor, lease_expires_at_epoch FROM lic_ai_credit_reservation WHERE operation_key_uuid = ?1",
                params![op_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(sqlite_err)?;

        if let Some((st, old_tok, old_res, exp_at)) = existing {
            if st == "SETTLED" {
                return Err(ProblemDetails::from_code(
                    "aifina.conflict.revision_mismatch",
                    "AI credit operation already settled",
                )
                .with_status(409));
            }
            if st == "RESERVED" && exp_at > now_secs {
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
            if st == "RESERVED" {
                reserved = (reserved - old_res).max(0);
            }
        }

        if reserved + spent + amount > eff_limit {
            conn.execute(
                "UPDATE lic_ai_credit_budget SET reserved_minor = ?2, updated_at = ?3 WHERE org_id = ?1",
                params![ctx.org_id.as_str(), reserved, now_secs],
            )
            .map_err(sqlite_err)?;
            return Err(ProblemDetails::from_code(
                "aifina.license.slot_not_entitled",
                "AI credits exhausted",
            )
            .with_status(402)
            .with_violations(vec![ProblemViolation {
                field: "monthlyAiCreditsMinor".to_owned(),
                code: "ai_credits_exhausted".to_owned(),
                message: format!("Requested {amount} minor > remaining available credits"),
            }]));
        }

        let new_reserved = reserved + amount;
        conn.execute(
            "UPDATE lic_ai_credit_budget SET reserved_minor = ?2, updated_at = ?3 WHERE org_id = ?1",
            params![ctx.org_id.as_str(), new_reserved, now_secs],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            r#"
            INSERT INTO lic_ai_credit_reservation (
                operation_key_uuid, org_id, plan_id, step_id, lease_token, cmd_receipt_id,
                period_ym, reserved_minor, settled_minor, state, lease_expires_at_epoch, created_at, settled_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0,'RESERVED',?9,?10,NULL)
            ON CONFLICT (operation_key_uuid) DO UPDATE SET
                lease_token = excluded.lease_token,
                cmd_receipt_id = excluded.cmd_receipt_id,
                period_ym = excluded.period_ym,
                reserved_minor = excluded.reserved_minor,
                settled_minor = 0,
                state = 'RESERVED',
                lease_expires_at_epoch = excluded.lease_expires_at_epoch,
                settled_at = NULL
            "#,
            params![
                op_key,
                ctx.org_id.as_str(),
                req.plan_id,
                req.step,
                token,
                cmd_receipt_id,
                period_ym,
                amount,
                now_secs + ttl,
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

    /// Executes `SETTLE` matching `(operation_key, lease_token)` inside caller's TX.
    pub fn settle_ai_credits_on_conn(
        &self,
        conn: &Connection,
        req: &CreditSettleRequest,
        now_secs: i64,
    ) -> Result<SqliteCreditLedgerState, ProblemDetails> {
        let actual = req.actual_minor;
        let row: Option<(String, String, String, i64, i64)> = conn
            .query_row(
                "SELECT org_id, state, lease_token, reserved_minor, lease_expires_at_epoch FROM lic_ai_credit_reservation WHERE operation_key_uuid = ?1",
                params![req.operation_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(sqlite_err)?;

        let Some((org_id, state, tok, res_minor, exp_at)) = row else {
            return Err(ProblemDetails::from_code(
                "aifina.validation.not_found",
                "AI credit reservation not found",
            ));
        };
        if state != "RESERVED" || tok != req.lease_token {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "AI credit lease invalid, already settled, or expired",
            )
            .with_status(409));
        }
        if exp_at <= now_secs {
            conn.execute(
                "UPDATE lic_ai_credit_budget SET reserved_minor = MAX(reserved_minor - ?2, 0), updated_at = ?3 WHERE org_id = ?1",
                params![org_id, res_minor, now_secs],
            )
            .map_err(sqlite_err)?;
            conn.execute(
                "UPDATE lic_ai_credit_reservation SET state = 'EXPIRE_RELEASED', settled_at = ?2 WHERE operation_key_uuid = ?1",
                params![req.operation_key, now_secs],
            )
            .map_err(sqlite_err)?;
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                "AI credit lease expired before SETTLE",
            )
            .with_status(409));
        }
        if actual < 0 || actual > res_minor {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "actual_minor exceeds reserved_minor",
            ));
        }

        conn.execute(
            "UPDATE lic_ai_credit_budget SET reserved_minor = MAX(reserved_minor - ?2, 0), spent_minor = spent_minor + ?3, updated_at = ?4 WHERE org_id = ?1",
            params![org_id, res_minor, actual, now_secs],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            "UPDATE lic_ai_credit_reservation SET state = 'SETTLED', settled_minor = ?2, settled_at = ?3 WHERE operation_key_uuid = ?1",
            params![req.operation_key, actual, now_secs],
        )
        .map_err(sqlite_err)?;

        let (r, s, l): (i64, i64, i64) = conn
            .query_row(
                "SELECT reserved_minor, spent_minor, limit_minor FROM lic_ai_credit_budget WHERE org_id = ?1",
                params![org_id],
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
                "SELECT operation_key_uuid, org_id, reserved_minor FROM lic_ai_credit_reservation WHERE state = 'RESERVED' AND lease_expires_at_epoch <= ?1",
            )
            .map_err(sqlite_err)?;
        let rows: Vec<(String, String, i64)> = stmt
            .query_map(params![now_secs], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        let count = rows.len();
        for (op_key, org_id, amt) in rows {
            conn.execute(
                "UPDATE lic_ai_credit_budget SET reserved_minor = MAX(reserved_minor - ?2, 0), updated_at = ?3 WHERE org_id = ?1",
                params![org_id, amt, now_secs],
            )
            .map_err(sqlite_err)?;
            conn.execute(
                "UPDATE lic_ai_credit_reservation SET state = 'EXPIRE_RELEASED', settled_at = ?2 WHERE operation_key_uuid = ?1",
                params![op_key, now_secs],
            )
            .map_err(sqlite_err)?;
        }
        Ok(count)
    }
}
