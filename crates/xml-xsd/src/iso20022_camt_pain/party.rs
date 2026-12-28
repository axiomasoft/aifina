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
mod tests;
