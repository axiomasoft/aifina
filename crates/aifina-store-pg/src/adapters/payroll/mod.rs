//! PostgreSQL 19 dependency-inverted `DynAsyncPayrollRepo` implementation for `configs/payroll`.

mod adjustment;
pub(crate) mod delivery;
pub(crate) use aifina_store_sqlite::adapters::payroll::{
    accrual, benefit_case as case, benefits, settlement,
};
pub mod delivery_claim;
mod mutations;
pub mod reads;

use aifina_core::{
    BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_pack_ru_connector::payroll_adjustment;
use aifina_ports::BoxFuture;
use aifina_ports::ports::payroll::{
    DynAsyncPayrollRepo, HrEfs1OutboxRecord, HrEmploymentRecord, HrPersonRecord,
    PayrollCommandHandler, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, VerifiedNpdReceiptRecord, org_time_zone_or_default,
};
use serde_json::Value;
use sqlx::{PgConnection, Row};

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
    let (code, status) = if detail.contains("excl_hr_position_occupancy_active_slice") {
        ("aifina.hr.temporal_overlap", 409)
    } else if detail.contains("hr_efs1_signed_event_uq")
        || detail.contains("hr_person_snils_uq")
        || detail.contains("hr_person_inn_dedup_uq")
        || detail.contains("pay_calc_import_key_uq")
        || detail.contains("excl_pay_calc_active_time_overlap")
        || detail.contains("ERR_PAY_PERIOD_CLOSED")
        || detail.contains("ERR_PAY_REGISTER_IMMUTABLE")
        || detail.contains("pay_gl_subledger_link_reg_leg_uq")
        || detail.contains("pay_garnishment_order_writ_uq")
        || detail.contains("pay_fssp_log_order_tranche_uq")
        || detail.contains("pay_bank_salary_reg_tranche_code_uq")
    {
        ("aifina.payroll.conflict", 409)
    } else if detail.contains("ERR_PAY_M1_RETRO_FORBIDDEN")
        || detail.contains("ERR_HR_INVALID_DATE_RANGE")
        || detail.contains("ERR_HR_SLOT_NOT_FOUND")
        || detail.contains("pay_calc_register_org_id_employment_id_person_id_fkey")
        || detail.contains("foreign key constraint")
        || detail.contains("check constraint")
    {
        ("aifina.payroll.validation_failed", 422)
    } else {
        ("aifina.payroll.storage_error", 500)
    };
    ProblemDetails::from_code(code, detail).with_status(status)
}

pub use settlement::command_ability;

/// Dispatches an HR / payroll command inside PG TX2 via the host-injected [`PayrollCommandHandler`].
pub async fn dispatch(
    handler: Option<&dyn PayrollCommandHandler>,
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    dispatch_with_keyring(handler, conn, ctx, key, payload, idempotency, now_ms, None).await
}

/// Dispatches an HR / payroll command inside PG TX2 with optional external retention keyring custody.
#[expect(
    clippy::too_many_arguments,
    reason = "TX2 dispatcher carries handler, PG conn, tenant ctx, command envelope, and external keyring"
)]
pub async fn dispatch_with_keyring(
    handler: Option<&dyn PayrollCommandHandler>,
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
    keyring: Option<&dyn aifina_ports::ExternalRetentionKeyringPort>,
) -> Result<Option<String>, ProblemDetails> {
    if command_ability(key).is_none() {
        return Ok(None);
    }
    let Some(h) = handler else {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.handler_not_configured",
            "payroll handler not registered on PgCommandBus",
        )
        .with_status(503));
    };
    let req_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw = canonicalize_jcs_string(payload).map_err(db_err)?;
    let hire_pii = settlement::extract_hire_pii(key, payload)?;
    let mut repo = PgPayrollRepo {
        conn,
        ctx,
        req_hash,
        idempotency,
        group_seq: 0,
        keyring,
        hire_pii,
    };
    if key == accrual::POST {
        aifina_tax::adapters::dispatch::authorize(ctx, command_ability(key), false)?;
        let work: BoxFuture<'_, _> = Box::pin(accrual::order(&mut repo, ctx, payload, now_ms));
        return work.await.map(Some);
    }
    if matches!(key, case::EVENT | case::REPLY) {
        let work: BoxFuture<'_, _> = Box::pin(case::run(&mut repo, ctx, h, key, payload, now_ms));
        return work.await.map(Some);
    }
    if settlement::handles(key, payload) {
        let work: BoxFuture<'_, _> =
            Box::pin(settlement::run(&mut repo, ctx, key, payload, now_ms));
        return work.await.map(|(r, _)| Some(r));
    }
    if payroll_adjustment::handles(key, payload) {
        let adjustment: BoxFuture<'_, _> = Box::pin(payroll_adjustment::run(
            &mut repo, ctx, h, key, payload, now_ms,
        ));
        let (res, rec) = adjustment.await?;
        let res = if key == "payroll.tranche.post" {
            let work: BoxFuture<'_, _> = Box::pin(settlement::apply_tranche_garnishment(
                &mut repo, ctx, payload, res, rec, now_ms,
            ));
            work.await?
        } else {
            res
        };
        return Ok(Some(res));
    }
    h.dispatch_async(ctx, &mut repo, key, &raw, now_ms).await
}

pub(super) struct PgPayrollRepo<'a> {
    pub(super) conn: &'a mut PgConnection,
    pub(super) ctx: &'a TenantCtx,
    pub(super) req_hash: String,
    pub(super) idempotency: &'a str,
    pub(super) group_seq: u32,
    pub(super) keyring: Option<&'a dyn aifina_ports::ExternalRetentionKeyringPort>,
    pub(super) hire_pii: Option<settlement::HirePiiInput>,
}

fn emp_from_row(r: &sqlx::postgres::PgRow) -> Result<HrEmploymentRecord, ProblemDetails> {
    Ok(HrEmploymentRecord {
        id: PrefixedUlid::parse(&r.try_get::<String, _>("id").map_err(db_err)?).map_err(db_err)?,
        person_id: PrefixedUlid::parse(&r.try_get::<String, _>("person_id").map_err(db_err)?)
            .map_err(db_err)?,
        staffing_slot_id: r
            .try_get::<Option<String>, _>("staffing_slot_id")
            .map_err(db_err)?
            .map(|s| PrefixedUlid::parse(&s))
            .transpose()
            .map_err(db_err)?,
        direction_id: PrefixedUlid::parse(&r.try_get::<String, _>("direction_id").map_err(db_err)?)
            .map_err(db_err)?,
        employment_kind: r.try_get("employment_kind").map_err(db_err)?,
        fte_fraction_bps: r.try_get("fte_fraction_bps").map_err(db_err)?,
        rk_statutory_bps: r.try_get("rk_statutory_bps").map_err(db_err)?,
        sn_statutory_bps: r.try_get("sn_statutory_bps").map_err(db_err)?,
        is_executive_secret: r.try_get("is_executive_secret").map_err(db_err)?,
        hired_on: BusinessDate::parse(&r.try_get::<String, _>("hired_on").map_err(db_err)?)
            .map_err(db_err)?,
        terminated_on: r
            .try_get::<Option<String>, _>("terminated_on")
            .map_err(db_err)?
            .map(|s| BusinessDate::parse(&s))
            .transpose()
            .map_err(db_err)?,
    })
}

impl DynAsyncPayrollRepo for PgPayrollRepo<'_> {
    fn query<'a>(
        &'a mut self,
        q: PayrollRepoQuery,
    ) -> BoxFuture<'a, Result<PayrollRepoAnswer, ProblemDetails>> {
        Box::pin(async move {
            let org = self.ctx.org_id.as_str();
            match q {
                PayrollRepoQuery::FindPersonByBlindIdx { snils, inn } => {
                    let row = sqlx::query(
                        "SELECT id,hr_pii_vault_id,snils_blind_idx,inn_blind_idx,tax_residency_kind,\
                                is_eio_director,children_deduction_spec_jcs \
                         FROM public.hr_person \
                         WHERE org_id=$1 AND (snils_blind_idx=$2 OR ($3::text IS NOT NULL AND inn_blind_idx=$3)) LIMIT 1",
                    )
                    .bind(org).bind(&snils).bind(&inn)
                    .fetch_optional(&mut *self.conn).await.map_err(db_err)?;
                    let person = row
                        .map(|r| {
                            Ok(HrPersonRecord {
                                id: PrefixedUlid::parse(
                                    &r.try_get::<String, _>("id").map_err(db_err)?,
                                )
                                .map_err(db_err)?,
                                hr_pii_vault_id: PrefixedUlid::parse(
                                    &r.try_get::<String, _>("hr_pii_vault_id").map_err(db_err)?,
                                )
                                .map_err(db_err)?,
                                snils_blind_idx: r.try_get("snils_blind_idx").map_err(db_err)?,
                                inn_blind_idx: r.try_get("inn_blind_idx").map_err(db_err)?,
                                tax_residency_kind: r
                                    .try_get("tax_residency_kind")
                                    .map_err(db_err)?,
                                is_eio_director: r.try_get("is_eio_director").map_err(db_err)?,
                                children_deduction_spec_jcs: r
                                    .try_get("children_deduction_spec_jcs")
                                    .map_err(db_err)?,
                            })
                        })
                        .transpose()?;
                    Ok(PayrollRepoAnswer::Person(person))
                }
                PayrollRepoQuery::LoadPersonEmployments(pid) => {
                    let rows = sqlx::query(
                        "SELECT id,person_id,staffing_slot_id,direction_id,employment_kind,\
                                fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,is_executive_secret,\
                                hired_on,terminated_on \
                         FROM public.hr_employment WHERE org_id=$1 AND person_id=$2 ORDER BY hired_on, id",
                    )
                    .bind(org).bind(pid.as_str())
                    .fetch_all(&mut *self.conn).await.map_err(db_err)?;
                    Ok(PayrollRepoAnswer::Employments(
                        rows.iter().map(emp_from_row).collect::<Result<_, _>>()?,
                    ))
                }
                PayrollRepoQuery::LoadEmployment(eid) => {
                    let row = sqlx::query(
                        "SELECT id,person_id,staffing_slot_id,direction_id,employment_kind,\
                                fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,is_executive_secret,\
                                hired_on,terminated_on \
                         FROM public.hr_employment WHERE org_id=$1 AND id=$2 FOR UPDATE",
                    )
                    .bind(org).bind(eid.as_str())
                    .fetch_optional(&mut *self.conn).await.map_err(db_err)?;
                    Ok(PayrollRepoAnswer::Employment(
                        row.as_ref().map(emp_from_row).transpose()?,
                    ))
                }
                PayrollRepoQuery::LoadNonWorkingDates(mut day, to) => {
                    let mut dates = Vec::new();
                    while day <= to {
                        let working: Option<bool> = sqlx::query_scalar(include_str!(
                            "../../../sql/payroll/calendar_day.sql"
                        ))
                        .bind(org)
                        .bind(day.to_string())
                        .fetch_one(&mut *self.conn)
                        .await
                        .map_err(db_err)?;
                        match working {
                            Some(true) => {}
                            Some(false) => dates.push(day),
                            None => return Err(ProblemDetails::from_code("aifina.hr.calendar_incomplete",
                                format!("Expected one recognized production calendar day for {day}"))
                                .with_status(422).with_hint("Install the signed production calendar for the organisation and date.")),
                        }
                        if day == to {
                            break;
                        }
                        day = day.checked_add_days(1).map_err(db_err)?;
                    }
                    Ok(PayrollRepoAnswer::Dates(dates))
                }
                PayrollRepoQuery::LoadEngineMode => {
                    let m: Option<String> = sqlx::query_scalar(
                        "SELECT value::jsonb->>'mode' FROM public.org_setting WHERE org_id=$1 AND key='payroll.engine_mode'",
                    )
                    .bind(org).fetch_optional(&mut *self.conn).await.map_err(db_err)?;
                    Ok(PayrollRepoAnswer::EngineMode(
                        m.unwrap_or_else(|| "M1_LITE".into()),
                    ))
                }
                PayrollRepoQuery::LoadOrgTimeZone => {
                    let z: Option<String> = sqlx::query_scalar(
                        "SELECT value::jsonb->>'iana' FROM public.org_setting WHERE org_id=$1 AND key='org.time_zone'",
                    )
                    .bind(org).fetch_optional(&mut *self.conn).await.map_err(db_err)?
                    .flatten();
                    Ok(PayrollRepoAnswer::TimeZone(org_time_zone_or_default(z)?))
                }
                PayrollRepoQuery::HasReflectionConflict {
                    person_id,
                    month,
                    is_zup,
                } => {
                    let sql = if is_zup {
                        "SELECT EXISTS(SELECT 1 FROM public.pay_calc_register WHERE org_id=$1 AND person_id=$2 AND in_period_month=$3 AND source_import_key IS NULL)"
                    } else {
                        "SELECT EXISTS(SELECT 1 FROM public.pay_calc_register WHERE org_id=$1 AND person_id=$2 AND in_period_month=$3 AND source_import_key IS NOT NULL)"
                    };
                    let exists: bool = sqlx::query_scalar(sql)
                        .bind(org)
                        .bind(person_id.as_str())
                        .bind(&month)
                        .fetch_one(&mut *self.conn)
                        .await
                        .map_err(db_err)?;
                    Ok(PayrollRepoAnswer::Bool(exists))
                }
                PayrollRepoQuery::LoadPerson(pid) => {
                    let row = sqlx::query(
                        "SELECT id,hr_pii_vault_id,snils_blind_idx,inn_blind_idx,tax_residency_kind,\
                                is_eio_director,children_deduction_spec_jcs \
                         FROM public.hr_person WHERE org_id=$1 AND id=$2",
                    )
                    .bind(org)
                    .bind(pid.as_str())
                    .fetch_optional(&mut *self.conn)
                    .await
                    .map_err(db_err)?;
                    let person = row
                        .map(|r| {
                            Ok(HrPersonRecord {
                                id: PrefixedUlid::parse(
                                    &r.try_get::<String, _>("id").map_err(db_err)?,
                                )
                                .map_err(db_err)?,
                                hr_pii_vault_id: PrefixedUlid::parse(
                                    &r.try_get::<String, _>("hr_pii_vault_id").map_err(db_err)?,
                                )
                                .map_err(db_err)?,
                                snils_blind_idx: r.try_get("snils_blind_idx").map_err(db_err)?,
                                inn_blind_idx: r.try_get("inn_blind_idx").map_err(db_err)?,
                                tax_residency_kind: r
                                    .try_get("tax_residency_kind")
                                    .map_err(db_err)?,
                                is_eio_director: r.try_get("is_eio_director").map_err(db_err)?,
                                children_deduction_spec_jcs: r
                                    .try_get("children_deduction_spec_jcs")
                                    .map_err(db_err)?,
                            })
                        })
                        .transpose()?;
                    Ok(PayrollRepoAnswer::Person(person))
                }
                PayrollRepoQuery::LoadEfs1Event(fid) => {
                    let row = sqlx::query(
                        "SELECT id,employment_id,signed_event_id,event_code,gph_trauma_insured,\
                                event_date,statutory_deadline_ts,status,xml_vaulter_ref \
                         FROM public.hr_efs1_outbox WHERE org_id=$1 AND id=$2",
                    )
                    .bind(org)
                    .bind(fid.as_str())
                    .fetch_optional(&mut *self.conn)
                    .await
                    .map_err(db_err)?;
                    let ev = row
                        .map(|r| {
                            Ok(HrEfs1OutboxRecord {
                                id: PrefixedUlid::parse(
                                    &r.try_get::<String, _>("id").map_err(db_err)?,
                                )
                                .map_err(db_err)?,
                                employment_id: PrefixedUlid::parse(
                                    &r.try_get::<String, _>("employment_id").map_err(db_err)?,
                                )
                                .map_err(db_err)?,
                                signed_event_id: r.try_get("signed_event_id").map_err(db_err)?,
                                event_code: r.try_get("event_code").map_err(db_err)?,
                                gph_trauma_insured: r
                                    .try_get("gph_trauma_insured")
                                    .map_err(db_err)?,
                                event_date: BusinessDate::parse(
                                    &r.try_get::<String, _>("event_date").map_err(db_err)?,
                                )
                                .map_err(db_err)?,
                                statutory_deadline_ts: r
                                    .try_get("statutory_deadline_ts")
                                    .map_err(db_err)?,
                                status: r.try_get("status").map_err(db_err)?,
                                xml_vaulter_ref: r.try_get("xml_vaulter_ref").map_err(db_err)?,
                            })
                        })
                        .transpose()?;
                    Ok(PayrollRepoAnswer::Efs1Event(ev))
                }
                PayrollRepoQuery::LoadVerifiedNpdReceipt(cid) => {
                    let row: Option<(String, Option<String>)> = sqlx::query_as("SELECT confirmation_jcs, consumed_by_register_id FROM pay_npd_receipt WHERE org_id = $1 AND id = $2")
                    .bind(org).bind(cid.as_str()).fetch_optional(&mut *self.conn).await.map_err(db_err)?;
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
                    let dig: Option<String> = sqlx::query_scalar(
                        "SELECT source_import_digest FROM public.pay_calc_register WHERE org_id=$1 AND source_import_key=$2 LIMIT 1",
                    )
                    .bind(org).bind(&key).fetch_optional(&mut *self.conn).await.map_err(db_err)?;
                    Ok(PayrollRepoAnswer::OptString(dig))
                }
            }
        })
    }

    fn mutate<'a>(
        &'a mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<PayrollRepoReceipt, ProblemDetails>> {
        Box::pin(async move {
            if let PayrollRepoMutation::InsertPayRegisterRow(row) = &m {
                sqlx::query("SELECT id FROM hr_employment WHERE org_id=$1 AND id=$2 FOR UPDATE")
                    .bind(self.ctx.org_id.as_str())
                    .bind(row.employment_id.as_str())
                    .fetch_one(&mut *self.conn)
                    .await
                    .map_err(db_err)?;
            }
            mutations::execute_mutation(self, m, now_ms).await
        })
    }
}
