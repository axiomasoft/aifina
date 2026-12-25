//! Streaming `1CClientBankExchange 1.03` parser and account normalizer (`ADR-038`).

use super::*;

/// Parses a `1CClientBankExchange 1.03` text file into structured header and document sections.
pub fn parse_client_bank_1c(raw: &[u8]) -> Result<ClientBankExchangeDoc, XmlXsdError> {
    let decoded = decode_client_bank_1c(raw)?;
    let mut header_fields = BTreeMap::new();
    let mut documents = Vec::new();
    let mut current_doc: Option<ClientBankDocument> = None;
    let mut accounts = Vec::new();
    let mut account = None;
    let mut saw_magic = false;

    for raw_line in decoded.decoded_utf8.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "1CClientBankExchange" {
            saw_magic = true;
            continue;
        }
        if line == "КонецФайла" {
            break;
        }
        if line == "СекцияРасчСчет" {
            if account.is_some() || current_doc.is_some() {
                return Err(invalid("nested account section"));
            }
            account = Some(BTreeMap::new());
            continue;
        }
        if line == "КонецРасчСчет" {
            accounts.push(
                account
                    .take()
                    .ok_or_else(|| invalid("unmatched account section"))?,
            );
            continue;
        }
        if line == "КонецДокумента" {
            if let Some(doc) = current_doc.take() {
                documents.push(doc);
            }
            continue;
        }

        if let Some((key, value)) = line.split_once('=') {
            let k = key.trim();
            let v = value.trim();
            if k == "СекцияДокумент" {
                if account.is_some() {
                    return Err(invalid("unterminated account section"));
                }
                if let Some(prev) = current_doc.take() {
                    documents.push(prev);
                }
                current_doc = Some(ClientBankDocument {
                    doc_type: v.to_owned(),
                    number: None,
                    date: None,
                    amount_minor: None,
                    fields: BTreeMap::new(),
                });
                continue;
            }

            if let Some(doc) = current_doc.as_mut() {
                match k {
                    "Номер" => doc.number = Some(v.to_owned()),
                    "Дата" => doc.date = Some(v.to_owned()),
                    "Сумма" => {
                        doc.amount_minor = Some(parse_decimal_to_minor_i64(v)?);
                    }
                    _ => {}
                }
                doc.fields.insert(k.to_owned(), v.to_owned());
            } else if let Some(fields) = &mut account {
                if fields.insert(k.to_owned(), v.to_owned()).is_some() {
                    return Err(invalid("duplicate account field"));
                }
            } else {
                header_fields.insert(k.to_owned(), v.to_owned());
            }
        }
    }

    if account.is_some() {
        return Err(invalid("unterminated account section"));
    }
    if !saw_magic {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "missing '1CClientBankExchange' header line".to_owned(),
        ));
    }

    if let Some(doc) = current_doc.take() {
        documents.push(doc);
    }

    let declared_encoding = header_fields.get("Кодировка").cloned();
    if declared_encoding
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case("utf-8") || d.eq_ignore_ascii_case("utf8"))
        && !matches!(
            decoded.encoding,
            DetectedEncoding::Utf8 | DetectedEncoding::Utf8Bom
        )
    {
        return Err(invalid(
            "declared UTF-8 encoding does not match payload bytes",
        ));
    }

    Ok(ClientBankExchangeDoc {
        encoding: decoded.encoding,
        format_version: header_fields.get("ВерсияФормата").cloned(),
        declared_encoding,
        sender: header_fields.get("Отправитель").cloned(),
        receiver: header_fields.get("Получатель").cloned(),
        header_fields,
        accounts,
        documents,
    })
}

/// Parses an exact decimal string (e.g. `"12345.67"` or `"12345,67"`) into signed `i64` minor units
/// using `rust_decimal` (zero floating-point arithmetic).
pub fn parse_decimal_to_minor_i64(raw: &str) -> Result<i64, XmlXsdError> {
    let normalized = raw.trim().replace(',', ".");
    let dec = Decimal::from_str_exact(&normalized).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid decimal amount '{raw}': {err}"))
    })?;
    let scaled = dec
        .checked_mul(Decimal::from(100))
        .ok_or_else(|| XmlXsdError::XmlMalformedOrEncoding(format!("amount overflow: '{raw}'")))?;
    if !scaled.fract().is_zero() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "amount '{raw}' has more than 2 fractional digits"
        )));
    }
    i64::try_from(scaled).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("amount '{raw}' out of i64 range: {err}"))
    })
}

use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};

/// Outcome for one account section. Unknown accounts require explicit onboarding.
#[derive(Debug, PartialEq, Eq)]
pub enum AccountImport {
    /// Normalized entries for a recognized account.
    Known(RawBankStatementBatch),
    /// Bank-supplied account number proposed for review.
    UnknownAccountProposal(String),
}

fn invalid(reason: impl ToString) -> XmlXsdError {
    XmlXsdError::XmlMalformedOrEncoding(reason.to_string())
}

fn date(raw: &str) -> Result<BusinessDate, XmlXsdError> {
    let mut parts = raw.split('.');
    let (Some(d), Some(m), Some(y), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid("invalid statement date"));
    };
    BusinessDate::parse(&format!("{y}-{m}-{d}")).map_err(invalid)
}

/// Resolves known two-decimal accounts without creating accounts or booking entries.
/// The original document fields retain all budget details for pack-specific rules.
pub fn import_client_bank_accounts(
    doc: &ClientBankExchangeDoc,
    known: &BTreeMap<String, CurrencyCode>,
) -> Result<Vec<AccountImport>, XmlXsdError> {
    let (imports, _) = import_client_bank_accounts_inner(doc, known, false)?;
    Ok(imports)
}

/// Preview variant isolating per-document validation failures (e.g. invalid booking date)
/// while preserving valid rows and unknown accounts from the same container.
pub fn import_client_bank_accounts_with_errors(
    doc: &ClientBankExchangeDoc,
    known: &BTreeMap<String, CurrencyCode>,
) -> Result<
    (
        Vec<AccountImport>,
        Vec<aifina_ports::tabular::ParsedStatementLineError>,
    ),
    XmlXsdError,
> {
    import_client_bank_accounts_inner(doc, known, true)
}

fn import_client_bank_accounts_inner(
    doc: &ClientBankExchangeDoc,
    known: &BTreeMap<String, CurrencyCode>,
    collect_line_errors: bool,
) -> Result<
    (
        Vec<AccountImport>,
        Vec<aifina_ports::tabular::ParsedStatementLineError>,
    ),
    XmlXsdError,
> {
    use aifina_ports::tabular::ParsedStatementLineError;
    // Index disjoint account intervals once. Each document can contribute one
    // movement per side, even when the file contains many daily sections.
    let mut intervals = BTreeMap::<_, BTreeMap<BusinessDate, (BusinessDate, usize)>>::new();
    let mut imports = Vec::with_capacity(doc.accounts.len());
    let mut line_errors = Vec::new();
    for section in &doc.accounts {
        let field = |key| {
            section
                .get(key)
                .ok_or_else(|| invalid(format!("missing {key}")))
        };
        let number = field("РасчСчет")?;
        if number.trim().is_empty() {
            return Err(invalid("empty account"));
        }
        if !known.contains_key(number) {
            imports.push(AccountImport::UnknownAccountProposal(number.clone()));
            continue;
        }
        let period = DateRange::new(date(field("ДатаНачала")?)?, date(field("ДатаКонца")?)?)
            .map_err(invalid)?;
        let ranges = intervals.entry(number.as_str()).or_default();
        if ranges
            .range(..=period.end())
            .next_back()
            .is_some_and(|(_, (end, _))| *end >= period.start())
        {
            return Err(invalid("overlapping account sections"));
        }
        ranges.insert(period.start(), (period.end(), imports.len()));
        imports.push(AccountImport::Known(RawBankStatementBatch {
            account20: number.clone(),
            period,
            entries: Vec::new(),
        }));
    }
    for (doc_idx, row) in doc.documents.iter().enumerate() {
        let document_index = u32::try_from(doc_idx).unwrap_or(u32::MAX);
        let value = |key| row.fields.get(key).map_or("", String::as_str);
        let payer = value("ПлательщикСчет");
        let recipient = value("ПолучательСчет");
        for (number, credit) in [(payer, false), (recipient, true)] {
            let Some(ranges) = intervals.get(number) else {
                continue;
            };
            if payer == recipient {
                if collect_line_errors {
                    line_errors.push(ParsedStatementLineError {
                        document_index,
                        account20: Some(number.to_owned()),
                        field: "ПолучательСчет".to_owned(),
                        code: "ambiguous_same_account_transfer".to_owned(),
                        detail: "payer and recipient account are identical".to_owned(),
                    });
                    continue;
                }
                return Err(invalid("ambiguous same-account transfer"));
            }
            let booked_field = if credit {
                "ДатаПоступило"
            } else {
                "ДатаСписано"
            };
            let booked = value(booked_field);
            let booking_date_res = match (booked, row.date.as_deref()) {
                ("", None | Some("")) if ranges.len() == 1 => ranges
                    .values()
                    .next()
                    .map(|&(end, _)| end)
                    .ok_or_else(|| invalid("missing account interval")),
                ("", None | Some("")) => Err(invalid("ambiguous undated hold")),
                ("", Some(day)) => date(day),
                (day, _) => date(day),
            };
            let booking_date = match booking_date_res {
                Ok(d) => d,
                Err(err) if collect_line_errors => {
                    line_errors.push(ParsedStatementLineError {
                        document_index,
                        account20: Some(number.to_owned()),
                        field: if booked.is_empty() {
                            "Дата"
                        } else {
                            booked_field
                        }
                        .to_owned(),
                        code: "invalid_booking_date".to_owned(),
                        detail: err.to_string(),
                    });
                    continue;
                }
                Err(err) => return Err(err),
            };
            let Some((_, &(_, index))) = ranges
                .range(..=booking_date)
                .next_back()
                .filter(|(_, (end, _))| *end >= booking_date)
            else {
                if collect_line_errors {
                    line_errors.push(ParsedStatementLineError {
                        document_index,
                        account20: Some(number.to_owned()),
                        field: booked_field.to_owned(),
                        code: "booking_outside_account_sections".to_owned(),
                        detail: format!("booking date {booking_date} outside account sections"),
                    });
                    continue;
                }
                return Err(invalid("booking outside account sections"));
            };
            let AccountImport::Known(batch) = &mut imports[index] else {
                return Err(invalid("unknown account interval"));
            };
            let currency = known[number];
            let Some(minor) = row.amount_minor.filter(|n| *n >= 0) else {
                if collect_line_errors {
                    line_errors.push(ParsedStatementLineError {
                        document_index,
                        account20: Some(number.to_owned()),
                        field: "Сумма".to_owned(),
                        code: "invalid_amount".to_owned(),
                        detail: "missing or negative amount".to_owned(),
                    });
                    continue;
                }
                return Err(invalid("missing or negative amount"));
            };
            batch.entries.push(RawBankStatementEntry {
                external_entry_id: row.number.clone().unwrap_or_default(),
                provider_tx_id_mutable: true,
                rrn: None,
                sbp_trx_id: None,
                settled_rail: None,
                status: if booked.is_empty() {
                    BankStatementEntryStatus::PendingHold
                } else {
                    BankStatementEntryStatus::PostedSettled
                },
                booking_date,
                amount: Money::new(minor, currency).map_err(invalid)?,
                is_credit: credit,
                counterparty_name: value(if credit {
                    "Плательщик"
                } else {
                    "Получатель"
                })
                .to_owned(),
                counterparty_inn: value(if credit {
                    "ПлательщикИНН"
                } else {
                    "ПолучательИНН"
                })
                .to_owned(),
                purpose: value("НазначениеПлатежа").to_owned(),
                occurrence_seq: 0,
            });
        }
    }
    Ok((imports, line_errors))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn client_bank_extracts_credit_and_debit_counterparties_and_retains_checks() -> TestResult {
        let mut utf8_bom = UTF8_BOM.to_vec();
        utf8_bom.extend_from_slice(
            concat!(
                "1CClientBankExchange\nВерсияФормата=1.03\nКодировка=Windows\n",
                "СекцияРасчСчет\nРасчСчет=40702000000000000001\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\n",
                "СекцияРасчСчет\nРасчСчет=40702000000000000099\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\n",
                "СекцияДокумент=Поручение\nНомер=001\nДата=14.04.2026\nДатаПоступило=14.04.2026\n",
                "Сумма=100,50\nПлательщик=ООО Покупатель\nПлательщикИНН=007707083893\nПлательщикСчет=40702999999999999999\n",
                "Получатель=ООО Наша\nПолучательИНН=7700000001\nПолучательСчет=40702000000000000001\n",
                "НазначениеПлатежа=Оплата по счету 1\nКонецДокумента\n",
                "СекцияДокумент=Поручение\nНомер=002\nДата=14.04.2026\nДатаСписано=14.04.2026\n",
                "Сумма=25.00\nПлательщик=ООО Наша\nПлательщикИНН=7700000001\nПлательщикСчет=40702000000000000001\n",
                "Получатель=ИП Поставщик\nПолучательИНН=012345678901\nПолучательСчет=40702888888888888888\n",
                "НазначениеПлатежа=Аванс\nКонецДокумента\nКонецФайла\n",
            )
            .as_bytes(),
        );
        let doc = parse_client_bank_1c(&utf8_bom)?;
        assert_eq!(doc.encoding, DetectedEncoding::Utf8Bom);
        assert_eq!(doc.declared_encoding.as_deref(), Some("Windows"));
        let known = BTreeMap::from([("40702000000000000001".to_owned(), CurrencyCode::RUB)]);
        let accounts = import_client_bank_accounts(&doc, &known)?;
        let [
            AccountImport::Known(batch),
            AccountImport::UnknownAccountProposal(unknown),
        ] = accounts.as_slice()
        else {
            return Err("expected known + unknown".into());
        };
        assert_eq!(unknown, "40702000000000000099");
        assert_eq!(batch.entries.len(), 2);
        assert_eq!(batch.entries[0].counterparty_name, "ООО Покупатель");
        assert_eq!(batch.entries[0].counterparty_inn, "007707083893");
        assert!(batch.entries[0].is_credit);
        assert_eq!(batch.entries[1].counterparty_name, "ИП Поставщик");
        assert_eq!(batch.entries[1].counterparty_inn, "012345678901");
        assert!(!batch.entries[1].is_credit);
        Ok(())
    }

    #[test]
    fn client_bank_rejects_malformed_account_date_and_amount_cases() -> TestResult {
        assert_eq!(parse_decimal_to_minor_i64(" 123,45 ")?, 12_345);
        for bad_amt in ["", "12.345", "abc", "99999999999999999999.00"] {
            assert!(parse_decimal_to_minor_i64(bad_amt).is_err());
        }

        for bad_structure in [
            "ВерсияФормата=1.03\nКонецФайла",
            "1CClientBankExchange\nСекцияРасчСчет\nСекцияРасчСчет\nКонецРасчСчет",
            "1CClientBankExchange\nКонецРасчСчет",
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=001\nКонецФайла",
        ] {
            assert!(parse_client_bank_1c(bad_structure.as_bytes()).is_err());
        }

        // Declared UTF-8 with whitespace around '=' or past the 4 KiB scan window on CP1251 bytes.
        let spaced_declared_utf8 = concat!(
            "1CClientBankExchange\nКодировка =UTF-8\nСекцияРасчСчет\n",
            "РасчСчет=001\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nКонецФайла\n",
        );
        let (spaced_cp1251, _, _) = WINDOWS_1251.encode(spaced_declared_utf8);
        assert!(matches!(
            parse_client_bank_1c(&spaced_cp1251),
            Err(XmlXsdError::XmlMalformedOrEncoding(_))
        ));
        let padded_header = format!(
            "1CClientBankExchange\nОтправитель={}\nКодировка = UTF-8\nСекцияРасчСчет\nРасчСчет=001\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nКонецФайла\n",
            "А".repeat(4200)
        );
        let (padded_cp1251, _, _) = WINDOWS_1251.encode(&padded_header);
        assert!(matches!(
            parse_client_bank_1c(&padded_cp1251),
            Err(XmlXsdError::XmlMalformedOrEncoding(_))
        ));

        let known = BTreeMap::from([("001".to_owned(), CurrencyCode::RUB)]);
        let bad_imports = [
            // Missing / empty account or missing / reversed / invalid dates
            "1CClientBankExchange\nСекцияРасчСчет\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nКонецФайла",
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nКонецФайла",
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=001\nДатаНачала=32.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nКонецФайла",
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=001\nДатаНачала=15.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nКонецФайла",
            // Same-account transfer, negative amount, Money ceiling overflow, bad booking date
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=001\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nСекцияДокумент=П\nПлательщикСчет=001\nПолучательСчет=001\nСумма=1.00\nКонецДокумента\nКонецФайла",
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=001\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nСекцияДокумент=П\nПлательщикСчет=001\nСумма=-1.00\nКонецДокумента\nКонецФайла",
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=001\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nСекцияДокумент=П\nПлательщикСчет=001\nСумма=10000000000000.00\nКонецДокумента\nКонецФайла",
            "1CClientBankExchange\nСекцияРасчСчет\nРасчСчет=001\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nКонецРасчСчет\nСекцияДокумент=П\nПлательщикСчет=001\nДатаСписано=2026-04-14\nСумма=1.00\nКонецДокумента\nКонецФайла",
        ];
        for raw in bad_imports {
            let doc = parse_client_bank_1c(raw.as_bytes())?;
            assert!(
                import_client_bank_accounts(&doc, &known).is_err(),
                "expected failure for {raw}"
            );
        }
        Ok(())
    }
}
