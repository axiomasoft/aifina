//! Seven-step MChD `003` (`EMCHD_1`) validator (`v2/06 §2`, FNS Order 1001).

use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails};
use aifina_ports::{CadesLevel, CmsSignature, CryptoProvider, XsdValidator};
use encoding_rs::WINDOWS_1251;
use quick_xml::{Reader, XmlVersion, events::Event};
use serde::{Deserialize, Serialize};

/// Maximum permitted sub-delegation chain depth (`v2/06 §2`).
pub const MAX_DELEGATION_DEPTH: usize = 8;
/// Maximum CPRR `ACTIVE` cache TTL in seconds for EDO (`0` for FNS tax declarations).
pub const MAX_EDO_CPRR_TTL_SECONDS: u64 = 300;

/// Registry status returned by FNS CPRR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CprrStatus {
    /// Active in CPRR.
    Active,
    /// Revoked in CPRR.
    Revoked,
    /// Revocation pending registration.
    RevocationPending,
}

/// 3-field FNS CPRR verification record `(mchd_guid, principal_inn, representative_inn)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CprrThreeFieldEvidence {
    /// MChD UUID/GUID.
    pub mchd_guid: String,
    /// Principal INN.
    pub principal_inn: String,
    /// Representative INN.
    pub representative_inn: String,
    /// Reported CPRR status.
    pub status: CprrStatus,
    /// Unique ID of the registry request that returned this response.
    pub request_id: PrefixedUlid,
    /// Trusted receipt time of that response.
    pub received_at_ms: i64,
    /// Registry-documented effective instant, required for persistent revoked evidence.
    pub revocation_effective_at_ms: Option<i64>,
    /// Optional ceiling for the requested authority, from the verified mandate.
    pub amount_limit: Option<Money>,
}

/// Parent link in a sub-delegation chain (`<= 8` hops).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MchdParentLink {
    /// Parent MChD GUID.
    pub guid: String,
    /// Whether this parent explicitly permits sub-delegation.
    pub allows_subdelegation: bool,
    /// ESNSI authority codes granted by the parent.
    pub authority_codes: Vec<String>,
}

/// Input parameters for 7-step MChD `003` (`EMCHD_1`) validation.
#[derive(Debug, Clone)]
pub struct Mchd003ValidationInput<'a> {
    /// Raw `EMCHD_1` XML bytes (`UTF-8` or `windows-1251`).
    pub xml_bytes: &'a [u8],
    /// Schema ID registered in [`XsdValidator`].
    pub schema_id: &'a str,
    /// Detached grantor QES signature over `xml_bytes`.
    pub grantor_signature: &'a CmsSignature,
    /// Signer INN from document certificate.
    pub signer_inn: &'a str,
    /// Signer SNILS from document certificate.
    pub signer_snils: &'a str,
    /// Required ESNSI authority code (FNS Order 1001).
    pub required_authority_code: &'a str,
    /// Required ESNSI authority display name matching `required_authority_code`.
    pub required_authority_name: &'a str,
    /// Trusted signature timestamp from verification of the signed document.
    pub t_sig_ms: i64,
    /// Verification time, supplied by the caller.
    pub now_ms: i64,
    /// ID of the current online lookup (absent when consulting persistent evidence).
    pub request_id: Option<&'a PrefixedUlid>,
    /// Amount authorized by this signature, in exact minor units.
    pub document_amount: Option<Money>,
    /// True for FNS tax declarations (`TTL = 0` strictly online).
    pub is_tax_declaration: bool,
    /// 3-field CPRR evidence (`None` -> fail-closed 503).
    pub cprr_evidence: Option<&'a CprrThreeFieldEvidence>,
    /// Optional sub-delegation parent chain.
    pub parent_chain: &'a [MchdParentLink],
}

/// Structured verdict after passing all 7 MChD `003` steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mchd003Verdict {
    /// Parsed MChD GUID.
    pub mchd_guid: String,
    /// Principal INN.
    pub principal_inn: String,
    /// Representative INN.
    pub representative_inn: String,
    /// Representative SNILS.
    pub representative_snils: String,
    /// Validity window start.
    pub valid_from: BusinessDate,
    /// Validity window end.
    pub valid_to: BusinessDate,
    /// Verified ESNSI authority codes.
    pub authority_codes: Vec<String>,
}

#[derive(Default)]
struct Parsed {
    s: [String; 9], // 0:ver 1:guid 2:p_inn 3:r_inn 4:r_snils 5:r_fio 6:r_dob 7:from 8:to
    auths: Vec<(String, String)>,
}

fn rej(m: impl Into<String>) -> ProblemDetails {
    aifina_core::problem_from_code("aifina.edo.mchd_invalid_or_revoked", m)
}
fn e503(m: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", m).with_status(503)
}

fn parse_mchd(raw: &[u8]) -> Result<Parsed, ProblemDetails> {
    let xml = std::str::from_utf8(raw)
        .map(str::to_owned)
        .unwrap_or_else(|_| WINDOWS_1251.decode(raw).0.into_owned());
    let (mut rdr, mut p, mut buf) = (Reader::from_str(&xml), Parsed::default(), Vec::new());
    while let Ok(ev) = rdr.read_event_into(&mut buf) {
        match ev {
            Event::Start(e) | Event::Empty(e) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let (mut code, mut name) = (String::new(), String::new());
                for attr in e.attributes() {
                    let a = attr.map_err(|e| rej(e.to_string()))?;
                    let k = String::from_utf8_lossy(a.key.as_ref());
                    let v = a
                        .normalized_value(XmlVersion::default())
                        .map_err(|e| rej(e.to_string()))?
                        .into_owned();
                    match (tag.as_str(), k.as_ref()) {
                        ("Доверенность" | "Файл", "ВерсФорм") => p.s[0] = v,
                        ("СвДов", "НомДовер" | "ЕдРегНом") if p.s[1].is_empty() => {
                            p.s[1] = v
                        }
                        ("СвДоверит" | "Доверит", "ИННЮЛ" | "ИННФЛ" | "ИНН") => {
                            p.s[2] = v
                        }
                        ("СвУпПред" | "СведУпПред" | "Представ", "ИННФЛ" | "ИНН") => {
                            p.s[3] = v
                        }
                        ("СвУпПред" | "СведУпПред" | "Представ", "СНИЛС") => {
                            p.s[4] = v
                        }
                        ("ФИО" | "СвУпПред" | "СведУпПред", "ФИО" | "Фамилия")
                            if p.s[5].is_empty() =>
                        {
                            p.s[5] = v;
                        }
                        ("СвУпПред" | "СведУпПред" | "Представ", "ДатаРожд") => {
                            p.s[6] = v
                        }
                        ("СвДов", "ДатаВыдДовер") => p.s[7] = v,
                        ("СвДов", "СрокДейст") => p.s[8] = v,
                        ("МашПолн" | "СвПолн", "КодПолн") => code = v,
                        ("МашПолн" | "СвПолн", "НаимПолн") => name = v,
                        _ => {}
                    }
                }
                if !code.is_empty() {
                    p.auths.push((code, name));
                }
            }
            Event::Eof => return Ok(p),
            _ => {}
        }
        buf.clear();
    }
    Err(rej("malformed EMCHD_1 XML"))
}

/// Executes all seven checks. After validation, `consume_request` must atomically claim
/// the registry-issued ID and return false if it has already been consumed. Persistent
/// documented revocation is evaluated independently for each signature timestamp.
pub fn validate_mchd_003(
    i: &Mchd003ValidationInput<'_>,
    xsd: &dyn XsdValidator,
    crypto: &dyn CryptoProvider,
    consume_request: &mut dyn FnMut(&PrefixedUlid) -> Result<bool, ProblemDetails>,
) -> Result<Mchd003Verdict, ProblemDetails> {
    if !xsd.validate(i.xml_bytes, i.schema_id)?.valid {
        return Err(rej("Step 1: XSD error"));
    }
    let p = parse_mchd(i.xml_bytes)?;
    let [ver, guid, p_inn, r_inn, r_snils, r_fio, r_dob, from, to] = p.s;
    if !matches!(ver.as_str(), "003" | "EMCHD_1" | "EMCHD_1_003") {
        return Err(rej("Step 1: legacy format rejected"));
    }
    if [&r_fio, &r_dob, &r_snils, &r_inn, &guid, &p_inn]
        .iter()
        .any(|x| x.is_empty())
    {
        return Err(rej("Step 2: missing Order 1001 fields"));
    }
    let req_c = i.required_authority_code;
    if !p
        .auths
        .iter()
        .any(|(c, n)| c == req_c && n == i.required_authority_name)
    {
        return Err(rej("Step 2: ESNSI mismatch"));
    }
    if !i.grantor_signature.detached {
        return Err(rej("Step 3: attached sig forbidden"));
    }
    let vr = crypto.verify_detached(i.xml_bytes, i.grantor_signature)?;
    let arch = matches!(
        vr.cades_level,
        CadesLevel::CadesXLongType1 | CadesLevel::CadesEA
    );
    if !vr.valid || vr.status_code != 0 || !arch || vr.signer_inn != p_inn {
        return Err(rej("Step 3: invalid grantor QES"));
    }
    let cprr = i.cprr_evidence.ok_or_else(|| e503("CPRR unavailable"))?;
    if cprr.mchd_guid != guid || cprr.principal_inn != p_inn || cprr.representative_inn != r_inn {
        return Err(rej("Step 4: CPRR 3-tuple mismatch"));
    }
    if i.t_sig_ms > i.now_ms || cprr.received_at_ms > i.now_ms {
        return Err(rej("Step 5: future evidence or signature time"));
    }
    let single_use = match (cprr.status, cprr.revocation_effective_at_ms) {
        (CprrStatus::Active, None) => true,
        (CprrStatus::Revoked, Some(at)) if i.t_sig_ms < at => i.is_tax_declaration,
        _ => {
            return Err(rej(
                "Step 5: revoked, pending or inconsistent CPRR evidence",
            ));
        }
    };
    if single_use {
        let age_ms = i.now_ms.checked_sub(cprr.received_at_ms);
        let ttl_ms = if i.is_tax_declaration {
            999
        } else {
            MAX_EDO_CPRR_TTL_SECONDS as i64 * 1000
        };
        if i.request_id != Some(&cprr.request_id)
            || age_ms.is_none_or(|age| age > ttl_ms)
            || cprr.received_at_ms < i.t_sig_ms
        {
            return Err(e503("A fresh matching CPRR lookup is required"));
        }
    }
    if i.parent_chain.len() > MAX_DELEGATION_DEPTH {
        return Err(rej("Step 6: sub-delegation depth exceeded"));
    }
    let mut ancestors = std::collections::BTreeSet::from([guid.as_str()]);
    let invalid_chain = i.parent_chain.iter().any(|pl| {
        pl.guid.trim().is_empty()
            || !ancestors.insert(pl.guid.as_str())
            || !pl.allows_subdelegation
            || !pl.authority_codes.iter().any(|c| c == req_c)
    });
    if invalid_chain {
        return Err(rej("Step 6: invalid sub-delegation chain"));
    }
    let valid_from = BusinessDate::parse(&from).map_err(|e| rej(e.to_string()))?;
    let valid_to = BusinessDate::parse(&to).map_err(|e| rej(e.to_string()))?;
    let signing_date = BusinessDate::from_utc_ms(i.t_sig_ms).map_err(|e| rej(e.to_string()))?;
    if let Some(limit) = cprr.amount_limit
        && i.document_amount.is_none_or(|value| {
            value.currency != limit.currency || value.minor < 0 || value.minor > limit.minor
        })
    {
        return Err(rej("Step 7: authority amount or currency mismatch"));
    }
    if i.signer_inn != r_inn
        || i.signer_snils != r_snils
        || signing_date < valid_from
        || signing_date > valid_to
    {
        return Err(rej("Step 7: signer binding or validity window failed"));
    }
    if single_use && !consume_request(&cprr.request_id)? {
        return Err(rej("Step 5: CPRR request was already consumed"));
    }
    Ok(Mchd003Verdict {
        mchd_guid: guid,
        principal_inn: p_inn,
        representative_inn: r_inn,
        representative_snils: r_snils,
        valid_from,
        valid_to,
        authority_codes: p.auths.into_iter().map(|(c, _)| c).collect(),
    })
}

#[cfg(test)]
mod tests;
