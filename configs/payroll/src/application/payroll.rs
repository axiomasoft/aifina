//! M1 Payroll Lite run (`payroll.run.post`), FNS NPD receipt storage, and pure salary proration.

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails,
    TenantCtx,
};
use serde::{Deserialize, Serialize};

use crate::application::egress_verify::{ConfirmNpdReceiptReceipt, verify_npd_attestation_hmac};
use crate::application::gen_hr_id;
use crate::application::hr::HrVaultKeys;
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
    PayrollRepoReceipt, SensitivePayrollPosting, VerifiedNpdReceiptRecord,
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

/// Command `payroll.run.post` (L0 `Money` wire; NPD payouts reference stored confirmation ID).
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
    /// Flat gross amount for bonus/GPH/NPD (`Money` wire).
    #[serde(default)]
    pub flat_gross: Option<Money>,
    /// Optional PIT withholding (`70.01 -> 68.01`, `Money` wire).
    #[serde(default)]
    pub pit_withheld: Option<Money>,
    /// Optional social contributions (`cost -> 69.09`, `Money` wire).
    #[serde(default)]
    pub contrib: Option<Money>,
    /// Retro delta flag (must be `false` in M1 Lite).
    #[serde(default)]
    pub is_retro_delta: bool,
    /// Displaced entry ID (must be `None` in M1 Lite).
    #[serde(default)]
    pub displaces_entry_id: Option<PrefixedUlid>,
    /// Stored server-verified NPD confirmation ID obtained via `payroll.npd.confirm_receipt`.
    #[serde(default)]
    pub npd_confirmation_id: Option<PrefixedUlid>,
    /// Optional article hot slot.
    #[serde(default)]
    pub article_id: Option<PrefixedUlid>,
    /// Optional counterparty hot slot (required when settling NPD/GPH on `76.09`).
    #[serde(default)]
    pub party_id: Option<PartyId>,
    /// Optional contract hot slot (required when settling NPD/GPH on `76.09`).
    #[serde(default)]
    pub contract_id: Option<PrefixedUlid>,
}

/// Receipt returned by `payroll.run.post` (strict L0 `Money` wire objects).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostPayrollLiteReceipt {
    /// Inserted `pay_calc_register.id`.
    pub register_row_id: PrefixedUlid,
    /// Gross payout amount.
    pub gross: Money,
    /// First-half advance amount.
    pub advance: Money,
    /// Remainder before withholding.
    pub remainder: Money,
    /// Sealed sensitive GL entry IDs.
    pub entry_ids: Vec<JournalEntryId>,
}

fn check_money_currency(
    opt: Option<Money>,
    expected: CurrencyCode,
    field: &str,
) -> Result<i64, ProblemDetails> {
    let Some(m) = opt else {
        return Ok(0);
    };
    if m.currency != expected {
        return Err(payroll_err(
            "aifina.payroll.currency_mismatch",
            format!("{field} currency `{}` != `{expected}`", m.currency),
            422,
        ));
    }
    if m.minor < 0 {
        return Err(payroll_err(
            "aifina.payroll.invalid_amount",
            format!("{field} cannot be negative"),
            422,
        ));
    }
    Ok(m.minor)
}

/// Persists an `EgressPort`-verified NPD receipt confirmation after re-checking host attestation
/// and verifying the FNS payee INN matches the stored `hr_person.inn_blind_idx`.
pub async fn store_verified_npd_receipt<R: PayrollRepo>(
    repo: &mut R,
    ctx: &TenantCtx,
    keys: &HrVaultKeys,
    rec: VerifiedNpdReceiptRecord,
    now: i64,
) -> Result<ConfirmNpdReceiptReceipt, ProblemDetails> {
    verify_npd_attestation_hmac(keys, &ctx.org_id, &rec)?;
    let person = match repo
        .query(PayrollRepoQuery::LoadPerson(rec.person_id.clone()))
        .await?
    {
        PayrollRepoAnswer::Person(Some(p)) => p,
        _ => {
            return Err(payroll_err(
                "aifina.payroll.person_not_found",
                "unknown person for NPD receipt confirmation",
                404,
            ));
        }
    };
    if person.inn_blind_idx.as_deref() != Some(rec.payee_inn_blind_idx.as_str()) {
        return Err(payroll_err(
            "aifina.payroll.npd_receipt_invalid",
            "ERR_NPD_RECEIPT_INVALID: FNS receipt payee INN does not match stored hr_person INN",
            422,
        ));
    }
    let out = ConfirmNpdReceiptReceipt {
        confirmation_id: rec.id.clone(),
        receipt_uuid: rec.receipt_uuid.clone(),
        issued_on: rec.issued_on,
        amount: Money::new(rec.amount_minor, rec.currency)
            .map_err(|e| payroll_err("aifina.payroll.overflow", e.to_string(), 422))?,
        status: rec.status.clone(),
    };
    repo.mutate(PayrollRepoMutation::StoreVerifiedNpdReceipt(rec), now)
        .await?;
    Ok(out)
}

/// Executes `payroll.run.post`.
pub async fn post_payroll_lite<R: PayrollRepo>(
    repo: &mut R,
    ctx: &TenantCtx,
    keys: &HrVaultKeys,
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
    let pit_minor = check_money_currency(cmd.pit_withheld, cmd.currency, "pitWithheld")?;
    let contrib_minor = check_money_currency(cmd.contrib, cmd.currency, "contrib")?;
    let mut consumed_npd_id: Option<PrefixedUlid> = None;

    let (gross, adv, rem, cls, code, wm, cr_acc) = match cmd.kind {
        PayrollAccrualKind::SalaryProrated => {
            let s = cmd.salary_input.ok_or_else(|| {
                payroll_err("aifina.payroll.missing_salary_input", "salaryInput", 422)
            })?;
            if s.monthly_salary.currency != cmd.currency {
                return Err(payroll_err(
                    "aifina.payroll.currency_mismatch",
                    "salaryInput currency mismatch",
                    422,
                ));
            }
            let r = M1PayrollLiteCalculator::calculate_salary_proration(&s)?;
            (
                r.monthly_gross.minor,
                r.advance_first_half.minor,
                r.remainder_before_withholding.minor,
                "TIME_BASED",
                "SALARY",
                s.worked_units_total * 1000,
                "70.01",
            )
        }
        PayrollAccrualKind::OneTimeBonus | PayrollAccrualKind::GphServiceFee => {
            let g = check_money_currency(cmd.flat_gross, cmd.currency, "flatGross")?;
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
            let g = check_money_currency(cmd.flat_gross, cmd.currency, "flatGross")?;
            let person = match repo
                .query(PayrollRepoQuery::LoadPerson(cmd.person_id.clone()))
                .await?
            {
                PayrollRepoAnswer::Person(Some(p)) => p,
                _ => {
                    return Err(payroll_err(
                        "aifina.payroll.person_not_found",
                        "unknown person",
                        404,
                    ));
                }
            };
            let stored_inn = person.inn_blind_idx.as_deref().ok_or_else(|| {
                payroll_err(
                    "aifina.payroll.npd_receipt_invalid",
                    "stored hr_person lacks INN blind index for NPD verification",
                    422,
                )
            })?;
            let emps = match repo
                .query(PayrollRepoQuery::LoadPersonEmployments(
                    cmd.person_id.clone(),
                ))
                .await?
            {
                PayrollRepoAnswer::Employments(v) => v,
                _ => Vec::new(),
            };
            let conf = match cmd.npd_confirmation_id {
                Some(ref cid) => match repo
                    .query(PayrollRepoQuery::LoadVerifiedNpdReceipt(cid.clone()))
                    .await?
                {
                    PayrollRepoAnswer::VerifiedNpdReceipt(Some(rec)) => {
                        verify_npd_attestation_hmac(keys, &ctx.org_id, &rec)?;
                        Some(rec)
                    }
                    _ => None,
                },
                None => None,
            };
            NpdSelfEmployedGate::check_payout(
                &emps,
                stored_inn,
                &cmd.person_id,
                cmd.for_start_date,
                cmd.for_end_date,
                g,
                cmd.currency,
                conf.as_ref(),
            )?;
            consumed_npd_id = conf.map(|c| c.id);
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
            contrib_minor,
            "payroll contrib".into(),
        ),
        (cr_acc, "68.01", pit_minor, "payroll PIT".into()),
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
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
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
    if let Some(cid) = consumed_npd_id {
        repo.mutate(
            PayrollRepoMutation::MarkNpdReceiptConsumed(cid, rid.clone()),
            now,
        )
        .await?;
    }
    let mk_m = |v: i64| {
        Money::new(v, cmd.currency)
            .map_err(|e| payroll_err("aifina.payroll.overflow", e.to_string(), 422))
    };
    Ok(PostPayrollLiteReceipt {
        register_row_id: rid,
        gross: mk_m(gross)?,
        advance: mk_m(adv)?,
        remainder: mk_m(rem)?,
        entry_ids,
    })
}

/// Pure calculation endpoint (`payroll.run.calculate`).
pub fn calculate_salary_only(
    i: &SalaryProrationInput,
) -> Result<SalaryProrationResult, ProblemDetails> {
    M1PayrollLiteCalculator::calculate_salary_proration(i)
}
