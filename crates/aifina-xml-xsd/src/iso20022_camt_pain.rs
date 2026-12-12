//! ISO 20022 bank statement/notification import and unsigned credit transfer export.

mod party;

use crate::{XmlXsdError, libxml2_ffi::precheck_xml_safety};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money, PaymentId};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use quick_xml::{events::Event, name::ResolveResult, reader::NsReader};
use serde::Deserialize;

fn invalid(reason: impl ToString) -> XmlXsdError {
    XmlXsdError::XmlMalformedOrEncoding(reason.to_string())
}

#[derive(Deserialize)]
enum Report {
    #[serde(rename = "BkToCstmrStmt")]
    Statement {
        #[serde(rename = "Stmt")]
        accounts: Vec<Account>,
    },
    #[serde(rename = "BkToCstmrDbtCdtNtfctn")]
    Notification {
        #[serde(rename = "Ntfctn")]
        accounts: Vec<Account>,
    },
}
#[derive(Deserialize)]
struct Document {
    #[serde(rename = "$value")]
    report: Report,
}
#[derive(Deserialize)]
struct Account {
    #[serde(rename = "Acct")]
    account: AccountId,
    #[serde(rename = "Ntry", default)]
    entries: Vec<Entry>,
}
#[derive(Deserialize)]
struct Choice<T> {
    #[serde(rename = "$value")]
    value: T,
}
#[derive(Deserialize)]
struct AccountId {
    #[serde(rename = "Id")]
    id: Choice<IdChoice>,
}
#[derive(Deserialize)]
enum IdChoice {
    #[serde(rename = "IBAN")]
    Iban(String),
    Othr {
        #[serde(rename = "Id")]
        id: String,
    },
}
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "NtryRef")]
    reference: Option<String>,
    #[serde(rename = "AcctSvcrRef")]
    servicer: Option<String>,
    #[serde(rename = "Amt")]
    amount: Amount,
    #[serde(rename = "CdtDbtInd")]
    direction: Direction,
    #[serde(rename = "Sts")]
    status: Status,
    #[serde(rename = "BookgDt")]
    date: Choice<Booking>,
    #[serde(rename = "AddtlNtryInf", default)]
    purpose: String,
    #[serde(rename = "NtryDtls", default)]
    details: Vec<Details>,
}
#[derive(Deserialize)]
struct Details {
    #[serde(rename = "TxDtls", default)]
    transactions: Vec<Transaction>,
}
#[derive(Deserialize)]
struct Transaction {
    #[serde(rename = "RltdPties")]
    parties: Option<party::RelatedParties>,
    #[serde(rename = "RmtInf")]
    remittance: Option<Remittance>,
}
#[derive(Deserialize)]
struct Remittance {
    #[serde(rename = "Ustrd", default)]
    lines: Vec<String>,
}
#[derive(Deserialize)]
enum Direction {
    #[serde(rename = "CRDT")]
    Credit,
    #[serde(rename = "DBIT")]
    Debit,
}
#[derive(Deserialize)]
struct Status {
    #[serde(rename = "Cd", alias = "$text")]
    code: String,
}
#[derive(Deserialize)]
enum Booking {
    Dt(BusinessDate),
    DtTm(String),
}
#[derive(Deserialize)]
struct Amount {
    #[serde(rename = "@Ccy")]
    currency: CurrencyCode,
    #[serde(rename = "$text")]
    value: String,
}

fn factor(exponent: u8) -> Result<i64, XmlXsdError> {
    if exponent > 4 {
        return Err(invalid("invalid currency exponent"));
    }
    Ok(10_i64.pow(u32::from(exponent)))
}

impl Entry {
    fn normalize(
        self,
        exponent: impl Fn(CurrencyCode) -> Option<u8>,
    ) -> Result<RawBankStatementEntry, XmlXsdError> {
        let is_credit = matches!(self.direction, Direction::Credit);
        let (counterparty_name, counterparty_inn) =
            party::extract_counterparty(&self.details, is_credit, party::DEFAULT_TAX_SCHEMES)?;
        let ccy = self.amount.currency;
        let scale = factor(exponent(ccy).ok_or_else(|| invalid("unknown currency exponent"))?)?;
        let amount = rust_decimal::Decimal::from_str_exact(self.amount.value.trim())
            .map_err(invalid)?
            .checked_mul(scale.into())
            .ok_or_else(|| invalid("amount overflow"))?;
        if amount.is_sign_negative() || !amount.fract().is_zero() {
            return Err(invalid("invalid minor units"));
        }
        let status = match self.status.code.as_str() {
            "BOOK" => BankStatementEntryStatus::PostedSettled,
            "PDNG" => BankStatementEntryStatus::PendingHold,
            _ => return Err(invalid("unsupported entry status")),
        };
        let date = match self.date.value {
            Booking::Dt(date) => date,
            Booking::DtTm(raw) => {
                let (d, t) = raw
                    .split_once('T')
                    .ok_or_else(|| invalid("invalid booking datetime"))?;
                if t.is_empty()
                    || (raw.parse::<jiff::civil::DateTime>().is_err()
                        && raw.parse::<jiff::Timestamp>().is_err())
                {
                    return Err(invalid("invalid booking datetime"));
                }
                BusinessDate::parse(d).map_err(invalid)?
            }
        };
        let lines: Vec<_> = self
            .details
            .into_iter()
            .flat_map(|d| d.transactions)
            .filter_map(|t| t.remittance)
            .flat_map(|r| r.lines)
            .collect();
        let mutable = self.servicer.as_deref().is_none_or(str::is_empty);
        Ok(RawBankStatementEntry {
            external_entry_id: self
                .servicer
                .filter(|s| !s.is_empty())
                .or(self.reference)
                .unwrap_or_default(),
            provider_tx_id_mutable: mutable,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status,
            booking_date: date,
            amount: Money::new(i64::try_from(amount).map_err(invalid)?, ccy).map_err(invalid)?,
            is_credit,
            counterparty_name,
            counterparty_inn,
            purpose: if lines.is_empty() {
                self.purpose
            } else {
                lines.join(" ")
            },
            occurrence_seq: 0,
        })
    }
}

/// Imports entries by account for the requested period. Currency exponents come from the catalog.
pub fn parse_camt(
    raw: &[u8],
    period: DateRange,
    exponent: impl Fn(CurrencyCode) -> Option<u8>,
) -> Result<Vec<RawBankStatementBatch>, XmlXsdError> {
    precheck_xml_safety(raw).map_err(invalid)?;
    let mut reader = NsReader::from_reader(raw);
    let namespace = loop {
        match reader.read_resolved_event().map_err(invalid)? {
            (ResolveResult::Bound(ns), Event::Start(tag))
                if tag.local_name().as_ref() == b"Document" =>
            {
                break ns.as_ref().to_vec();
            }
            (_, Event::Decl(decl)) => {
                if let Some(enc) = decl.encoding() {
                    let enc = enc.map_err(invalid)?;
                    let enc = std::str::from_utf8(enc.as_ref()).map_err(invalid)?;
                    if !enc.eq_ignore_ascii_case("UTF-8") && !enc.eq_ignore_ascii_case("UTF8") {
                        return Err(invalid("unsupported XML encoding"));
                    }
                }
            }
            (_, Event::Comment(_) | Event::PI(_)) => (),
            (_, Event::Text(t)) if t.iter().all(u8::is_ascii_whitespace) => (),
            _ => return Err(invalid("expected ISO Document")),
        }
    };
    let doc: Document = quick_xml::de::from_reader(raw).map_err(invalid)?;
    let (accounts, prefix) = match doc.report {
        Report::Statement { accounts } => {
            (accounts, "urn:iso:std:iso:20022:tech:xsd:camt.053.001.")
        }
        Report::Notification { accounts } => {
            (accounts, "urn:iso:std:iso:20022:tech:xsd:camt.054.001.")
        }
    };
    if !namespace
        .strip_prefix(prefix.as_bytes())
        .is_some_and(|s| s.len() == 2 && s.iter().all(u8::is_ascii_digit))
    {
        return Err(invalid("unexpected camt namespace"));
    }
    accounts
        .into_iter()
        .map(|account| {
            let account20 = match account.account.id.value {
                IdChoice::Iban(id) | IdChoice::Othr { id } => id,
            };
            if account20.trim().is_empty() {
                return Err(invalid("empty account"));
            }
            let entries = account
                .entries
                .into_iter()
                .map(|e| e.normalize(&exponent))
                .collect::<Result<Vec<_>, _>>()?;
            if entries
                .iter()
                .any(|e| e.booking_date < period.start() || e.booking_date > period.end())
            {
                return Err(invalid("booking outside import period"));
            }
            Ok(RawBankStatementBatch {
                account20,
                period,
                entries,
            })
        })
        .collect()
}

/// Fields for a single unsigned customer credit transfer.
pub struct CreditTransfer<'a> {
    /// Payment ID retained as the end-to-end reconciliation reference.
    pub payment_id: &'a PaymentId,
    /// Message creation time supplied by the caller.
    pub created: jiff::Timestamp,
    /// Requested execution date.
    pub execute_on: BusinessDate,
    /// Debtor name and account identifier.
    pub debtor: (&'a str, &'a str),
    /// Creditor name and account identifier.
    pub creditor: (&'a str, &'a str),
    /// Instructed amount.
    pub amount: Money,
    /// Currency minor-unit exponent from the same catalog as the statement reader.
    pub currency_exponent: u8,
}

/// Emits a pain.001.001.09 draft document with escaped party data.
pub fn export_pain_001(tx: &CreditTransfer<'_>) -> Result<String, XmlXsdError> {
    factor(tx.currency_exponent)?;
    if tx.amount.minor <= 0 {
        return Err(invalid("credit transfer amount must be positive"));
    }
    let field = |s: &str, max: usize| {
        if s.trim().is_empty()
            || s.chars().count() > max
            || s.chars()
                .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
        {
            return Err(invalid("invalid payment party or account"));
        }
        Ok(quick_xml::escape::escape(s).into_owned())
    };
    let (dn, da) = (field(tx.debtor.0, 140)?, field(tx.debtor.1, 34)?);
    let (cn, ca) = (field(tx.creditor.0, 140)?, field(tx.creditor.1, 34)?);
    let id = tx.payment_id;
    let ccy = tx.amount.currency;
    let amount = rust_decimal::Decimal::new(tx.amount.minor, u32::from(tx.currency_exponent));
    let created = tx.created;
    let day = tx.execute_on;
    Ok(format!(
        concat!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:pain.001.001.09"><CstmrCdtTrfInitn>"#,
            "<GrpHdr><MsgId>{id}</MsgId><CreDtTm>{created}</CreDtTm><NbOfTxs>1</NbOfTxs><InitgPty><Nm>{dn}</Nm></InitgPty></GrpHdr>",
            "<PmtInf><PmtInfId>{id}</PmtInfId><PmtMtd>TRF</PmtMtd><ReqdExctnDt><Dt>{day}</Dt></ReqdExctnDt>",
            "<Dbtr><Nm>{dn}</Nm></Dbtr><DbtrAcct><Id><Othr><Id>{da}</Id></Othr></Id></DbtrAcct><DbtrAgt><FinInstnId/></DbtrAgt>",
            "<CdtTrfTxInf><PmtId><EndToEndId>{id}</EndToEndId></PmtId>",
            r#"<Amt><InstdAmt Ccy="{ccy}">{amount}</InstdAmt></Amt><Cdtr><Nm>{cn}</Nm></Cdtr>"#,
            "<CdtrAcct><Id><Othr><Id>{ca}</Id></Othr></Id></CdtrAcct></CdtTrfTxInf></PmtInf></CstmrCdtTrfInitn></Document>"
        ),
        id = id,
        created = created,
        dn = dn,
        da = da,
        day = day,
        ccy = ccy,
        amount = amount,
        cn = cn,
        ca = ca
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding_1c::{
        AccountImport, DetectedEncoding, import_client_bank_accounts, parse_client_bank_1c,
    };
    use aifina_core::canonicalize_jcs_string;
    use std::collections::BTreeMap;

    #[test]
    fn statement_smoke_parsers_1c_and_iso20022() -> Result<(), Box<dyn std::error::Error>> {
        let text = concat!(
            "1CClientBankExchange\nВерсияФормата=1.03\nКодировка=Windows\n",
            "СекцияРасчСчет\nРасчСчет=001\nДатаНачала=08.12.2026\nДатаКонца=08.12.2026\nКонецРасчСчет\n",
            "СекцияРасчСчет\nРасчСчет=002\nКонецРасчСчет\nСекцияДокумент=Поручение\nНомер=000142\n",
            "ПлательщикСчет=001\nПолучательСчет=002\nДатаСписано=\nСумма=100,00\nПоказательКБК=00123\nКонецДокумента\nКонецФайла"
        );
        let known = BTreeMap::from([("001".to_owned(), CurrencyCode::RUB)]);
        for (enc, bytes) in [
            (DetectedEncoding::Utf8, text.as_bytes().into()),
            (
                DetectedEncoding::Windows1251,
                encoding_rs::WINDOWS_1251.encode(text).0,
            ),
            (DetectedEncoding::Ibm866, encoding_rs::IBM866.encode(text).0),
        ] {
            let doc = parse_client_bank_1c(&bytes)?;
            assert_eq!(doc.encoding, enc);
            assert_eq!(doc.documents[0].fields["ПоказательКБК"], "00123");
            let accounts = import_client_bank_accounts(&doc, &known)?;
            let [
                AccountImport::Known(batch),
                AccountImport::UnknownAccountProposal(unknown),
            ] = accounts.as_slice()
            else {
                return Err("wrong accounts".into());
            };
            let entry = &batch.entries[0];
            assert_eq!(
                (entry.external_entry_id.as_str(), unknown.as_str()),
                ("000142", "002")
            );
            assert_eq!(entry.status, BankStatementEntryStatus::PendingHold);
            assert_eq!(
                canonicalize_jcs_string(&entry.amount)?,
                r#"{"currency":"RUB","minor":"10000"}"#
            );
        }

        let day = BusinessDate::parse("2026-12-08")?;
        for (msg, report, acct, sts, status) in [
            (
                "053",
                "BkToCstmrStmt",
                "Stmt",
                "BOOK",
                BankStatementEntryStatus::PostedSettled,
            ),
            (
                "054",
                "BkToCstmrDbtCdtNtfctn",
                "Ntfctn",
                "PDNG",
                BankStatementEntryStatus::PendingHold,
            ),
        ] {
            let xml = format!(
                r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.{msg}.001.08"><{report}><{acct}><Acct><Id><Othr><Id>001</Id></Othr></Id></Acct><Ntry><NtryRef>000142</NtryRef><Amt Ccy="EUR">100.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>{sts}</Cd></Sts><BookgDt><Dt>{day}</Dt></BookgDt><NtryDtls><TxDtls><RmtInf><Ustrd>A &amp; B</Ustrd></RmtInf></TxDtls></NtryDtls></Ntry></{acct}></{report}></Document>"#
            );
            let batches = parse_camt(xml.as_bytes(), DateRange::new(day, day)?, |_| Some(2))?;
            let tx = &batches[0].entries[0];
            assert_eq!(
                (tx.status, tx.amount, tx.purpose.as_str()),
                (status, Money::new(10000, CurrencyCode::EUR)?, "A & B")
            );
        }
        let id = PaymentId::from_parts(1, 2, 3);
        let draft = export_pain_001(&CreditTransfer {
            payment_id: &id,
            created: "2026-12-08T12:00:00Z".parse()?,
            execute_on: day,
            debtor: ("A & B", "001"),
            creditor: ("C", "002"),
            amount: Money::new(10005, CurrencyCode::EUR)?,
            currency_exponent: 2,
        })?;
        assert!(draft.contains(&format!("<EndToEndId>{id}</EndToEndId>")));
        assert!(draft.contains("A &amp; B"));
        assert!(draft.contains(r#"<InstdAmt Ccy="EUR">100.05</InstdAmt>"#));
        Ok(())
    }
}
