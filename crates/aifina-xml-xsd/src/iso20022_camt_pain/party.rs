//! ISO 20022 `camt.053` / `camt.054` related-party counterparty extraction (`ADR-038`).

use serde::Deserialize;

use super::{Details, invalid};
use crate::XmlXsdError;

/// Default explicitly tax-identified scheme codes accepted on `Othr/SchmeNm`.
pub(super) const DEFAULT_TAX_SCHEMES: &[&str] = &["TXID", "INN"];

/// Optional `<RltdPties>` block inside `<TxDtls>`.
#[derive(Deserialize, Default)]
pub(super) struct RelatedParties {
    #[serde(rename = "Dbtr")]
    debtor: Option<PartyEntry>,
    #[serde(rename = "Cdtr")]
    creditor: Option<PartyEntry>,
}

/// Accepts both direct `PartyIdentification` (`<Nm>`, `<Id>`) and wrapped `<Pty>` (`Party40Choice`).
#[derive(Deserialize, Default)]
struct PartyEntry {
    #[serde(rename = "Pty")]
    party: Option<PartyDetails>,
    #[serde(rename = "Nm")]
    name: Option<String>,
    #[serde(rename = "Id")]
    id: Option<PartyIds>,
}

#[derive(Deserialize, Default)]
struct PartyDetails {
    #[serde(rename = "Nm")]
    name: Option<String>,
    #[serde(rename = "Id")]
    id: Option<PartyIds>,
}

#[derive(Deserialize, Default)]
struct PartyIds {
    #[serde(rename = "OrgId")]
    org: Option<PartyKindId>,
    #[serde(rename = "PrvtId")]
    prvt: Option<PartyKindId>,
}

#[derive(Deserialize, Default)]
struct PartyKindId {
    #[serde(rename = "Othr", default)]
    other: Vec<OtherId>,
}

#[derive(Deserialize, Default)]
struct OtherId {
    #[serde(rename = "Id")]
    id: Option<String>,
    #[serde(rename = "SchmeNm")]
    scheme: Option<SchemeName>,
}

#[derive(Deserialize, Default)]
struct SchemeName {
    #[serde(rename = "Cd")]
    code: Option<String>,
    #[serde(rename = "Prtry")]
    proprietary: Option<String>,
}

#[derive(Default, PartialEq, Eq)]
struct PartyIdentity {
    name: Option<String>,
    tax_id: Option<String>,
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn is_configured_scheme(scheme: &str, tax_schemes: &[&str]) -> bool {
    tax_schemes
        .iter()
        .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
}

impl SchemeName {
    fn is_tax_scheme(&self, tax_schemes: &[&str]) -> Result<bool, XmlXsdError> {
        let cd = non_empty_trimmed(self.code.as_deref());
        let prtry = non_empty_trimmed(self.proprietary.as_deref());
        match (cd, prtry) {
            (Some(c), Some(p)) if !c.eq_ignore_ascii_case(&p) => {
                Err(invalid("conflicting counterparty identification scheme"))
            }
            (Some(s), _) | (None, Some(s)) => Ok(is_configured_scheme(&s, tax_schemes)),
            (None, None) => Ok(false),
        }
    }
}

impl PartyKindId {
    fn extract_tax_id(
        &self,
        tax_schemes: &[&str],
        acc: &mut Option<String>,
    ) -> Result<(), XmlXsdError> {
        for other in &self.other {
            let Some(scheme) = &other.scheme else {
                continue;
            };
            if !scheme.is_tax_scheme(tax_schemes)? {
                continue;
            }
            let Some(value) = non_empty_trimmed(other.id.as_deref()) else {
                continue;
            };
            match acc {
                Some(prev) if prev != &value => {
                    return Err(invalid("conflicting counterparty tax id"));
                }
                Some(_) => {}
                None => *acc = Some(value),
            }
        }
        Ok(())
    }
}

impl PartyIds {
    fn extract_tax_id(&self, tax_schemes: &[&str]) -> Result<Option<String>, XmlXsdError> {
        let mut tax_id = None;
        if let Some(org) = &self.org {
            org.extract_tax_id(tax_schemes, &mut tax_id)?;
        }
        if let Some(prvt) = &self.prvt {
            prvt.extract_tax_id(tax_schemes, &mut tax_id)?;
        }
        Ok(tax_id)
    }
}

#[derive(Default)]
struct IdentityAccumulator {
    name: Option<String>,
    tax_id: Option<String>,
    has_paired: bool,
}

impl IdentityAccumulator {
    fn push(&mut self, next: PartyIdentity) -> Result<(), XmlXsdError> {
        if next.name.is_none() && next.tax_id.is_none() {
            return Ok(());
        }
        if let (Some(left), Some(right)) = (&self.name, &next.name)
            && left != right
        {
            return Err(invalid("conflicting counterparty name"));
        }
        if let (Some(left), Some(right)) = (&self.tax_id, &next.tax_id)
            && left != right
        {
            return Err(invalid("conflicting counterparty tax id"));
        }
        if next.name.is_some() && next.tax_id.is_some() {
            self.has_paired = true;
        }
        if self.name.is_none() {
            self.name = next.name;
        }
        if self.tax_id.is_none() {
            self.tax_id = next.tax_id;
        }
        Ok(())
    }

    fn finish(self) -> Result<PartyIdentity, XmlXsdError> {
        if self.name.is_some() && self.tax_id.is_some() && !self.has_paired {
            return Err(invalid(
                "ambiguous counterparty identity across transaction details",
            ));
        }
        Ok(PartyIdentity {
            name: self.name,
            tax_id: self.tax_id,
        })
    }
}

fn extract_fields(
    name: Option<&str>,
    id: Option<&PartyIds>,
    tax_schemes: &[&str],
) -> Result<PartyIdentity, XmlXsdError> {
    Ok(PartyIdentity {
        name: non_empty_trimmed(name),
        tax_id: id
            .map(|ids| ids.extract_tax_id(tax_schemes))
            .transpose()?
            .flatten(),
    })
}

impl PartyEntry {
    fn extract(&self, tax_schemes: &[&str]) -> Result<PartyIdentity, XmlXsdError> {
        let mut acc = IdentityAccumulator::default();
        acc.push(extract_fields(
            self.name.as_deref(),
            self.id.as_ref(),
            tax_schemes,
        )?)?;
        if let Some(pty) = &self.party {
            acc.push(extract_fields(
                pty.name.as_deref(),
                pty.id.as_ref(),
                tax_schemes,
            )?)?;
        }
        acc.finish()
    }
}

/// Extracts `(counterparty_name, counterparty_inn)` from `NtryDtls/TxDtls/RltdPties`.
pub(super) fn extract_counterparty(
    details: &[Details],
    is_credit: bool,
    tax_schemes: &[&str],
) -> Result<(String, String), XmlXsdError> {
    let mut acc = IdentityAccumulator::default();
    for detail in details {
        for tx in &detail.transactions {
            let Some(parties) = &tx.parties else {
                continue;
            };
            let opposite = if is_credit {
                parties.debtor.as_ref()
            } else {
                parties.creditor.as_ref()
            };
            if let Some(party) = opposite {
                acc.push(party.extract(tax_schemes)?)?;
            }
        }
    }
    let resolved = acc.finish()?;
    Ok((
        resolved.name.unwrap_or_default(),
        resolved.tax_id.unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iso20022_camt_pain::parse_camt;
    use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money};
    use aifina_ports::BankStatementEntryStatus;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn day_range() -> Result<DateRange, Box<dyn std::error::Error>> {
        let d = BusinessDate::parse("2026-04-14")?;
        Ok(DateRange::new(d, d)?)
    }

    #[test]
    fn camt_extracts_opposite_party_direct_wrapped_and_prefixed() -> TestResult {
        let xml_direct = concat!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.02"><BkToCstmrStmt><Stmt><Acct><Id><IBAN>DE89370400440532013000</IBAN></Id></Acct>"#,
            r#"<Ntry><NtryRef>000142</NtryRef><Amt Ccy="RUB">1500.25</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts>BOOK</Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt>"#,
            r#"<NtryDtls><TxDtls><RltdPties>"#,
            r#"<Dbtr><Nm>  Supplier Alpha  </Nm><Id><OrgId><Othr><Id> 007707083893 </Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr></OrgId></Id></Dbtr>"#,
            r#"<Cdtr><Nm>Own Org</Nm><Id><OrgId><Othr><Id>9999999999</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr></OrgId></Id></Cdtr>"#,
            r#"</RltdPties><RmtInf><Ustrd>First line</Ustrd><Ustrd>Second line</Ustrd></RmtInf></TxDtls></NtryDtls></Ntry></Stmt></BkToCstmrStmt></Document>"#,
        );
        let batches = parse_camt(xml_direct.as_bytes(), day_range()?, |_| Some(2))?;
        let e = &batches[0].entries[0];
        assert_eq!(batches[0].account20, "DE89370400440532013000");
        assert!((e.is_credit, e.provider_tx_id_mutable) == (true, true));
        assert_eq!(e.external_entry_id, "000142");
        assert_eq!(e.status, BankStatementEntryStatus::PostedSettled);
        assert_eq!(e.amount, Money::new(150_025, CurrencyCode::RUB)?);
        assert_eq!(e.counterparty_name, "Supplier Alpha");
        assert_eq!(e.counterparty_inn, "007707083893");
        assert_eq!(e.purpose, "First line Second line");

        let xml_wrapped = concat!(
            "\u{FEFF}",
            r#"<?xml version="1.0" encoding="UTF-8"?><c:Document xmlns:c="urn:iso:std:iso:20022:tech:xsd:camt.054.001.08"><c:BkToCstmrDbtCdtNtfctn><c:Ntfctn>"#,
            r#"<c:Acct><c:Id><c:Othr><c:Id>40702810900000001234</c:Id></c:Othr></c:Id></c:Acct>"#,
            r#"<c:Ntry><c:AcctSvcrRef>svc-77</c:AcctSvcrRef><c:Amt Ccy="EUR">42.00</c:Amt><c:CdtDbtInd>DBIT</c:CdtDbtInd><c:Sts><c:Cd>PDNG</c:Cd></c:Sts>"#,
            r#"<c:BookgDt><c:DtTm>2026-04-14T23:59:59+03:00</c:DtTm></c:BookgDt><c:AddtlNtryInf>Fallback memo</c:AddtlNtryInf><c:NtryDtls><c:TxDtls><c:RltdPties>"#,
            r#"<c:Dbtr><c:Pty><c:Nm>Own Org</c:Nm><c:Id><c:OrgId><c:Othr><c:Id>111</c:Id><c:SchmeNm><c:Cd>TXID</c:Cd></c:SchmeNm></c:Othr></c:OrgId></c:Id></c:Pty></c:Dbtr>"#,
            r#"<c:Cdtr><c:Pty><c:Nm>Private Payee</c:Nm><c:Id><c:PrvtId><c:Othr><c:Id>012345678901</c:Id><c:SchmeNm><c:Prtry>INN</c:Prtry></c:SchmeNm></c:Othr></c:PrvtId></c:Id></c:Pty></c:Cdtr>"#,
            r#"</c:RltdPties></c:TxDtls></c:NtryDtls></c:Ntry></c:Ntfctn></c:BkToCstmrDbtCdtNtfctn></c:Document>"#,
        );
        let batches = parse_camt(xml_wrapped.as_bytes(), day_range()?, |_| Some(2))?;
        let e = &batches[0].entries[0];
        assert!((e.is_credit, e.provider_tx_id_mutable) == (false, false));
        assert_eq!(e.external_entry_id, "svc-77");
        assert_eq!(e.status, BankStatementEntryStatus::PendingHold);
        assert_eq!(e.booking_date, BusinessDate::parse("2026-04-14")?);
        assert_eq!(e.amount, Money::new(4200, CurrencyCode::EUR)?);
        assert_eq!(e.counterparty_name, "Private Payee");
        assert_eq!(e.counterparty_inn, "012345678901");
        assert_eq!(e.purpose, "Fallback memo");
        Ok(())
    }

    #[test]
    fn camt_excludes_non_tax_ids_refs_and_handles_empty_elements() -> TestResult {
        let xml = concat!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>40702</Id></Othr></Id></Acct>"#,
            r#"<Ntry><Amt Ccy="RUB">10.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt><NtryDtls><TxDtls>"#,
            r#"<Refs><EndToEndId>E2E-999</EndToEndId></Refs><RltdPties><InitgPty><Pty><Nm>Initiator</Nm></Pty></InitgPty>"#,
            r#"<Dbtr><Agt><FinInstnId><BICFI>VTBRRUMM</BICFI><Nm>Bank Name</Nm></FinInstnId></Agt></Dbtr><DbtrAcct><Id><Othr><Id>40702810000000000001</Id></Othr></Id></DbtrAcct>"#,
            r#"<Cdtr><Pty><Nm>Wrong Side</Nm><Id><OrgId><Othr><Id>7777</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr></OrgId></Id></Pty></Cdtr></RltdPties>"#,
            r#"<RltdAgts><DbtrAgt><FinInstnId><Nm>Debtor Bank</Nm></FinInstnId></DbtrAgt></RltdAgts><RmtInf/></TxDtls></NtryDtls></Ntry>"#,
            r#"<Ntry><Amt Ccy="RUB">20.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt><NtryDtls>"#,
            r#"<TxDtls><RltdPties/><RmtInf><Ustrd>One</Ustrd></RmtInf></TxDtls>"#,
            r#"<TxDtls><RltdPties><Cdtr><Pty><Nm>   </Nm><Id><OrgId><AnyBIC>BANKRUMM</AnyBIC>"#,
            r#"<Othr><Id>1027700132195</Id><SchmeNm><Cd>COID</Cd></SchmeNm></Othr><Othr><Id>88888888</Id></Othr><Othr><Id>770701001</Id><SchmeNm><Prtry>KPP</Prtry></SchmeNm></Othr>"#,
            r#"<Othr><Id>  </Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr><Othr><Id>0099112233</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr>"#,
            r#"</OrgId></Id></Pty></Cdtr></RltdPties><RmtInf><Ustrd>Two</Ustrd></RmtInf></TxDtls>"#,
            r#"<TxDtls><RltdPties><Cdtr><Pty><Nm/><Id><PrvtId><Othr><Id/><SchmeNm/></Othr></PrvtId></Id></Pty></Cdtr></RltdPties></TxDtls>"#,
            r#"</NtryDtls></Ntry></Stmt></BkToCstmrStmt></Document>"#,
        );
        let batches = parse_camt(xml.as_bytes(), day_range()?, |_| Some(2))?;
        assert_eq!(batches[0].entries.len(), 2);
        let (first, second) = (&batches[0].entries[0], &batches[0].entries[1]);
        assert_eq!(
            (&first.counterparty_name, &first.counterparty_inn),
            (&String::new(), &String::new())
        );
        assert_eq!(second.counterparty_name, "");
        assert_eq!(second.counterparty_inn, "0099112233");
        assert_eq!(second.purpose, "One Two");

        let only_inn: Details = quick_xml::de::from_str(
            r#"<NtryDtls><TxDtls><RltdPties><Dbtr><Pty><Nm>Vendor</Nm><Id><OrgId><Othr><Id>0077</Id><SchmeNm><Prtry>INN</Prtry></SchmeNm></Othr></OrgId></Id></Pty></Dbtr></RltdPties></TxDtls></NtryDtls>"#,
        )?;
        assert_eq!(
            extract_counterparty(&[only_inn], true, &["TXID"])?,
            ("Vendor".to_owned(), String::new())
        );
        Ok(())
    }

    #[test]
    fn camt_rejects_conflicting_identities_without_partial_batch() -> TestResult {
        let wrap = |entries: &str| {
            format!(
                r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>001</Id></Othr></Id></Acct>{entries}</Stmt></BkToCstmrStmt></Document>"#
            )
        };
        let good = r#"<Ntry><Amt Ccy="RUB">10.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt><NtryDtls><TxDtls><RltdPties><Dbtr><Nm>Valid</Nm></Dbtr></RltdPties></TxDtls></NtryDtls></Ntry>"#;
        let conflicting_cases = [
            // Conflicting names across TxDtls
            r#"<NtryDtls><TxDtls><RltdPties><Dbtr><Nm>Alpha</Nm></Dbtr></RltdPties></TxDtls><TxDtls><RltdPties><Dbtr><Nm>Beta</Nm></Dbtr></RltdPties></TxDtls></NtryDtls>"#,
            // Conflicting tax IDs (including leading zero distinction) across NtryDtls
            r#"<NtryDtls><TxDtls><RltdPties><Dbtr><Nm>Alpha</Nm><Id><OrgId><Othr><Id>0077</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr></OrgId></Id></Dbtr></RltdPties></TxDtls></NtryDtls><NtryDtls><TxDtls><RltdPties><Dbtr><Nm>Alpha</Nm><Id><OrgId><Othr><Id>77</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr></OrgId></Id></Dbtr></RltdPties></TxDtls></NtryDtls>"#,
            // Disjoint partial identities across TxDtls (would otherwise mix name + ID)
            r#"<NtryDtls><TxDtls><RltdPties><Dbtr><Nm>Alpha</Nm></Dbtr></RltdPties></TxDtls><TxDtls><RltdPties><Dbtr><Id><OrgId><Othr><Id>7707</Id><SchmeNm><Prtry>INN</Prtry></SchmeNm></Othr></OrgId></Id></Dbtr></RltdPties></TxDtls></NtryDtls>"#,
            // Conflicting tax schemes within one OrgId
            r#"<NtryDtls><TxDtls><RltdPties><Dbtr><Pty><Nm>Alpha</Nm><Id><OrgId><Othr><Id>111</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr><Othr><Id>222</Id><SchmeNm><Prtry>INN</Prtry></SchmeNm></Othr></OrgId></Id></Pty></Dbtr></RltdPties></TxDtls></NtryDtls>"#,
            // Conflicting direct vs wrapped inside one Dbtr
            r#"<NtryDtls><TxDtls><RltdPties><Dbtr><Pty><Nm>Alpha</Nm></Pty><Nm>Beta</Nm></Dbtr></RltdPties></TxDtls></NtryDtls>"#,
            // Conflicting Cd vs Prtry on SchmeNm
            r#"<NtryDtls><TxDtls><RltdPties><Dbtr><Id><OrgId><Othr><Id>111</Id><SchmeNm><Cd>TXID</Cd><Prtry>BANK</Prtry></SchmeNm></Othr></OrgId></Id></Dbtr></RltdPties></TxDtls></NtryDtls>"#,
        ];
        for details in conflicting_cases {
            let bad = format!(
                r#"<Ntry><Amt Ccy="RUB">50.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt>{details}</Ntry>"#
            );
            let xml = wrap(&format!("{good}{bad}"));
            assert!(matches!(
                parse_camt(xml.as_bytes(), day_range()?, |_| Some(2)),
                Err(XmlXsdError::XmlMalformedOrEncoding(_))
            ));
        }
        // Multi-account no-partial-batch: valid first Stmt + conflicting second Stmt fails whole call
        let multi_acct_bad = format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>001</Id></Othr></Id></Acct>{good}</Stmt><Stmt><Acct><Id><Othr><Id>002</Id></Othr></Id></Acct><Ntry><Amt Ccy="RUB">50.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt>{}</Ntry></Stmt></BkToCstmrStmt></Document>"#,
            conflicting_cases[0]
        );
        assert!(parse_camt(multi_acct_bad.as_bytes(), day_range()?, |_| Some(2)).is_err());
        // Consistent repeated details succeed regardless of TxDtls ordering
        let a = r#"<TxDtls><RltdPties><Dbtr><Pty><Nm>Alpha</Nm></Pty></Dbtr></RltdPties></TxDtls>"#;
        let b = r#"<TxDtls><RltdPties><Dbtr><Id><OrgId><Othr><Id>0077</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr></OrgId></Id></Dbtr></RltdPties></TxDtls>"#;
        let c = r#"<TxDtls><RltdPties><Dbtr><Nm>Alpha</Nm><Id><OrgId><Othr><Id>0077</Id><SchmeNm><Cd>TXID</Cd></SchmeNm></Othr></OrgId></Id></Dbtr></RltdPties></TxDtls>"#;
        for order in [
            [a, b, c],
            [a, c, b],
            [b, a, c],
            [b, c, a],
            [c, a, b],
            [c, b, a],
        ] {
            let same_ok = wrap(&format!(
                r#"<Ntry><Amt Ccy="RUB">50.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt><NtryDtls>{}{}{}</NtryDtls></Ntry>"#,
                order[0], order[1], order[2]
            ));
            let parsed = parse_camt(same_ok.as_bytes(), day_range()?, |_| Some(2))?;
            assert_eq!(parsed[0].entries[0].counterparty_name, "Alpha");
            assert_eq!(parsed[0].entries[0].counterparty_inn, "0077");
        }
        Ok(())
    }

    #[test]
    fn camt_rejects_boundary_format_safety_and_amount_errors() -> TestResult {
        let range = day_range()?;
        let base_ok = |amt: &str, sts: &str, dt: &str, ns: &str, rep: &str, sect: &str| {
            format!(
                r#"<Document xmlns="{ns}"><{rep}><{sect}><Acct><Id><Othr><Id>001</Id></Othr></Id></Acct><Ntry><Amt Ccy="RUB">{amt}</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>{sts}</Cd></Sts><BookgDt>{dt}</BookgDt></Ntry></{sect}></{rep}></Document>"#
            )
        };
        let ns53 = "urn:iso:std:iso:20022:tech:xsd:camt.053.001.08";
        let ns54 = "urn:iso:std:iso:20022:tech:xsd:camt.054.001.08";

        let bad_xmls: [&[u8]; 7] = [
            b"",
            b"<Document xmlns=\"urn:iso:std:iso:20022:tech:xsd:camt.053.001.08\"><unclosed>",
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE x><Document/>",
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><!ENTITY x \"y\"><Document/>",
            b"\xFF\xFE<\x00D\x00o\x00c\x00/\x00>",
            b"<Document>\0</Document>",
            b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><Document xmlns=\"urn:iso:std:iso:20022:tech:xsd:camt.053.001.08\"><BkToCstmrStmt/></Document>",
        ];
        for bytes in bad_xmls {
            assert!(parse_camt(bytes, range, |_| Some(2)).is_err());
        }

        // Declared UTF-8 vs raw CP1251 bytes
        let cp1251_src = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Document xmlns="{ns53}"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>001</Id></Othr></Id></Acct><Ntry><Amt Ccy="RUB">10.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-04-14</Dt></BookgDt><AddtlNtryInf>Ромашка</AddtlNtryInf></Ntry></Stmt></BkToCstmrStmt></Document>"#
        );
        let (cp1251_xml, _, _) = encoding_rs::WINDOWS_1251.encode(&cp1251_src);
        assert!(parse_camt(&cp1251_xml, range, |_| Some(2)).is_err());

        let ns_short = "urn:iso:std:iso:20022:tech:xsd:camt.053.001.8";
        let ns_long = "urn:iso:std:iso:20022:tech:xsd:camt.053.001.008";
        for (ns, rep, sect) in [
            (ns53, "BkToCstmrDbtCdtNtfctn", "Ntfctn"),
            (ns54, "BkToCstmrStmt", "Stmt"),
            (ns_short, "BkToCstmrStmt", "Stmt"),
            (ns_long, "BkToCstmrStmt", "Stmt"),
        ] {
            let xml = base_ok("10.00", "BOOK", "<Dt>2026-04-14</Dt>", ns, rep, sect);
            assert!(parse_camt(xml.as_bytes(), range, |_| Some(2)).is_err());
        }
        let dt_ok = "<Dt>2026-04-14</Dt>";
        let bad_entries = [
            ("10.00", "BOOK", dt_ok, None),
            ("10.00", "BOOK", dt_ok, Some(5)),
            ("10.123", "BOOK", dt_ok, Some(2)),
            ("10.5", "BOOK", dt_ok, Some(0)),
            ("-1.00", "BOOK", dt_ok, Some(2)),
            ("10000000000000.00", "BOOK", dt_ok, Some(2)),
            ("9999999999999999999999999999.00", "BOOK", dt_ok, Some(2)),
            ("10.00", "INFO", dt_ok, Some(2)),
            ("10.00", "BOOK", "<DtTm>2026-04-14Tbad</DtTm>", Some(2)),
            ("10.00", "BOOK", "<Dt>2026-04-13</Dt>", Some(2)),
            ("10.00", "BOOK", "<Dt>2026-04-15</Dt>", Some(2)),
        ];
        for (amt, sts, dt, exp) in bad_entries {
            let xml = base_ok(amt, sts, dt, ns53, "BkToCstmrStmt", "Stmt");
            assert!(
                parse_camt(xml.as_bytes(), range, |_| exp).is_err(),
                "expected failure for {xml}"
            );
        }
        for empty_acct in [
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><IBAN/></Id></Acct></Stmt></BkToCstmrStmt></Document>"#,
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>  </Id></Othr></Id></Acct></Stmt></BkToCstmrStmt></Document>"#,
        ] {
            assert!(parse_camt(empty_acct.as_bytes(), range, |_| Some(2)).is_err());
        }
        Ok(())
    }
}
