//! Bank imports use the same resource-limited worker and AFSB framing as spreadsheets.
use crate::{SandboxedParserHost, WorkerRequest, extract_worker_payload};
use aifina_core::ProblemDetails;
use aifina_ports::{
    SandboxQuota,
    tabular::{
        BankFileCatalog, BankFileFormat, BankStatementParserPort, ParsedBankFile,
        ParsedStatementSection,
    },
};
use aifina_xml_xsd::{
    encoding_1c::{
        AccountImport, import_client_bank_accounts, import_client_bank_accounts_with_errors,
        parse_client_bank_1c,
    },
    iso20022_camt_pain::parse_camt_with_balances,
};

fn invalid(error: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.invalid_statement", error.to_string()).with_status(422)
}

// AFSB carries code and detail only. Restore the validation status without
// converting infrastructure failures into invalid provider files.
fn bank_problem(error: ProblemDetails) -> ProblemDetails {
    match error.code.as_str() {
        "aifina.bank.invalid_statement" | "aifina.bank.invalid_acquiring_registry" => {
            error.with_status(422)
        }
        _ => error,
    }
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
        let payload = extract_worker_payload(outcome).map_err(bank_problem)?;
        serde_json::from_value(payload).map_err(invalid)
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
            let mut days = std::collections::BTreeMap::new();
            let (imports, line_errors) = if catalog.collect_line_errors {
                import_client_bank_accounts_with_errors(&doc, &accounts).map_err(invalid)?
            } else {
                (
                    import_client_bank_accounts(&doc, &accounts).map_err(invalid)?,
                    Vec::new(),
                )
            };
            file.line_errors = line_errors;
            for (sec_idx, (section, fields)) in imports.into_iter().zip(&doc.accounts).enumerate() {
                let section_index = u32::try_from(sec_idx).unwrap_or(u32::MAX);
                match section {
                    AccountImport::Known(batch) => {
                        if fields
                            .get("Валюта")
                            .is_some_and(|c| c != accounts[&batch.account20].as_str())
                        {
                            return Err(invalid("wrong statement currency"));
                        }
                        let (opening_balance, closing_balance) = match (
                            fields.get("НачальныйОстаток"),
                            fields.get("КонечныйОстаток"),
                        ) {
                            (Some(open), Some(close)) => {
                                let money = |s: &str| {
                                    let n =
                                        aifina_xml_xsd::encoding_1c::parse_decimal_to_minor_i64(s)
                                            .map_err(invalid)?;
                                    aifina_core::Money::new(n, accounts[&batch.account20])
                                        .map(aifina_core::WireMoney::from)
                                        .map_err(invalid)
                                };
                                let pair = [money(open)?, money(close)?];
                                if batch.period.start() == batch.period.end() {
                                    days.insert(
                                        (batch.account20.clone(), batch.period.end()),
                                        pair,
                                    );
                                } else {
                                    let mut total = i128::from(pair[0].minor);
                                    for row in &batch.entries {
                                        if row.status
                                            == aifina_ports::BankStatementEntryStatus::PostedSettled
                                        {
                                            let n = i128::from(row.amount.minor);
                                            total += if row.is_credit { n } else { -n };
                                        }
                                    }
                                    if !catalog.collect_line_errors
                                        && total != i128::from(pair[1].minor)
                                    {
                                        return Err(invalid("inconsistent statement totals"));
                                    }
                                }
                                (Some(pair[0]), Some(pair[1]))
                            }
                            (None, None) => (None, None),
                            _ => return Err(invalid("incomplete daily balance")),
                        };
                        file.sections.push(ParsedStatementSection {
                            section_index,
                            account20: batch.account20.clone(),
                            unknown_account: false,
                            period_start: Some(batch.period.start()),
                            period_end: Some(batch.period.end()),
                            entry_count: u32::try_from(batch.entries.len()).unwrap_or(u32::MAX),
                            opening_balance,
                            closing_balance,
                        });
                        file.batches.push(batch);
                    }
                    AccountImport::UnknownAccountProposal(number) => {
                        if catalog.accounts.contains_key(&number) {
                            return Err(invalid("unsupported client-bank account exponent"));
                        }
                        file.sections.push(ParsedStatementSection {
                            section_index,
                            account20: number.clone(),
                            unknown_account: true,
                            period_start: None,
                            period_end: None,
                            entry_count: 0,
                            opening_balance: None,
                            closing_balance: None,
                        });
                        file.unknown_accounts.push(number)
                    }
                }
            }
            for ((number, day), pair) in &days {
                if let Ok(next) = day.checked_add_days(1)
                    && let Some([open, _]) = days.get(&(number.clone(), next))
                    && pair[1] != *open
                {
                    return Err(invalid("discontinuous daily balances"));
                }
                file.daily_balances.insert(format!("{number}:{day}"), *pair);
            }
        }
        BankFileFormat::Camt => {
            for (sec_idx, statement) in parse_camt_with_balances(bytes, catalog.period, |ccy| {
                catalog
                    .accounts
                    .values()
                    .find(|(code, _)| *code == ccy)
                    .map(|(_, exp)| *exp)
            })
            .map_err(invalid)?
            .into_iter()
            .enumerate()
            {
                let section_index = u32::try_from(sec_idx).unwrap_or(u32::MAX);
                let batch = statement.batch;
                if let Some((currency, _)) = catalog.accounts.get(&batch.account20) {
                    if statement.currency.is_some_and(|c| c != *currency) {
                        return Err(invalid("wrong statement currency"));
                    }
                    let mut first_open = None;
                    let mut last_close = None;
                    for (day, pair) in statement.daily_balances {
                        if first_open.is_none() {
                            first_open = Some(pair[0]);
                        }
                        last_close = Some(pair[1]);
                        file.daily_balances
                            .insert(format!("{}:{day}", batch.account20), pair);
                    }
                    file.sections.push(ParsedStatementSection {
                        section_index,
                        account20: batch.account20.clone(),
                        unknown_account: false,
                        period_start: Some(batch.period.start()),
                        period_end: Some(batch.period.end()),
                        entry_count: u32::try_from(batch.entries.len()).unwrap_or(u32::MAX),
                        opening_balance: first_open,
                        closing_balance: last_close,
                    });
                    file.batches.push(batch);
                } else {
                    file.sections.push(ParsedStatementSection {
                        section_index,
                        account20: batch.account20.clone(),
                        unknown_account: true,
                        period_start: None,
                        period_end: None,
                        entry_count: 0,
                        opening_balance: None,
                        closing_balance: None,
                    });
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
        let payload = extract_worker_payload(outcome).map_err(bank_problem)?;
        serde_json::from_value(payload).map_err(invalid)
    }
}
