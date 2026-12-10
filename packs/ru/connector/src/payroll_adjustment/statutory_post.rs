//! Transactional application of the signed payroll procedures on either store.
use super::{AdjustmentTransaction, Result, Scope, field, invalid};
use crate::payroll_tax::Source;
use aifina_core::{BusinessDate, Money, PrefixedUlid, canonicalize_jcs_string};
use aifina_ports::ports::payroll::{
    PayrollRepo, PayrollRepoMutation, PayrollRepoReceipt, SensitivePayrollPosting,
};
use aifina_tax::ports::TaxStorePort;
use serde_json::json;
use std::collections::BTreeMap;

pub(super) fn source<'a>(
    s: &'a Scope<'_>,
    id: &'a PrefixedUlid,
    date: BusinessDate,
    now: i64,
) -> Source<'a> {
    Source {
        ctx: s.ctx,
        id,
        subject: (&s.emp.person_id, &s.emp.direction_id),
        date,
        currency: s.currency,
        digest: hex::encode(s.digest),
        now,
    }
}

pub(super) async fn journal(
    repo: &mut impl AdjustmentTransaction,
    s: &Scope<'_>,
    src: &Source<'_>,
    role: &str,
    credits: &BTreeMap<String, Money>,
) -> Result<Vec<aifina_core::JournalEntryId>> {
    let mut entries = Vec::new();
    for (account, money) in credits.iter().filter(|(_, m)| m.minor != 0) {
        let contra = field(&s.policy["payrollAccounts"]["RSBU"][role], "code")?;
        let (debit, credit) = if money.minor > 0 {
            (contra, account.as_str())
        } else {
            (account.as_str(), contra)
        };
        let posting = SensitivePayrollPosting {
            occurred_on: src.date,
            currency: s.currency,
            debit_account_code: debit.into(),
            credit_account_code: credit.into(),
            amount_minor: money
                .minor
                .checked_abs()
                .ok_or_else(|| invalid("payroll movement overflow"))?,
            direction_id: Some(s.emp.direction_id.clone()),
            article_id: None,
            party_id: None,
            contract_id: None,
            description: format!("Statutory payroll {}", src.id),
        };
        let PayrollRepoReceipt::Entry(id) = repo
            .payroll()
            .mutate(PayrollRepoMutation::PostSensitiveEntry(posting), src.now)
            .await?
        else {
            return Err(invalid("missing statutory payroll entry"));
        };
        entries.push(id);
    }
    Ok(entries)
}

pub(super) async fn settle(
    repo: &mut impl AdjustmentTransaction,
    s: &Scope<'_>,
    id: &PrefixedUlid,
    date: BusinessDate,
    now: i64,
) -> Result<String> {
    let src = source(s, id, date, now);
    let policy =
        serde_json::from_value(s.policy["payrollContributions"].clone()).map_err(invalid)?;
    let host = repo.pack_host();
    let credits = src.contributions(&mut repo.data(), &host, &policy).await?;
    let entries = journal(repo, s, &src, "expense", &credits).await?;
    let result = canonicalize_jcs_string(&json!({
        "calculationId": id,
        "personId": s.emp.person_id,
        "forPeriodMonth": &date.to_string()[..7],
        "packSha256": src.digest,
        "entryIds": entries,
        "contributions": credits,
    }))
    .map_err(invalid)?;
    let hash = repo.request_hash().to_owned();
    repo.data()
        .execute(
            "INSERT INTO pay_earnings_posting(org_id,id,employment_id,direction_id,person_id,source_sha256,result_jcs)
             VALUES($1,$2,$3,$4,$5,$6,$7)",
            bind![
                s.ctx.org_id.as_str(),
                id.as_str(),
                s.emp.id.as_str(),
                s.emp.direction_id.as_str(),
                s.emp.person_id.as_str(),
                hash,
                result.as_str()
            ],
        )
        .await?;
    Ok(result)
}
