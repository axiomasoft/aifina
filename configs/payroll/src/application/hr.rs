//! HR staffing slot, hire/concurrent (`hr_person != hr_employment`), terminate, and EFS-1 submit.

use aifina_core::{
    ActorKind, BusinessDate, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_org::pii_vault::BlindIndexFieldKind;
use aifina_ports::HumanActorProof;
use serde::{Deserialize, Serialize};

use crate::application::gen_hr_id;
use crate::domain::{
    compute_efs1_deadline_ms, encrypt_dual_slot_pii, payroll_err, tenant_blind_index,
    validate_employment_fields,
};
use crate::ports::{
    HrEfs1OutboxRecord, HrEmploymentRecord, HrPersonRecord, HrPiiVaultRecord, HrStaffingSlotRecord,
    PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
};

/// Host-injected HR PII vault cryptographic keys (zero hardcoded seeds).
#[derive(Clone)]
pub struct HrVaultKeys {
    /// Tenant blind-index HMAC master key.
    pub bik_master: [u8; 32],
    /// Operational PII AEAD key.
    pub operational_dek: [u8; 32],
    /// Statutory 125-FZ archive PII AEAD key.
    pub statutory_dek: [u8; 32],
}

fn def_sout() -> String {
    "CLASS_2_PERMISSIBLE".into()
}
fn def_res() -> String {
    "RESIDENT_RF".into()
}
const fn def_fte() -> i64 {
    10_000
}

/// Command `hr.staffing_slot.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateStaffingSlotCommand {
    /// Department / CFD.
    pub direction_id: PrefixedUlid,
    /// Position title.
    pub position_title: String,
    /// 5-digit OKZ code.
    pub okz_code_5: String,
    /// SOUT hazard class.
    #[serde(default = "def_sout")]
    pub sout_hazard_class: String,
    /// FTE limit bps (`10000 = 1.00`).
    pub fte_limit_bps: i64,
    /// Monthly base salary minor units.
    pub base_salary_minor: i64,
}

/// Command `hr.order.hire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HireEmploymentCommand {
    /// Signed order ID.
    pub signed_event_id: String,
    /// Raw SNILS (HMAC-indexed, never stored plaintext outside vault).
    pub snils_raw: String,
    /// Optional raw FL INN.
    #[serde(default)]
    pub inn_raw: Option<String>,
    /// Full name encrypted strictly into `hr_pii_vault`.
    pub full_name_pii: String,
    /// Optional operational contact encrypted into operational slot.
    #[serde(default)]
    pub operational_contact_pii: Option<String>,
    /// Tax residency kind.
    #[serde(default = "def_res")]
    pub tax_residency_kind: String,
    /// Sole executive director flag.
    #[serde(default)]
    pub is_eio_director: bool,
    /// Optional staffing slot ID.
    #[serde(default)]
    pub staffing_slot_id: Option<PrefixedUlid>,
    /// Department / CFD.
    pub direction_id: PrefixedUlid,
    /// Employment kind.
    pub employment_kind: String,
    /// FTE bps (`0..=10000`).
    #[serde(default = "def_fte")]
    pub fte_fraction_bps: i64,
    /// Executive secret flag.
    #[serde(default)]
    pub is_executive_secret: bool,
    /// GPH trauma insurance flag.
    #[serde(default)]
    pub gph_trauma_insured: bool,
    /// Hire date.
    pub hired_on: BusinessDate,
    /// Optional explicit EFS-1 code.
    #[serde(default)]
    pub efs1_event_code: Option<String>,
}

/// Command `hr.order.terminate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminateEmploymentCommand {
    /// Signed termination order ID.
    pub signed_event_id: String,
    /// Employment ULID.
    pub employment_id: PrefixedUlid,
    /// Termination date.
    pub terminated_on: BusinessDate,
    /// Optional explicit EFS-1 code.
    #[serde(default)]
    pub efs1_event_code: Option<String>,
}

/// Command `hr.efs1.submit_signed` requiring [`HumanActorProof`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitSignedEfs1Command {
    /// Outbox ULID.
    pub efs1_id: PrefixedUlid,
    /// Custody XML reference.
    pub xml_vaulter_ref: String,
    /// Verified human actor proof (`ai_forbidden`).
    pub human_actor_proof: Option<HumanActorProof>,
}

/// Receipt returned by `hr.order.hire` (zero raw PII).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HireEmploymentReceipt {
    /// Canonical `hr_person.id`.
    pub person_id: PrefixedUlid,
    /// Created `hr_employment.id`.
    pub employment_id: PrefixedUlid,
    /// True iff existing `hr_person` was reused.
    pub person_reused: bool,
    /// Created `hr_efs1_outbox.id`.
    pub efs1_outbox_id: PrefixedUlid,
    /// Statutory EFS-1 deadline ms.
    pub efs1_deadline_ts: i64,
}

/// Executes `hr.staffing_slot.create`.
pub async fn create_staffing_slot<R: PayrollRepo>(
    repo: &mut R,
    cmd: CreateStaffingSlotCommand,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    if cmd.okz_code_5.len() != 5 || cmd.fte_limit_bps <= 0 || cmd.base_salary_minor < 0 {
        return Err(payroll_err(
            "aifina.payroll.invalid_staffing_slot",
            "invalid slot",
            422,
        ));
    }
    let id = gen_hr_id("hsl")?;
    let slot = HrStaffingSlotRecord {
        id: id.clone(),
        direction_id: cmd.direction_id,
        position_title: cmd.position_title,
        okz_code_5: cmd.okz_code_5,
        sout_hazard_class: cmd.sout_hazard_class,
        fte_limit_bps: cmd.fte_limit_bps,
        base_salary_minor: cmd.base_salary_minor,
        is_active: true,
    };
    repo.mutate(PayrollRepoMutation::InsertStaffingSlot(slot), now_ms)
        .await?;
    Ok(id)
}

/// Executes `hr.order.hire` with SNILS/INN dedup, dual-key vault, and atomic EFS-1 outbox.
pub async fn hire_employment<R: PayrollRepo>(
    repo: &mut R,
    ctx: &TenantCtx,
    k: &HrVaultKeys,
    cmd: HireEmploymentCommand,
    now: i64,
) -> Result<HireEmploymentReceipt, ProblemDetails> {
    validate_employment_fields(
        &cmd.employment_kind,
        cmd.fte_fraction_bps,
        cmd.hired_on,
        None,
    )?;
    let snils = tenant_blind_index(
        &ctx.org_id,
        &k.bik_master,
        BlindIndexFieldKind::Snils11,
        &cmd.snils_raw,
    )?;
    let inn = cmd
        .inn_raw
        .as_deref()
        .map(|r| tenant_blind_index(&ctx.org_id, &k.bik_master, BlindIndexFieldKind::InnFl12, r))
        .transpose()?;
    let q = PayrollRepoQuery::FindPersonByBlindIdx {
        snils: snils.clone(),
        inn: inn.clone(),
    };
    let existing = match repo.query(q).await? {
        PayrollRepoAnswer::Person(p) => p,
        _ => None,
    };
    let (pid, reused) = if let Some(p) = existing {
        (p.id, true)
    } else {
        let (vid, sid, pid) = (gen_hr_id("hpv")?, gen_hr_id("sub")?, gen_hr_id("pty")?);
        let j = |v: serde_json::Value| {
            canonicalize_jcs_string(&v)
                .map_err(|e| payroll_err("aifina.payroll.vault_encrypt_failed", e.to_string(), 500))
        };
        let spt = j(
            serde_json::json!({"fullName": cmd.full_name_pii, "snils": cmd.snils_raw, "inn": cmd.inn_raw}),
        )?;
        let opt = j(serde_json::json!({"contact": cmd.operational_contact_pii}))?;
        let (oct, sct) = encrypt_dual_slot_pii(
            &ctx.org_id,
            sid.as_str(),
            &k.operational_dek,
            &k.statutory_dek,
            opt.as_bytes(),
            spt.as_bytes(),
        )?;
        let v = HrPiiVaultRecord {
            id: vid.clone(),
            subject_id: sid,
            snils_hmac_sha256_hex: snils.clone(),
            inn_hmac_sha256_hex: inn.clone(),
            operational_pii_ciphertext: Some(oct),
            statutory_archive_ciphertext: sct,
            archive_lock_state: "ACTIVE_HR".into(),
        };
        let p = HrPersonRecord {
            id: pid.clone(),
            hr_pii_vault_id: vid,
            snils_blind_idx: snils,
            inn_blind_idx: inn,
            tax_residency_kind: cmd.tax_residency_kind,
            is_eio_director: cmd.is_eio_director,
            children_deduction_spec_jcs: "[]".into(),
        };
        repo.mutate(PayrollRepoMutation::InsertVaultAndPerson(v, p), now)
            .await?;
        (pid, false)
    };
    let ev = cmd.efs1_event_code.unwrap_or_else(|| {
        if cmd.employment_kind == "GPH_SERVICE" {
            "GPH_START".into()
        } else {
            "HIRE".into()
        }
    });
    let end = BusinessDate::new(cmd.hired_on.inner().year() + 1, 2, 1)
        .map_err(|e| payroll_err("aifina.payroll.date_error", e.to_string(), 500))?;
    let nw = match repo
        .query(PayrollRepoQuery::LoadNonWorkingDates(cmd.hired_on, end))
        .await?
    {
        PayrollRepoAnswer::Dates(d) => d,
        _ => Vec::new(),
    };
    let ddl = compute_efs1_deadline_ms(&ev, cmd.hired_on, &nw)?;
    let (eid, fid) = (gen_hr_id("emp")?, gen_hr_id("efs")?);
    let emp = HrEmploymentRecord {
        id: eid.clone(),
        person_id: pid.clone(),
        staffing_slot_id: cmd.staffing_slot_id,
        direction_id: cmd.direction_id,
        employment_kind: cmd.employment_kind,
        fte_fraction_bps: cmd.fte_fraction_bps,
        rk_statutory_bps: 10_000,
        sn_statutory_bps: 0,
        is_executive_secret: cmd.is_executive_secret,
        hired_on: cmd.hired_on,
        terminated_on: None,
    };
    let efs = HrEfs1OutboxRecord {
        id: fid.clone(),
        employment_id: eid.clone(),
        signed_event_id: cmd.signed_event_id,
        event_code: ev,
        gph_trauma_insured: cmd.gph_trauma_insured,
        event_date: cmd.hired_on,
        statutory_deadline_ts: ddl,
        status: "QUEUED".into(),
        xml_vaulter_ref: None,
    };
    repo.mutate(PayrollRepoMutation::InsertEmploymentAndEfs1(emp, efs), now)
        .await?;
    Ok(HireEmploymentReceipt {
        person_id: pid,
        employment_id: eid,
        person_reused: reused,
        efs1_outbox_id: fid,
        efs1_deadline_ts: ddl,
    })
}

/// Executes `hr.order.terminate` and atomically queues `TERMINATION`/`GPH_END` EFS-1 row.
pub async fn terminate_employment<R: PayrollRepo>(
    repo: &mut R,
    cmd: TerminateEmploymentCommand,
    now: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let emp = match repo
        .query(PayrollRepoQuery::LoadEmployment(cmd.employment_id.clone()))
        .await?
    {
        PayrollRepoAnswer::Employment(Some(e)) => e,
        _ => {
            return Err(payroll_err(
                "aifina.payroll.employment_not_found",
                "unknown employment",
                404,
            ));
        }
    };
    validate_employment_fields(
        &emp.employment_kind,
        emp.fte_fraction_bps,
        emp.hired_on,
        Some(cmd.terminated_on),
    )?;
    let ev = cmd.efs1_event_code.unwrap_or_else(|| {
        if emp.employment_kind == "GPH_SERVICE" {
            "GPH_END".into()
        } else {
            "TERMINATION".into()
        }
    });
    let end = BusinessDate::new(cmd.terminated_on.inner().year() + 1, 2, 1)
        .map_err(|e| payroll_err("aifina.payroll.date_error", e.to_string(), 500))?;
    let nw = match repo
        .query(PayrollRepoQuery::LoadNonWorkingDates(
            cmd.terminated_on,
            end,
        ))
        .await?
    {
        PayrollRepoAnswer::Dates(d) => d,
        _ => Vec::new(),
    };
    let ddl = compute_efs1_deadline_ms(&ev, cmd.terminated_on, &nw)?;
    let fid = gen_hr_id("efs")?;
    let efs = HrEfs1OutboxRecord {
        id: fid.clone(),
        employment_id: cmd.employment_id.clone(),
        signed_event_id: cmd.signed_event_id,
        event_code: ev,
        gph_trauma_insured: false,
        event_date: cmd.terminated_on,
        statutory_deadline_ts: ddl,
        status: "QUEUED".into(),
        xml_vaulter_ref: None,
    };
    repo.mutate(
        PayrollRepoMutation::TerminateEmploymentAndEfs1(cmd.employment_id, cmd.terminated_on, efs),
        now,
    )
    .await?;
    Ok(fid)
}

/// Executes `hr.efs1.submit_signed` gated strictly by [`HumanActorProof`].
pub async fn submit_signed_efs1<R: PayrollRepo>(
    repo: &mut R,
    ctx: &TenantCtx,
    cmd: SubmitSignedEfs1Command,
    now: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    if ctx.actor_kind != ActorKind::Human {
        return Err(payroll_err(
            "aifina.authz.human_actor_proof_required",
            "ERR_AI_FORBIDDEN",
            403,
        ));
    }
    let Some(p) = cmd.human_actor_proof else {
        return Err(payroll_err(
            "aifina.authz.human_actor_proof_required",
            "ERR_HUMAN_ACTOR_PROOF_REQUIRED",
            403,
        ));
    };
    if p.actor_user_id != ctx.actor_id || !p.is_valid_at(now / 1000) {
        return Err(payroll_err(
            "aifina.authz.human_actor_proof_invalid",
            "invalid proof",
            403,
        ));
    }
    repo.mutate(
        PayrollRepoMutation::MarkEfs1SignedSent(cmd.efs1_id.clone(), cmd.xml_vaulter_ref),
        now,
    )
    .await?;
    Ok(cmd.efs1_id)
}
