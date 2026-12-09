//! HR staffing slot, hire/concurrent (`hr_person != hr_employment`), terminate, and EFS-1 submit.

use aifina_core::{
    BusinessDate, Money, OrgTimeZone, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string,
};
use aifina_org::pii_vault::BlindIndexFieldKind;
use aifina_ports::HumanActorProof;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::application::egress_verify::{
    PreparedSubmitSignedEfs1, verify_efs1_delivery_attestation, verify_efs1_human_proof,
};
use crate::application::gen_hr_id;
use crate::domain::{
    compute_efs1_deadline_ms, encrypt_dual_slot_pii, payroll_err, tenant_blind_index,
    validate_employment_fields,
};
use crate::ports::{
    HrEfs1OutboxRecord, HrEmploymentRecord, HrPersonRecord, HrPiiVaultRecord, HrStaffingSlotRecord,
    PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
};

/// Host-injected HR PII vault & attestation cryptographic keys (zero hardcoded seeds).
#[derive(Clone)]
pub struct HrVaultKeys {
    /// Tenant blind-index HMAC master key.
    pub bik_master: [u8; 32],
    /// Operational PII AEAD key.
    pub operational_dek: [u8; 32],
    /// Statutory 125-FZ archive PII AEAD key.
    pub statutory_dek: [u8; 32],
    /// Step-up `HumanActorProof` HMAC binding key.
    pub step_up_secret: [u8; 32],
    /// Pre-TX egress verification attestation HMAC key.
    pub attestation_secret: [u8; 32],
}

impl HrVaultKeys {
    /// Derives domain-separated HR vault, step-up proof, and egress attestation keys from a 32-byte host secret.
    #[must_use]
    pub fn derive_from_host_secret(host_secret: &[u8; 32]) -> Self {
        let derive = |tag: &[u8]| -> [u8; 32] {
            let mut h = Sha256::new();
            h.update(host_secret);
            h.update(tag);
            h.finalize().into()
        };
        Self {
            bik_master: derive(b"aifina.payroll.bik_master.v1"),
            operational_dek: derive(b"aifina.payroll.op_dek.v1"),
            statutory_dek: derive(b"aifina.payroll.stat_dek.v1"),
            step_up_secret: derive(b"aifina.payroll.step_up.v1"),
            attestation_secret: derive(b"aifina.payroll.attestation.v1"),
        }
    }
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
    /// Monthly base salary (`Money` wire format).
    pub base_salary: Money,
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

async fn load_org_time_zone<R: PayrollRepo>(repo: &mut R) -> Result<OrgTimeZone, ProblemDetails> {
    match repo.query(PayrollRepoQuery::LoadOrgTimeZone).await? {
        PayrollRepoAnswer::TimeZone(tz) => Ok(tz),
        _ => Err(payroll_err(
            "aifina.payroll.invalid_org_time_zone",
            "repository did not answer the organisation time zone",
            500,
        )),
    }
}

/// Executes `hr.staffing_slot.create`.
pub async fn create_staffing_slot<R: PayrollRepo>(
    repo: &mut R,
    cmd: CreateStaffingSlotCommand,
    now_ms: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    if cmd.okz_code_5.len() != 5 || cmd.fte_limit_bps <= 0 || cmd.base_salary.minor < 0 {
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
        base_salary_minor: cmd.base_salary.minor,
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
    let tz = load_org_time_zone(repo).await?;
    let ddl = compute_efs1_deadline_ms(&ev, cmd.hired_on, &nw, &tz)?;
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
    let tz = load_org_time_zone(repo).await?;
    let ddl = compute_efs1_deadline_ms(&ev, cmd.terminated_on, &nw, &tz)?;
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

/// Executes `hr.efs1.submit_signed` gated strictly by bound step-up [`HumanActorProof`],
/// confirmed `EgressPort` delivery attestation, and an existing `QUEUED` outbox event.
pub async fn submit_signed_efs1<R: PayrollRepo>(
    repo: &mut R,
    ctx: &TenantCtx,
    keys: &HrVaultKeys,
    prepared: PreparedSubmitSignedEfs1,
    now: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let cmd = prepared.command;
    verify_efs1_human_proof(
        keys,
        ctx,
        &cmd.efs1_id,
        &cmd.xml_vaulter_ref,
        cmd.human_actor_proof.as_ref(),
        now / 1000,
    )?;
    verify_efs1_delivery_attestation(
        keys,
        &ctx.org_id,
        &cmd.efs1_id,
        &cmd.xml_vaulter_ref,
        &prepared.delivery,
    )?;
    let ev = match repo
        .query(PayrollRepoQuery::LoadEfs1Event(cmd.efs1_id.clone()))
        .await?
    {
        PayrollRepoAnswer::Efs1Event(Some(e)) => e,
        _ => {
            return Err(payroll_err(
                "aifina.payroll.efs1_not_found",
                "EFS-1 not found",
                404,
            ));
        }
    };
    if ev.status != "QUEUED" {
        return Err(payroll_err(
            "aifina.payroll.efs1_not_queued",
            format!("EFS-1 status `{}` != QUEUED", ev.status),
            409,
        ));
    }
    repo.mutate(
        PayrollRepoMutation::MarkEfs1SignedSent(cmd.efs1_id.clone(), cmd.xml_vaulter_ref),
        now,
    )
    .await?;
    Ok(cmd.efs1_id)
}
