//! M1 Payroll Lite run (`payroll.run.post`), pure calculation, and 1C:ZUP reflection importer.

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use serde::{Deserialize, Serialize};

use crate::application::gen_hr_id;
pub use crate::application::zup_import::{
    ImportZupReflectionCommand, ImportZupReflectionReceipt, ZupReflectionLine,
    import_zup_reflection, parse_zup_reflection_xml,
};
use crate::domain::{
    M1PayrollLiteCalculator, NpdSelfEmployedGate, SalaryProrationInput, SalaryProrationResult,
    payroll_err,
};
use crate::ports::{
    PayCalcRegisterRecord, PayrollRepo, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, SensitivePayrollPosting, VerifiedNpdReceiptProof,
};

/// Payroll accrual kind supported in Stage 1 `M1 HR Lite`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PayrollAccrualKind {
    /// Monthly salary (with 1st-half advance and remainder).
    SalaryProrated,
    /// One-time bonus.
    OneTimeBonus,
    /// Civil contract fee (`GPH_SERVICE`).
    GphServiceFee,
    /// Self-employed payout (`NPD_SELF_EMPLOYED`).
    NpdSelfEmployedPayout,
}

/// Command `payroll.run.post`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostPayrollLiteCommand {
    /// Owning person ID.
    pub person_id: PrefixedUlid,
    /// Employment ID.
    pub employment_id: PrefixedUlid,
    /// Accounting posting month (`YYYY-MM`).
    pub in_period_month: String,
    /// Economic period (`YYYY-MM`).
    pub for_period_month: String,
    /// Inclusive accrual start.
    pub for_start_date: BusinessDate,
    /// Inclusive accrual end.
    pub for_end_date: BusinessDate,
    /// Accrual kind.
    pub kind: PayrollAccrualKind,
    /// Functional currency.
    pub currency: CurrencyCode,
    /// Cost debit account (`20.01`, `25.01`, `26`, `44.01`).
    pub cost_account_code: String,
    /// Salary proration parameters.
    #[serde(default)]
    pub salary_input: Option<SalaryProrationInput>,
    /// Flat gross amount for bonus/GPH/NPD.
    #[serde(default)]
    pub flat_gross_minor: Option<i64>,
    /// Optional PIT withholding (`70.01 -> 68.01`).
    #[serde(default)]
    pub pit_withheld_minor: i64,
    /// Optional social contributions (`cost -> 69.09`).
    #[serde(default)]
    pub contrib_minor: i64,
    /// Retro delta flag (must be `false` in M1 Lite).
    #[serde(default)]
    pub is_retro_delta: bool,
    /// Displaced entry ID (must be `None` in M1 Lite).
    #[serde(default)]
    pub displaces_entry_id: Option<PrefixedUlid>,
    /// Verified FNS NPD receipt proof.
    #[serde(default)]
    pub npd_receipt_proof: Option<VerifiedNpdReceiptProof>,
    /// Payee INN blind index.
    #[serde(default)]
    pub payee_inn_blind_idx: Option<String>,
    /// Optional article hot slot.
    #[serde(default)]
    pub article_id: Option<PrefixedUlid>,
}

/// Receipt returned by `payroll.run.post`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostPayrollLiteReceipt {
    /// Inserted `pay_calc_register.id`.
    pub register_row_id: PrefixedUlid,
    /// Gross minor units.
    pub gross_minor: i64,
    /// First-half advance minor units.
    pub advance_minor: i64,
    /// Remainder before withholding.
    pub remainder_minor: i64,
    /// Sealed sensitive GL entry IDs.
    pub entry_ids: Vec<JournalEntryId>,
}

/// Executes `payroll.run.post`.
pub async fn post_payroll_lite<R: PayrollRepo>(
    repo: &mut R,
    _ctx: &TenantCtx,
    cmd: PostPayrollLiteCommand,
    now: i64,
) -> Result<PostPayrollLiteReceipt, ProblemDetails> {
    let mode = match repo.query(PayrollRepoQuery::LoadEngineMode).await? {
        PayrollRepoAnswer::EngineMode(m) => m,
        _ => "M1_LITE".into(),
    };
    if mode == "M1_LITE"
        && (cmd.is_retro_delta
            || cmd.displaces_entry_id.is_some()
            || cmd.in_period_month != cmd.for_period_month)
    {
        return Err(payroll_err(
            "aifina.payroll.m1_retro_forbidden",
            "ERR_PAY_M1_RETRO_FORBIDDEN",
            422,
        ));
    }
    let cq = PayrollRepoQuery::HasReflectionConflict {
        person_id: cmd.person_id.clone(),
        month: cmd.in_period_month.clone(),
        is_zup: false,
    };
    if matches!(repo.query(cq).await?, PayrollRepoAnswer::Bool(true)) {
        return Err(payroll_err(
            "aifina.payroll.duplicate_reflection_source",
            "ERR_PAY_DOUBLE_REFLECTION",
            409,
        ));
    }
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
    if emp.person_id != cmd.person_id {
        return Err(payroll_err(
            "aifina.payroll.person_employment_mismatch",
            "ERR_PERSON_EMPLOYMENT_MISMATCH",
            422,
        ));
    }

    let (gross, adv, rem, cls, code, wm, cr_acc) = match cmd.kind {
        PayrollAccrualKind::SalaryProrated => {
            let s = cmd.salary_input.ok_or_else(|| {
                payroll_err("aifina.payroll.missing_salary_input", "salaryInput", 422)
            })?;
            let r = M1PayrollLiteCalculator::calculate_salary_proration(&s)?;
            (
                r.monthly_gross_minor,
                r.advance_first_half_minor,
                r.remainder_before_withholding_minor,
                "TIME_BASED",
                "SALARY",
                s.worked_units_total * 1000,
                "70.01",
            )
        }
        PayrollAccrualKind::OneTimeBonus | PayrollAccrualKind::GphServiceFee => {
            let g = cmd.flat_gross_minor.unwrap_or(0);
            if g <= 0 {
                return Err(payroll_err(
                    "aifina.payroll.invalid_amount",
                    "amount <= 0",
                    422,
                ));
            }
            let (c, a) = if cmd.kind == PayrollAccrualKind::OneTimeBonus {
                ("BONUS_LUMP", "70.01")
            } else {
                ("GPH_FEE", "76.09")
            };
            (g, 0, g, "LUMP_SUM", c, 0, a)
        }
        PayrollAccrualKind::NpdSelfEmployedPayout => {
            let g = cmd.flat_gross_minor.unwrap_or(0);
            let emps = match repo
                .query(PayrollRepoQuery::LoadPersonEmployments(
                    cmd.person_id.clone(),
                ))
                .await?
            {
                PayrollRepoAnswer::Employments(v) => v,
                _ => Vec::new(),
            };
            NpdSelfEmployedGate::check_payout(
                &emps,
                cmd.payee_inn_blind_idx.as_deref().unwrap_or(""),
                cmd.for_end_date,
                g,
                cmd.npd_receipt_proof.as_ref(),
            )?;
            (g, 0, g, "LUMP_SUM", "NPD_FEE", 0, "76.09")
        }
    };

    let pdir = (!emp.is_executive_secret).then(|| emp.direction_id.clone());
    let mut entry_ids = Vec::new();
    for (dr, cr, amt, desc) in [
        (
            cmd.cost_account_code.as_str(),
            cr_acc,
            gross,
            format!("payroll {code}"),
        ),
        (
            cmd.cost_account_code.as_str(),
            "69.09",
            cmd.contrib_minor,
            "payroll contrib".into(),
        ),
        (
            cr_acc,
            "68.01",
            cmd.pit_withheld_minor,
            "payroll PIT".into(),
        ),
    ] {
        if amt <= 0 {
            continue;
        }
        let p = SensitivePayrollPosting {
            occurred_on: cmd.for_end_date,
            currency: cmd.currency,
            debit_account_code: dr.into(),
            credit_account_code: cr.into(),
            amount_minor: amt,
            direction_id: pdir.clone(),
            article_id: cmd.article_id.clone(),
            description: desc,
        };
        if let PayrollRepoReceipt::Entry(id) = repo
            .mutate(PayrollRepoMutation::PostSensitiveEntry(p), now)
            .await?
        {
            entry_ids.push(id);
        }
    }
    let rid = gen_hr_id("pcr")?;
    let row = PayCalcRegisterRecord {
        id: rid.clone(),
        person_id: cmd.person_id,
        employment_id: cmd.employment_id,
        direction_id: Some(emp.direction_id),
        in_period_month: cmd.in_period_month,
        for_period_month: cmd.for_period_month,
        for_start_date: cmd.for_start_date,
        for_end_date: cmd.for_end_date,
        component_class: cls.into(),
        component_code: code.into(),
        priority_band: if cls == "TIME_BASED" { 10 } else { 50 },
        pit_income_code: "2000".into(),
        pit_base_group: if cmd.kind == PayrollAccrualKind::NpdSelfEmployedPayout {
            "EXEMPT".into()
        } else {
            "RES_MAIN_5STEP".into()
        },
        is_retro_delta: cmd.is_retro_delta,
        retro_reason: None,
        is_superseded: false,
        displaces_entry_id: cmd.displaces_entry_id,
        worked_days_milli: wm,
        amount_minor: gross,
        is_sensitive_entry: true,
        source_import_key: None,
        source_import_digest: None,
        posted_entry_id: entry_ids.first().cloned(),
    };
    repo.mutate(PayrollRepoMutation::InsertPayRegisterRow(row), now)
        .await?;
    Ok(PostPayrollLiteReceipt {
        register_row_id: rid,
        gross_minor: gross,
        advance_minor: adv,
        remainder_minor: rem,
        entry_ids,
    })
}

/// Pure calculation endpoint (`payroll.run.calculate`).
pub fn calculate_salary_only(
    i: &SalaryProrationInput,
) -> Result<SalaryProrationResult, ProblemDetails> {
    M1PayrollLiteCalculator::calculate_salary_proration(i)
}
