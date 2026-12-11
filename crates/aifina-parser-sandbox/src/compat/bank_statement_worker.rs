//! Bank imports use the same resource-limited worker and AFSB framing as spreadsheets.
use crate::{SandboxedParserHost, WorkerRequest, extract_worker_payload};
use aifina_core::ProblemDetails;
use aifina_ports::{
    SandboxQuota,
    tabular::{BankFileCatalog, BankFileFormat, BankStatementParserPort, ParsedBankFile},
};
use aifina_xml_xsd::{
    encoding_1c::{AccountImport, import_client_bank_accounts, parse_client_bank_1c},
    iso20022_camt_pain::parse_camt,
};

fn invalid(error: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.invalid_statement", error.to_string()).with_status(422)
}

impl BankStatementParserPort for SandboxedParserHost {
    fn parse_statement(
        &self,
        catalog: &BankFileCatalog,
        bytes: &[u8],
    ) -> Result<ParsedBankFile, ProblemDetails> {
        let request = WorkerRequest::ParseBankStatement {
            catalog: catalog.clone(),
        };
        let outcome = self.execute_raw(&SandboxQuota::default_spreadsheet(), &request, bytes)?;
        serde_json::from_value(extract_worker_payload(outcome)?).map_err(invalid)
    }
}

pub(super) fn parse(
    catalog: &BankFileCatalog,
    bytes: &[u8],
) -> Result<ParsedBankFile, ProblemDetails> {
    let mut file = ParsedBankFile::default();
    match catalog.format {
        BankFileFormat::ClientBank => {
            let accounts = catalog
                .accounts
                .iter()
                .filter(|(_, (_, exp))| *exp == 2)
                .map(|(k, (ccy, _))| (k.clone(), *ccy))
                .collect();
            let doc = parse_client_bank_1c(bytes).map_err(invalid)?;
            for (section, fields) in import_client_bank_accounts(&doc, &accounts)
                .map_err(invalid)?
                .into_iter()
                .zip(&doc.accounts)
            {
                match section {
                    AccountImport::Known(batch) => {
                        if batch.period.start() == batch.period.end() {
                            match (
                                fields.get("НачальныйОстаток"),
                                fields.get("КонечныйОстаток"),
                            ) {
                                (Some(open), Some(close)) => {
                                    let money = |s: &str| {
                                        aifina_xml_xsd::encoding_1c::parse_decimal_to_minor_i64(s)
                                            .map(|n| {
                                                aifina_core::WireMoney::new(
                                                    n,
                                                    accounts[&batch.account20],
                                                )
                                            })
                                            .map_err(invalid)
                                    };
                                    let key = format!("{}:{}", batch.account20, batch.period.end());
                                    if file
                                        .daily_balances
                                        .insert(key, [money(open)?, money(close)?])
                                        .is_some()
                                    {
                                        return Err(invalid("duplicate daily balance"));
                                    }
                                }
                                (None, None) => (),
                                _ => return Err(invalid("incomplete daily balance")),
                            }
                        }
                        file.batches.push(batch);
                    }
                    AccountImport::UnknownAccountProposal(number) => {
                        file.unknown_accounts.push(number)
                    }
                }
            }
        }
        BankFileFormat::Camt => {
            for batch in parse_camt(bytes, catalog.period, |ccy| {
                catalog
                    .accounts
                    .values()
                    .find(|(code, _)| *code == ccy)
                    .map(|(_, exp)| *exp)
            })
            .map_err(invalid)?
            {
                if catalog.accounts.contains_key(&batch.account20) {
                    file.batches.push(batch);
                } else {
                    file.unknown_accounts.push(batch.account20);
                }
            }
        }
    }
    if file.batches.iter().any(|batch| {
        batch.period.start() < catalog.period.start() || batch.period.end() > catalog.period.end()
    }) || (file.batches.is_empty() && file.unknown_accounts.is_empty())
    {
        return Err(invalid(
            "missing account section or statement outside requested period",
        ));
    }
    Ok(file)
}

impl aifina_ports::tabular::AcquiringRegistryParserPort for SandboxedParserHost {
    fn parse_acquiring(
        &self,
        format: aifina_ports::tabular::AcquiringFormat,
        bytes: &[u8],
    ) -> Result<aifina_ports::tabular::ParsedAcquiringRegistry, ProblemDetails> {
        let quota = SandboxQuota::default_spreadsheet();
        let request = WorkerRequest::ParseAcquiring {
            format,
            quota: quota.clone(),
        };
        let outcome = self.execute_raw(&quota, &request, bytes)?;
        serde_json::from_value(extract_worker_payload(outcome)?).map_err(invalid)
    }
}
