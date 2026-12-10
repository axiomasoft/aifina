//! SQLite 3.54+ STRICT dependency-inverted `DynSyncPayrollRepo` implementation for `configs/payroll`.

pub mod delivery;
mod mutations;
#[cfg(test)]
mod occupancy_smoke;
pub mod reads;

use aifina_core::{
    BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::ports::payroll::{
    DynSyncPayrollRepo, HrEfs1OutboxRecord, HrEmploymentRecord, HrPersonRecord,
    PayrollCommandHandler, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, VerifiedNpdReceiptRecord, org_time_zone_or_default,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;

pub(super) fn db_err(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    if detail.contains("ERR_HR_SLOT_FTE_EXCEEDED") {
        let mut problem = ProblemDetails::from_code(
            "aifina.hr.staffing_fte_exceeded",
            "The assignment exceeds the available staffing capacity.",
        )
        .with_status(409)
        .with_hint("Reduce the FTE fraction or choose an interval with available capacity.");
        problem.problem_type = "urn:aifina:problem:hr:staffing_fte_exceeded".into();
        problem.category = aifina_core::ProblemKind::ConflictFailure
            .as_category()
            .into();
        return problem;
    }
    let (code, status) = if detail.contains("ERR_TEMPORAL_OVERLAP") {
        ("aifina.hr.temporal_overlap", 409)
    } else if detail.contains("ERR_PAY_TIME_OVERLAP")
        || detail.contains("ERR_PAY_PERIOD_CLOSED")
        || detail.contains("ERR_PAY_REGISTER_IMMUTABLE")
        || detail.contains("UNIQUE constraint failed")
    {
        ("aifina.payroll.conflict", 409)
    } else if detail.contains("ERR_PAY_M1_RETRO_FORBIDDEN")
        || detail.contains("ERR_HR_INVALID_DATE_RANGE")
        || detail.contains("ERR_HR_SLOT_NOT_FOUND")
        || detail.contains("FOREIGN KEY constraint failed")
        || detail.contains("CHECK constraint failed")
    {
        ("aifina.payroll.validation_failed", 422)
    } else {
        ("aifina.payroll.storage_error", 500)
    };
    ProblemDetails::from_code(code, detail).with_status(status)
}

/// Static capability map for HR / payroll write commands.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        "hr.staffing_slot.create"
        | "hr.order.hire"
        | "hr.order.terminate"
        | "hr.efs1.submit_signed" => Some("hr.order.manage"),
        "payroll.run.calculate" => Some("payroll.run.calculate"),
        "payroll.run.post" | "payroll.npd.confirm_receipt" | "payroll.zup.import_reflection" => {
            Some("payroll.run.post")
        }
        _ => None,
    }
}

/// Dispatches an HR / payroll command inside SQLite `BEGIN IMMEDIATE` via [`PayrollCommandHandler`].
pub fn dispatch(
    handler: Option<&dyn PayrollCommandHandler>,
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if command_ability(key).is_none() {
        return Ok(None);
    }
    if conn.is_autocommit() {
        return Err(db_err("payroll write requires active BEGIN IMMEDIATE TX"));
    }
    let Some(h) = handler else {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.handler_not_configured",
            "payroll handler not registered on SqliteLocalCommandBus",
        )
        .with_status(503));
    };
    let req_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw = canonicalize_jcs_string(payload).map_err(db_err)?;
    let mut repo = SqlitePayrollRepo {
        conn,
        ctx,
        req_hash,
        idempotency,
        group_seq: 0,
    };
    let out = h.dispatch_sync(ctx, &mut repo, key, &raw, now_ms)?;
    if let Some(res) = &out {
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now_ms,
                idempotency,
                key,
                ctx.org_id.as_str(),
                res
            ],
        )
        .map_err(db_err)?;
    }
    Ok(out)
}

pub(super) struct SqlitePayrollRepo<'a> {
    pub(super) conn: &'a Connection,
    pub(super) ctx: &'a TenantCtx,
    pub(super) req_hash: String,
    pub(super) idempotency: &'a str,
    pub(super) group_seq: u32,
}

fn emp_from_row(r: &Row<'_>) -> Result<HrEmploymentRecord, ProblemDetails> {
    Ok(HrEmploymentRecord {
        id: PrefixedUlid::parse(&r.get::<_, String>("id").map_err(db_err)?).map_err(db_err)?,
        person_id: PrefixedUlid::parse(&r.get::<_, String>("person_id").map_err(db_err)?)
            .map_err(db_err)?,
        staffing_slot_id: r
            .get::<_, Option<String>>("staffing_slot_id")
            .map_err(db_err)?
            .map(|s| PrefixedUlid::parse(&s))
            .transpose()
            .map_err(db_err)?,
        direction_id: PrefixedUlid::parse(&r.get::<_, String>("direction_id").map_err(db_err)?)
            .map_err(db_err)?,
        employment_kind: r.get("employment_kind").map_err(db_err)?,
        fte_fraction_bps: r.get("fte_fraction_bps").map_err(db_err)?,
        rk_statutory_bps: r.get("rk_statutory_bps").map_err(db_err)?,
        sn_statutory_bps: r.get("sn_statutory_bps").map_err(db_err)?,
        is_executive_secret: r.get::<_, i64>("is_executive_secret").map_err(db_err)? != 0,
        hired_on: BusinessDate::parse(&r.get::<_, String>("hired_on").map_err(db_err)?)
            .map_err(db_err)?,
        terminated_on: r
            .get::<_, Option<String>>("terminated_on")
            .map_err(db_err)?
            .map(|s| BusinessDate::parse(&s))
            .transpose()
            .map_err(db_err)?,
    })
}

impl DynSyncPayrollRepo for SqlitePayrollRepo<'_> {
    fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        match q {
            PayrollRepoQuery::FindPersonByBlindIdx { snils, inn } => {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT id,hr_pii_vault_id,snils_blind_idx,inn_blind_idx,tax_residency_kind,\
                                is_eio_director,children_deduction_spec_jcs \
                         FROM hr_person WHERE org_id=?1 AND (snils_blind_idx=?2 OR (?3 IS NOT NULL AND inn_blind_idx=?3)) LIMIT 1",
                    )
                    .map_err(db_err)?;
                let row = stmt
                    .query_row(params![org, snils, inn], |r| {
                        Ok((
                            r.get::<_, String>("id")?,
                            r.get::<_, String>("hr_pii_vault_id")?,
                            r.get::<_, String>("snils_blind_idx")?,
                            r.get::<_, Option<String>>("inn_blind_idx")?,
                            r.get::<_, String>("tax_residency_kind")?,
                            r.get::<_, i64>("is_eio_director")?,
                            r.get::<_, String>("children_deduction_spec_jcs")?,
                        ))
                    })
                    .optional()
                    .map_err(db_err)?;
                let p = row
                    .map(|t| {
                        Ok(HrPersonRecord {
                            id: PrefixedUlid::parse(&t.0).map_err(db_err)?,
                            hr_pii_vault_id: PrefixedUlid::parse(&t.1).map_err(db_err)?,
                            snils_blind_idx: t.2,
                            inn_blind_idx: t.3,
                            tax_residency_kind: t.4,
                            is_eio_director: t.5 != 0,
                            children_deduction_spec_jcs: t.6,
                        })
                    })
                    .transpose()?;
                Ok(PayrollRepoAnswer::Person(p))
            }
            PayrollRepoQuery::LoadPersonEmployments(pid) => {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT id,person_id,staffing_slot_id,direction_id,employment_kind,\
                                fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,is_executive_secret,\
                                hired_on,terminated_on \
                         FROM hr_employment WHERE org_id=?1 AND person_id=?2 ORDER BY hired_on, id",
                    )
                    .map_err(db_err)?;
                let mut rows = stmt.query(params![org, pid.as_str()]).map_err(db_err)?;
                let mut out = Vec::new();
                while let Some(r) = rows.next().map_err(db_err)? {
                    out.push(emp_from_row(r)?);
                }
                Ok(PayrollRepoAnswer::Employments(out))
            }
            PayrollRepoQuery::LoadEmployment(eid) => {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT id,person_id,staffing_slot_id,direction_id,employment_kind,\
                                fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,is_executive_secret,\
                                hired_on,terminated_on \
                         FROM hr_employment WHERE org_id=?1 AND id=?2",
                    )
                    .map_err(db_err)?;
                let mut rows = stmt.query(params![org, eid.as_str()]).map_err(db_err)?;
                let res = rows.next().map_err(db_err)?.map(emp_from_row).transpose()?;
                Ok(PayrollRepoAnswer::Employment(res))
            }
            PayrollRepoQuery::LoadNonWorkingDates(from, to) => {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT cal_date FROM ref_production_calendar \
                         WHERE superseded_by_id IS NULL AND cal_date >= ?1 AND cal_date <= ?2 \
                           AND day_kind IN ('WEEKEND','HOLIDAY','NON_WORKING')",
                    )
                    .map_err(db_err)?;
                let raw: Vec<String> = stmt
                    .query_map(params![from.to_string(), to.to_string()], |r| {
                        r.get("cal_date")
                    })
                    .map_err(db_err)?
                    .collect::<Result<_, _>>()
                    .map_err(db_err)?;
                Ok(PayrollRepoAnswer::Dates(
                    raw.iter()
                        .map(|s| BusinessDate::parse(s).map_err(db_err))
                        .collect::<Result<_, _>>()?,
                ))
            }
            PayrollRepoQuery::LoadEngineMode => {
                let m: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT json_extract(value, '$.mode') AS mode FROM org_setting WHERE org_id=?1 AND key='payroll.engine_mode'",
                        params![org],
                        |r| r.get("mode"),
                    )
                    .optional()
                    .map_err(db_err)?;
                Ok(PayrollRepoAnswer::EngineMode(
                    m.unwrap_or_else(|| "M1_LITE".into()),
                ))
            }
            PayrollRepoQuery::LoadOrgTimeZone => {
                let z: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT json_extract(value, '$.iana') AS iana FROM org_setting WHERE org_id=?1 AND key='org.time_zone'",
                        params![org],
                        |r| r.get("iana"),
                    )
                    .optional()
                    .map_err(db_err)?
                    .flatten();
                Ok(PayrollRepoAnswer::TimeZone(org_time_zone_or_default(z)?))
            }
            PayrollRepoQuery::HasReflectionConflict {
                person_id,
                month,
                is_zup,
            } => {
                let sql = if is_zup {
                    "SELECT EXISTS(SELECT 1 FROM pay_calc_register WHERE org_id=?1 AND person_id=?2 AND in_period_month=?3 AND source_import_key IS NULL)"
                } else {
                    "SELECT EXISTS(SELECT 1 FROM pay_calc_register WHERE org_id=?1 AND person_id=?2 AND in_period_month=?3 AND source_import_key IS NOT NULL)"
                };
                let ex: i64 = self
                    .conn
                    .query_row(sql, params![org, person_id.as_str(), month], |r| r.get(0))
                    .map_err(db_err)?;
                Ok(PayrollRepoAnswer::Bool(ex != 0))
            }
            PayrollRepoQuery::LoadPerson(pid) => {
                let row = self
                    .conn
                    .query_row(
                        "SELECT id,hr_pii_vault_id,snils_blind_idx,inn_blind_idx,tax_residency_kind,\
                                is_eio_director,children_deduction_spec_jcs \
                         FROM hr_person WHERE org_id=?1 AND id=?2",
                        params![org, pid.as_str()],
                        |r| {
                            Ok((
                                r.get::<_, String>("id")?,
                                r.get::<_, String>("hr_pii_vault_id")?,
                                r.get::<_, String>("snils_blind_idx")?,
                                r.get::<_, Option<String>>("inn_blind_idx")?,
                                r.get::<_, String>("tax_residency_kind")?,
                                r.get::<_, i64>("is_eio_director")?,
                                r.get::<_, String>("children_deduction_spec_jcs")?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(db_err)?;
                let p = row
                    .map(|t| {
                        Ok(HrPersonRecord {
                            id: PrefixedUlid::parse(&t.0).map_err(db_err)?,
                            hr_pii_vault_id: PrefixedUlid::parse(&t.1).map_err(db_err)?,
                            snils_blind_idx: t.2,
                            inn_blind_idx: t.3,
                            tax_residency_kind: t.4,
                            is_eio_director: t.5 != 0,
                            children_deduction_spec_jcs: t.6,
                        })
                    })
                    .transpose()?;
                Ok(PayrollRepoAnswer::Person(p))
            }
            PayrollRepoQuery::LoadEfs1Event(fid) => {
                let row = self
                    .conn
                    .query_row(
                        "SELECT id,employment_id,signed_event_id,event_code,gph_trauma_insured,\
                                event_date,statutory_deadline_ts,status,xml_vaulter_ref \
                         FROM hr_efs1_outbox WHERE org_id=?1 AND id=?2",
                        params![org, fid.as_str()],
                        |r| {
                            Ok((
                                r.get::<_, String>("id")?,
                                r.get::<_, String>("employment_id")?,
                                r.get::<_, String>("signed_event_id")?,
                                r.get::<_, String>("event_code")?,
                                r.get::<_, i64>("gph_trauma_insured")?,
                                r.get::<_, String>("event_date")?,
                                r.get::<_, i64>("statutory_deadline_ts")?,
                                r.get::<_, String>("status")?,
                                r.get::<_, Option<String>>("xml_vaulter_ref")?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(db_err)?;
                let ev = row
                    .map(|t| {
                        Ok(HrEfs1OutboxRecord {
                            id: PrefixedUlid::parse(&t.0).map_err(db_err)?,
                            employment_id: PrefixedUlid::parse(&t.1).map_err(db_err)?,
                            signed_event_id: t.2,
                            event_code: t.3,
                            gph_trauma_insured: t.4 != 0,
                            event_date: BusinessDate::parse(&t.5).map_err(db_err)?,
                            statutory_deadline_ts: t.6,
                            status: t.7,
                            xml_vaulter_ref: t.8,
                        })
                    })
                    .transpose()?;
                Ok(PayrollRepoAnswer::Efs1Event(ev))
            }
            PayrollRepoQuery::LoadVerifiedNpdReceipt(cid) => {
                let row: Option<(String, Option<String>)> = self.conn.query_row("SELECT confirmation_jcs, consumed_by_register_id FROM pay_npd_receipt WHERE org_id = ?1 AND id = ?2", params![org,cid.as_str()], |row| Ok((row.get(0)?,row.get(1)?))).optional().map_err(db_err)?;
                let rec = row
                    .map(|(jcs, consumed)| {
                        let mut record: VerifiedNpdReceiptRecord =
                            serde_json::from_str(&jcs).map_err(db_err)?;
                        record.consumed_by_register_id = consumed
                            .as_deref()
                            .map(PrefixedUlid::parse)
                            .transpose()
                            .map_err(db_err)?;
                        Ok::<_, ProblemDetails>(record)
                    })
                    .transpose()?;
                Ok(PayrollRepoAnswer::VerifiedNpdReceipt(rec))
            }
            PayrollRepoQuery::FindImportDigest(key) => {
                let dig: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT source_import_digest FROM pay_calc_register WHERE org_id=?1 AND source_import_key=?2 LIMIT 1",
                        params![org, key],
                        |r| r.get("source_import_digest"),
                    )
                    .optional()
                    .map_err(db_err)?;
                Ok(PayrollRepoAnswer::OptString(dig))
            }
        }
    }

    fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails> {
        mutations::execute_mutation(self, m, now_ms)
    }
}

#[cfg(test)]
mod org_time_zone_tests {
    use super::*;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};

    fn zone_for(setting: Option<&str>) -> Result<String, ProblemDetails> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        conn.execute_batch(
            "CREATE TABLE org_setting (org_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL) STRICT;",
        )
        .map_err(db_err)?;
        let org = OrgId::generate();
        if let Some(value) = setting {
            conn.execute(
                "INSERT INTO org_setting(org_id,key,value) VALUES(?1,'org.time_zone',?2)",
                params![org.as_str(), value],
            )
            .map_err(db_err)?;
        }
        let ctx = TenantCtx {
            tenant_id: TenantId::generate(),
            org_id: org,
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 0,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: String::new(),
            read_sensitive: false,
        };
        let mut repo = SqlitePayrollRepo {
            conn: &conn,
            ctx: &ctx,
            req_hash: String::new(),
            idempotency: "k",
            group_seq: 0,
        };
        match repo.query(PayrollRepoQuery::LoadOrgTimeZone)? {
            PayrollRepoAnswer::TimeZone(tz) => Ok(tz.to_string()),
            _ => Err(db_err("unexpected answer")),
        }
    }

    #[test]
    fn reads_configured_zone_and_defaults_to_moscow() -> Result<(), ProblemDetails> {
        assert_eq!(zone_for(None)?, "Europe/Moscow");
        assert_eq!(
            zone_for(Some(r#"{"iana":"Asia/Kamchatka"}"#))?,
            "Asia/Kamchatka"
        );
        assert!(zone_for(Some(r#"{"iana":"Not/AZone"}"#)).is_err());
        Ok(())
    }
}
