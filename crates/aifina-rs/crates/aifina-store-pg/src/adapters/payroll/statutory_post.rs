//! Transactional application of the signed payroll procedures on either store.
use super::*;
use aifina_pack_ru_connector::payroll_tax::Source;
#[cfg(not(test))]
pub(super) use aifina_tax_host::CountryPackHost as Host;
#[cfg(test)]
pub(super) use native::Host;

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
    repo: &mut Writer<'_>,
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
        let PayrollRepoReceipt::Entry(id) =
            resolve(repo.mutate(PayrollRepoMutation::PostSensitiveEntry(posting), src.now)).await?
        else {
            return Err(invalid("missing statutory payroll entry"));
        };
        entries.push(id);
    }
    Ok(entries)
}

pub(in super::super) async fn settle(
    repo: &mut Writer<'_>,
    s: &Scope<'_>,
    id: &PrefixedUlid,
    date: BusinessDate,
    now: i64,
) -> Result<String> {
    let src = source(s, id, date, now);
    let policy =
        serde_json::from_value(s.policy["payrollContributions"].clone()).map_err(invalid)?;
    let credits = src.contributions(&mut repo.data(), &Host, &policy).await?;
    let entries = journal(repo, s, &src, "expense", &credits).await?;
    let result=canonicalize_jcs_string(&json!({"calculationId":id,"personId":s.emp.person_id,"forPeriodMonth":&date.to_string()[..7],
        "packSha256":src.digest,"entryIds":entries,"contributions":credits})).map_err(invalid)?;
    let hash = repo.req_hash.clone();
    repo.data().execute("INSERT INTO pay_earnings_posting(org_id,id,employment_id,direction_id,person_id,source_sha256,result_jcs)
        VALUES($1,$2,$3,$4,$5,$6,$7)",bind![s.ctx.org_id.as_str(),id.as_str(),s.emp.id.as_str(),s.emp.direction_id.as_str(),
        s.emp.person_id.as_str(),hash,result.as_str()]).await?;
    Ok(result)
}

// Only the runner boundary changes for the fast in-process writer tests.
#[cfg(test)]
mod native {
    use super::*;
    use aifina_tax::{
        adapters::dispatch::{InstallRequest, PackHost},
        domain::pack::Archive,
        ports::CountryTaxPackRunner,
    };
    use aifina_tax_host::CountryPackHost;
    use sha2::{Digest, Sha256};

    pub(in super::super) struct Host;
    impl PackHost for Host {
        type Runner = Self;
        fn archive(&self, req: &InstallRequest) -> Result<Archive> {
            CountryPackHost.archive(req)
        }
        fn validate(&self, name: &str, xsd: &str, xml: &[u8]) -> Result<()> {
            CountryPackHost.validate(name, xsd, xml)
        }
        fn component(&self, module: &[u8], digest: &str, _org: &str, _now: i64) -> Result<Self> {
            if hex::encode(Sha256::digest(module)) != digest {
                return Err(invalid("component digest mismatch"));
            }
            Ok(Self)
        }
    }
    impl CountryTaxPackRunner for Host {
        fn run_period_procedure(&mut self, code: &str, batch: &str) -> Result<String> {
            let deltas = aifina_pack_ru_connector::payroll_tax::dispatch_procedure(code, batch)
                .map_err(|e| invalid(e.detail))?;
            let wire=deltas.into_iter().map(|d|json!({"entryKind":d.entry_kind,"sign":d.sign,"baseMinor":d.base_minor.to_string(),
                "taxMinor":d.tax_minor.to_string(),"account":d.gl_account_code,"metadata":d.metadata_json})).collect::<Vec<_>>();
            canonicalize_jcs_string(&wire).map_err(invalid)
        }
        fn compile_return(
            &mut self,
            _: &str,
            _: &str,
            _: &str,
            _: &[(String, i64)],
            _: &str,
        ) -> Result<Vec<u8>> {
            Err(invalid("unexpected filing in payroll writer test"))
        }
    }
}
