//! 7-step cryptographic & semantic validator for Machine-Readable Power of Attorney `MChD 003`
//! (`EMCHD_1`, `ADR-035`, `OPUS-Z6-06/07`).
//!
//! Strictly evaluates validity against the trusted signing interval `[t_precheck, T_tsp]` derived
//! from RFC 3161 TSP evidence (never server wall clock and never client `signing-time`), so a
//! subsequent revocation after `T_sig` NEVER invalidates a historical document signed earlier.

use encoding_rs::WINDOWS_1251;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::CryptoGostError;
use crate::gost_verify::{verify_cades_bes_detached, verify_cert_chain_gost};

/// Maximum permitted sub-delegation chain depth (Art. 187 GK RF).
pub const MAX_DELEGATION_DEPTH: usize = 3;

/// Status returned by the FNS CPRR distributed registry (supplied externally; 0 network calls).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CprrStatus {
    /// Active in CPRR.
    Active,
    /// Revoked in CPRR with a legal `revoked_effective_at` timestamp.
    Revoked,
    /// Revocation is pending registration in CPRR -> must return `HOLD`, never `REJECT`.
    RevocationPending,
}

/// Externally supplied CPRR registry evidence bundle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CprrStatusEvidence {
    /// Current status reported by CPRR.
    pub status: CprrStatus,
    /// Legal effective UTC ISO-8601 timestamp when revocation took effect (`YYYY-MM-DDTHH:MM:SSZ`).
    #[serde(default)]
    pub revoked_effective_at_utc_iso: Option<String>,
    /// Raw CPRR evidence payload bytes hashed into `cprr_evidence_sha256`.
    #[serde(default)]
    pub evidence_raw_bytes: Vec<u8>,
}

/// Parent link in a sub-delegation chain (`передоверие`, depth <= 3).
#[derive(Debug, Clone)]
pub struct MchdDelegationLink {
    /// Raw `EMCHD_1` XML bytes of the parent power of attorney.
    pub xml_bytes: Vec<u8>,
    /// Detached GOST UKEP signature over `xml_bytes`.
    pub detached_sig_der: Vec<u8>,
    /// Whether this link carries notary UKEP certification (Art. 187 GK RF).
    pub notarized: bool,
    /// Optional CPRR revocation status evidence for this parent power of attorney.
    pub cprr_evidence: Option<CprrStatusEvidence>,
}

/// Input parameters for 7-step `MChD 003` (`EMCHD_1`) validation.
#[derive(Debug, Clone)]
pub struct MchdValidationRequest {
    /// Raw `EMCHD_1` XML bytes (`UTF-8` or `windows-1251`).
    pub mchd_xml_bytes: Vec<u8>,
    /// Detached GOST UKEP signature DER over `mchd_xml_bytes`.
    pub mchd_detached_sig_der: Vec<u8>,
    /// Trusted Mintcifry/FNS root CA certificates DER.
    pub trusted_roots_der: Vec<Vec<u8>>,
    /// Intermediate CA certificates DER (optional).
    pub intermediates_der: Vec<Vec<u8>>,
    /// Representative's individual INN from the document signer's certificate.
    /// When `None` (together with `signer_snils: None`), Step 3 validates that `<СведУпПред>`
    /// carries a well-formed 12-digit INN FL and 11-digit SNILS (standalone MChD verification).
    /// When `Some`, Step 3 requires an exact non-empty match.
    pub signer_inn_fl: Option<String>,
    /// Representative's SNILS from the document signer's certificate.
    pub signer_snils: Option<String>,
    /// Start of trusted signing interval (`t_precheck` UTC ISO-8601 `YYYY-MM-DDTHH:MM:SSZ`).
    pub t_precheck_utc_iso: String,
    /// Trusted TSP timestamp (`T_tsp` / `T_sig` UTC ISO-8601 `YYYY-MM-DDTHH:MM:SSZ`).
    pub t_tsp_utc_iso: String,
    /// Required ESNSI authority code (e.g. `"03"`, `"FNS_03"`).
    pub required_authority_code: String,
    /// Transaction gross amount in exact integer kopecks (`i64`) when checking monetary limit.
    pub deal_amount_minor_i64: Option<i64>,
    /// Externally fetched FNS CPRR revocation evidence.
    pub cprr_evidence: CprrStatusEvidence,
    /// Optional sub-delegation parent chain (ordered immediate parent -> ... -> root parent).
    pub delegation_chain: Vec<MchdDelegationLink>,
}

/// Overall 3-valued verdict for MChD 003 validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MchdVerdictKind {
    /// All 7 steps passed at trusted `T_sig`.
    Valid,
    /// Ambiguous interval (`MCHD_INTERVAL_AMBIGUOUS`) or `REVOCATION_PENDING` -> quarantine/hold.
    Hold,
    /// Hard cryptographic, identity, temporal, authority, limit, or chain failure.
    Reject,
}

/// Result of a single step (`1..=7`) in the MChD 003 validation pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MchdStepResult {
    /// Step number (`1..=7`).
    pub step: u8,
    /// Stable machine name of the step.
    pub name: String,
    /// Whether this step passed.
    pub passed: bool,
    /// Machine status code (`OK`, `MCHD_INTERVAL_AMBIGUOUS`, `MCHD_REVOCATION_PENDING`, etc.).
    pub code: String,
    /// Diagnostic explanation.
    pub detail: String,
}

/// Canonical `Rfc8785Jcs`-serializable verdict produced by step 7.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MchdCryptoVerdict {
    /// Overall verdict (`VALID`, `HOLD`, `REJECT`).
    pub verdict: MchdVerdictKind,
    /// Primary reason code (`OK`, `MCHD_INTERVAL_AMBIGUOUS`, `MCHD_REVOCATION_PENDING`, etc.).
    pub reason_code: String,
    /// 36-character MChD GUID (`НомДовер`).
    pub guid_36: String,
    /// Principal INN (`ИННЮЛ` or `ИННФЛ`).
    pub principal_inn: String,
    /// Representative SNILS (digits normalized).
    pub representative_snils: String,
    /// Whether MChD was legally valid at `T_sig`.
    pub valid_at_tsig: bool,
    /// Lowercase hex SHA-256 of raw CPRR evidence bytes.
    pub cprr_evidence_sha256: String,
    /// Exact 7-element step audit array.
    pub step_results: [MchdStepResult; 7],
}

#[derive(Debug, Default)]
struct ParsedEmchd {
    format_version: Option<String>,
    guid_36: Option<String>,
    parent_guid_36: Option<String>,
    root_guid_36: Option<String>,
    valid_from_utc: Option<i64>,
    valid_to_utc: Option<i64>,
    principal_inn: Option<String>,
    principal_ogrn: Option<String>,
    principal_snils: Option<String>,
    delegator_inn_fl: Option<String>,
    delegator_snils: Option<String>,
    rep_inn_fl: Option<String>,
    rep_snils: Option<String>,
    authority_codes: Vec<String>,
    max_amount_minor_i64: Option<i64>,
    sub_delegation_flag: bool,
    can_sub_delegate: bool,
    can_subsequent_sub_delegate: bool,
}

/// Executes the full 7-step cryptographic & semantic validation of `MChD 003` (`EMCHD_1`) at
/// trusted interval `[t_precheck, T_tsp]`.
pub fn validate_mchd_003(
    req: &MchdValidationRequest,
) -> Result<MchdCryptoVerdict, CryptoGostError> {
    let t_precheck = parse_utc_iso_or_date(&req.t_precheck_utc_iso, false)?;
    let t_tsp = parse_utc_iso_or_date(&req.t_tsp_utc_iso, false)?;
    if t_precheck > t_tsp {
        return Err(CryptoGostError::InvalidInput(format!(
            "t_precheck ({}) cannot be after T_tsp ({})",
            req.t_precheck_utc_iso, req.t_tsp_utc_iso
        )));
    }
    let t_tsp_unix = u64::try_from(t_tsp).map_err(|_| {
        CryptoGostError::InvalidInput(format!(
            "T_tsp ({}) must be a non-negative Unix timestamp",
            req.t_tsp_utc_iso
        ))
    })?;

    let cprr_evidence_sha256 = hex::encode(Sha256::digest(&req.cprr_evidence.evidence_raw_bytes));

    // Parse EMCHD_1 XML (supporting UTF-8 and windows-1251 while keeping raw bytes untouched for GOST).
    let parsed = parse_emchd_xml(&req.mchd_xml_bytes)?;

    let guid_36 = parsed.guid_36.clone().unwrap_or_default();
    let principal_inn = parsed.principal_inn.clone().unwrap_or_default();
    let rep_snils_norm = normalize_digits(parsed.rep_snils.as_deref().unwrap_or(""));

    // ------------------------------------------------------------------------
    // Step 1: EMCHD_1 format 003 integrity + detached GOST UKEP + root CA chain at T_sig
    // ------------------------------------------------------------------------
    let mut step1_signer_id = None;
    let step1 = match verify_step1(req, &parsed, t_tsp_unix) {
        Ok(id) => {
            step1_signer_id = Some(id);
            MchdStepResult {
                step: 1,
                name: "emchd_xml_and_ukep_chain".to_owned(),
                passed: true,
                code: "OK".to_owned(),
                detail: "EMCHD_1 (003) XML and principal UKEP chain verified against trusted roots at T_sig"
                    .to_owned(),
            }
        }
        Err(msg) => MchdStepResult {
            step: 1,
            name: "emchd_xml_and_ukep_chain".to_owned(),
            passed: false,
            code: "MCHD_UKEP_OR_FORMAT_INVALID".to_owned(),
            detail: msg,
        },
    };

    // ------------------------------------------------------------------------
    // Step 2: Principal INN / OGRN in UKEP cert matches <СведДовер>
    // ------------------------------------------------------------------------
    let step2 = if let Some(ref signer_id) = step1_signer_id {
        let cert_inn = signer_id
            .inn_ul
            .as_deref()
            .or(signer_id.inn_fl.as_deref())
            .unwrap_or("");
        let xml_inn = parsed.principal_inn.as_deref().unwrap_or("");
        let inn_matches = !xml_inn.is_empty() && cert_inn == xml_inn;
        let ogrn_matches = match (signer_id.ogrn.as_deref(), parsed.principal_ogrn.as_deref()) {
            (Some(c_ogrn), Some(x_ogrn)) => c_ogrn == x_ogrn,
            _ => true,
        };
        let is_notary_subdelegation = parsed.sub_delegation_flag && is_notary_signer(signer_id);

        if (inn_matches && ogrn_matches) || is_notary_subdelegation {
            MchdStepResult {
                step: 2,
                name: "principal_identity_match".to_owned(),
                passed: true,
                code: "OK".to_owned(),
                detail: format!("principal INN={xml_inn} verified against UKEP certificate"),
            }
        } else {
            MchdStepResult {
                step: 2,
                name: "principal_identity_match".to_owned(),
                passed: false,
                code: "MCHD_PRINCIPAL_MISMATCH".to_owned(),
                detail: format!(
                    "UKEP principal INN='{cert_inn}'/OGRN={:?} does not match <СведДовер> INN='{xml_inn}'/OGRN={:?}",
                    signer_id.ogrn, parsed.principal_ogrn
                ),
            }
        }
    } else {
        MchdStepResult {
            step: 2,
            name: "principal_identity_match".to_owned(),
            passed: false,
            code: "MCHD_PRINCIPAL_UNVERIFIED".to_owned(),
            detail: "skipped because step 1 UKEP verification failed".to_owned(),
        }
    };

    // ------------------------------------------------------------------------
    // Step 3: Representative SNILS and INN FL match <СведУпПред>
    // ------------------------------------------------------------------------
    let xml_rep_inn = parsed.rep_inn_fl.as_deref().unwrap_or("").trim();
    let step3 = match (&req.signer_inn_fl, &req.signer_snils) {
        (Some(req_inn), Some(req_snils)) => {
            let req_snils_norm = normalize_digits(req_snils);
            if !rep_snils_norm.is_empty()
                && rep_snils_norm == req_snils_norm
                && !xml_rep_inn.is_empty()
                && xml_rep_inn == req_inn.trim()
            {
                MchdStepResult {
                    step: 3,
                    name: "representative_identity_match".to_owned(),
                    passed: true,
                    code: "OK".to_owned(),
                    detail: format!(
                        "representative INN={} SNILS={} matched <СведУпПред>",
                        req_inn.trim(),
                        req_snils_norm
                    ),
                }
            } else {
                MchdStepResult {
                    step: 3,
                    name: "representative_identity_match".to_owned(),
                    passed: false,
                    code: "MCHD_REPRESENTATIVE_MISMATCH".to_owned(),
                    detail: format!(
                        "document signer INN='{}' SNILS='{}' does not match <СведУпПред> INN='{}' SNILS='{}'",
                        req_inn, req_snils_norm, xml_rep_inn, rep_snils_norm
                    ),
                }
            }
        }
        (None, None) => {
            let inn_ok = xml_rep_inn.len() == 12 && xml_rep_inn.bytes().all(|b| b.is_ascii_digit());
            let snils_ok = rep_snils_norm.len() == 11;
            if inn_ok && snils_ok {
                MchdStepResult {
                    step: 3,
                    name: "representative_identity_match".to_owned(),
                    passed: true,
                    code: "OK".to_owned(),
                    detail: format!(
                        "standalone MChD check: <СведУпПред> INN={xml_rep_inn} SNILS={rep_snils_norm} well-formed"
                    ),
                }
            } else {
                MchdStepResult {
                    step: 3,
                    name: "representative_identity_match".to_owned(),
                    passed: false,
                    code: "MCHD_REPRESENTATIVE_MISMATCH".to_owned(),
                    detail: format!(
                        "<СведУпПред> missing or malformed INN='{xml_rep_inn}' / SNILS='{rep_snils_norm}'"
                    ),
                }
            }
        }
        _ => MchdStepResult {
            step: 3,
            name: "representative_identity_match".to_owned(),
            passed: false,
            code: "MCHD_REPRESENTATIVE_MISMATCH".to_owned(),
            detail: "both signer_inn_fl and signer_snils must be supplied together".to_owned(),
        },
    };

    // ------------------------------------------------------------------------
    // Step 4: Strict historical validity predicate on [t_precheck, T_tsp]
    //   `valid_from <= t_precheck && T_tsp <= valid_to && !(revoked_effective_at <= T_tsp)`
    // ------------------------------------------------------------------------
    let mut hold_reason: Option<String> = None;
    let step4 = evaluate_step4_temporal(
        &parsed,
        t_precheck,
        t_tsp,
        &req.cprr_evidence,
        &mut hold_reason,
    )?;

    // ------------------------------------------------------------------------
    // Step 5: Required ESNSI authority code & exact i64 kopeck deal limit
    // ------------------------------------------------------------------------
    let step5 = evaluate_step5_authority_and_limit(
        &parsed,
        &req.required_authority_code,
        req.deal_amount_minor_i64,
    );

    // ------------------------------------------------------------------------
    // Step 6: Sub-delegation chain validity (Art. 187 GK RF, depth <= 3)
    // ------------------------------------------------------------------------
    let step6 = evaluate_step6_delegation_chain(
        req,
        &parsed,
        step1_signer_id.as_ref(),
        t_precheck,
        t_tsp,
        t_tsp_unix,
    );

    // ------------------------------------------------------------------------
    // Step 7: Canonical verdict assembly
    // ------------------------------------------------------------------------
    let all_1_to_6_ok = step1.passed
        && step2.passed
        && step3.passed
        && step4.passed
        && step5.passed
        && step6.passed;

    let hard_failure_code = [&step1, &step2, &step3, &step4, &step5, &step6]
        .iter()
        .find(|s| {
            !s.passed && s.code != "MCHD_INTERVAL_AMBIGUOUS" && s.code != "MCHD_REVOCATION_PENDING"
        })
        .map(|s| s.code.clone());

    let (verdict, reason_code) = if let Some(code) = hard_failure_code {
        (MchdVerdictKind::Reject, code)
    } else if let Some(h_code) = hold_reason {
        (MchdVerdictKind::Hold, h_code)
    } else if all_1_to_6_ok {
        (MchdVerdictKind::Valid, "OK".to_owned())
    } else {
        (MchdVerdictKind::Reject, "MCHD_VALIDATION_FAILED".to_owned())
    };

    let step7 = MchdStepResult {
        step: 7,
        name: "jcs_verdict_report".to_owned(),
        passed: verdict == MchdVerdictKind::Valid,
        code: reason_code.clone(),
        detail: format!("canonical JCS verdict={verdict:?}, reason={reason_code}"),
    };

    Ok(MchdCryptoVerdict {
        verdict,
        reason_code,
        guid_36,
        principal_inn,
        representative_snils: rep_snils_norm,
        valid_at_tsig: verdict == MchdVerdictKind::Valid,
        cprr_evidence_sha256,
        step_results: [step1, step2, step3, step4, step5, step6, step7],
    })
}

fn is_notary_signer(id: &crate::gost_verify::GostSubjectIdentity) -> bool {
    id.title.as_deref().is_some_and(|t| {
        let lower = t.to_lowercase();
        lower.contains("нотариус") || lower.contains("notary")
    })
}

fn verify_step1(
    req: &MchdValidationRequest,
    parsed: &ParsedEmchd,
    t_tsp_unix: u64,
) -> Result<crate::gost_verify::GostSubjectIdentity, String> {
    match parsed.format_version.as_deref() {
        Some("003" | "EMCHD_1" | "003.00") => {}
        other => {
            return Err(format!(
                "unsupported MChD format version {other:?} (expected '003' / 'EMCHD_1')"
            ));
        }
    }
    let guid = parsed
        .guid_36
        .as_deref()
        .ok_or_else(|| "missing 36-char GUID (НомДовер) in EMCHD_1".to_owned())?;
    if !is_valid_uuid_36(guid) {
        return Err(format!("invalid 36-char GUID '{guid}' in EMCHD_1"));
    }

    let verified_bes = verify_cades_bes_detached(&req.mchd_xml_bytes, &req.mchd_detached_sig_der)
        .map_err(|e| e.to_string())?;
    let chain_id = verify_cert_chain_gost(
        &verified_bes.signer_cert_der,
        &req.intermediates_der,
        &req.trusted_roots_der,
        t_tsp_unix,
    )
    .map_err(|e| e.to_string())?;
    Ok(chain_id)
}

fn evaluate_step4_temporal(
    parsed: &ParsedEmchd,
    t_precheck: i64,
    t_tsp: i64,
    cprr: &CprrStatusEvidence,
    hold_reason: &mut Option<String>,
) -> Result<MchdStepResult, CryptoGostError> {
    let (Some(valid_from), Some(valid_to)) = (parsed.valid_from_utc, parsed.valid_to_utc) else {
        return Ok(MchdStepResult {
            step: 4,
            name: "historical_validity_at_tsig".to_owned(),
            passed: false,
            code: "MCHD_MISSING_VALIDITY_DATES".to_owned(),
            detail: "EMCHD_1 missing ДатаВыдДовер or СрокДейст".to_owned(),
        });
    };

    if cprr.status == CprrStatus::RevocationPending {
        *hold_reason = Some("MCHD_REVOCATION_PENDING".to_owned());
        return Ok(MchdStepResult {
            step: 4,
            name: "historical_validity_at_tsig".to_owned(),
            passed: false,
            code: "MCHD_REVOCATION_PENDING".to_owned(),
            detail: "CPRR reports REVOCATION_PENDING -> HOLD (not REJECT)".to_owned(),
        });
    }

    // Hard expired or not-yet-valid at T_tsp.
    if t_tsp < valid_from || t_tsp > valid_to {
        return Ok(MchdStepResult {
            step: 4,
            name: "historical_validity_at_tsig".to_owned(),
            passed: false,
            code: "MCHD_EXPIRED_OR_NOT_YET_VALID".to_owned(),
            detail: format!("T_tsp={t_tsp} outside [{valid_from}, {valid_to}]"),
        });
    }

    // Check revocation effective timestamp BEFORE interval-ambiguity check for valid_from.
    if cprr.status == CprrStatus::Revoked {
        let rev_iso = cprr
            .revoked_effective_at_utc_iso
            .as_deref()
            .ok_or_else(|| {
                CryptoGostError::MchdValidationFailed(
                    "CPRR status REVOKED requires revoked_effective_at_utc_iso".to_owned(),
                )
            })?;
        let revoked_at = parse_utc_iso_or_date(rev_iso, false)?;
        if revoked_at <= t_precheck {
            return Ok(MchdStepResult {
                step: 4,
                name: "historical_validity_at_tsig".to_owned(),
                passed: false,
                code: "MCHD_REVOKED_AT_TSIG".to_owned(),
                detail: format!(
                    "MChD revoked at {revoked_at} <= t_precheck={t_precheck} (T_tsp={t_tsp})"
                ),
            });
        }
        if revoked_at <= t_tsp {
            // Revocation registered inside (t_precheck, T_tsp] -> MCHD_INTERVAL_AMBIGUOUS (HOLD).
            *hold_reason = Some("MCHD_INTERVAL_AMBIGUOUS".to_owned());
            return Ok(MchdStepResult {
                step: 4,
                name: "historical_validity_at_tsig".to_owned(),
                passed: false,
                code: "MCHD_INTERVAL_AMBIGUOUS".to_owned(),
                detail: format!(
                    "revoked_effective_at={revoked_at} fell inside signing interval ({t_precheck}, {t_tsp}]"
                ),
            });
        }
        // Otherwise revoked_at > t_tsp -> MChD WAS valid at T_sig! Continue to valid_from check.
    }

    // Ambiguous start boundary: t_precheck < valid_from <= T_tsp -> MCHD_INTERVAL_AMBIGUOUS (HOLD).
    if t_precheck < valid_from {
        *hold_reason = Some("MCHD_INTERVAL_AMBIGUOUS".to_owned());
        return Ok(MchdStepResult {
            step: 4,
            name: "historical_validity_at_tsig".to_owned(),
            passed: false,
            code: "MCHD_INTERVAL_AMBIGUOUS".to_owned(),
            detail: format!("t_precheck={t_precheck} < valid_from={valid_from} <= T_tsp={t_tsp}"),
        });
    }

    Ok(MchdStepResult {
        step: 4,
        name: "historical_validity_at_tsig".to_owned(),
        passed: true,
        code: "OK".to_owned(),
        detail: format!(
            "valid_from={valid_from} <= t_precheck={t_precheck} <= T_tsp={t_tsp} <= valid_to={valid_to}"
        ),
    })
}

fn evaluate_step5_authority_and_limit(
    parsed: &ParsedEmchd,
    required_authority_code: &str,
    deal_amount_minor_i64: Option<i64>,
) -> MchdStepResult {
    let req_code = required_authority_code.trim();
    if !req_code.is_empty()
        && !parsed
            .authority_codes
            .iter()
            .any(|c| c.eq_ignore_ascii_case(req_code))
    {
        return MchdStepResult {
            step: 5,
            name: "authority_code_and_deal_limit".to_owned(),
            passed: false,
            code: "MCHD_AUTHORITY_MISSING".to_owned(),
            detail: format!(
                "required ESNSI authority '{req_code}' not present in {:?}",
                parsed.authority_codes
            ),
        };
    }

    if let (Some(limit_kopecks), Some(deal_kopecks)) =
        (parsed.max_amount_minor_i64, deal_amount_minor_i64)
        && deal_kopecks > limit_kopecks
    {
        return MchdStepResult {
            step: 5,
            name: "authority_code_and_deal_limit".to_owned(),
            passed: false,
            code: "MCHD_AMOUNT_LIMIT_EXCEEDED".to_owned(),
            detail: format!(
                "deal amount {deal_kopecks} kopecks exceeds MChD limit {limit_kopecks} kopecks"
            ),
        };
    }

    MchdStepResult {
        step: 5,
        name: "authority_code_and_deal_limit".to_owned(),
        passed: true,
        code: "OK".to_owned(),
        detail: format!(
            "authority '{req_code}' granted; deal limit {:?} satisfied",
            parsed.max_amount_minor_i64
        ),
    }
}

fn fail_step6(code: &str, detail: String) -> MchdStepResult {
    MchdStepResult {
        step: 6,
        name: "sub_delegation_chain".to_owned(),
        passed: false,
        code: code.to_owned(),
        detail,
    }
}

fn evaluate_step6_delegation_chain(
    req: &MchdValidationRequest,
    parsed: &ParsedEmchd,
    step1_signer: Option<&crate::gost_verify::GostSubjectIdentity>,
    t_precheck: i64,
    t_tsp: i64,
    t_tsp_unix: u64,
) -> MchdStepResult {
    if !parsed.sub_delegation_flag && req.delegation_chain.is_empty() {
        return MchdStepResult {
            step: 6,
            name: "sub_delegation_chain".to_owned(),
            passed: true,
            code: "OK".to_owned(),
            detail: "direct MChD (depth 0, no sub-delegation)".to_owned(),
        };
    }

    if req.delegation_chain.len() > MAX_DELEGATION_DEPTH {
        return fail_step6(
            "MCHD_DELEGATION_DEPTH_EXCEEDED",
            format!(
                "sub-delegation depth {} exceeds Art. 187 GK RF ceiling {MAX_DELEGATION_DEPTH}",
                req.delegation_chain.len()
            ),
        );
    }

    if parsed.sub_delegation_flag && req.delegation_chain.is_empty() {
        return fail_step6(
            "MCHD_MISSING_PARENT_CHAIN",
            "sub-delegated MChD requires verifiable parent chain".to_owned(),
        );
    }

    // Art. 187 GK RF: sub-delegation requires notary UKEP.
    let leaf_notarized = step1_signer.is_some_and(is_notary_signer);
    if parsed.sub_delegation_flag && !leaf_notarized {
        return fail_step6(
            "MCHD_NOTARY_UKEP_REQUIRED",
            "sub-delegation requires notary UKEP (Art. 187 GK RF)".to_owned(),
        );
    }

    let req_code = req.required_authority_code.trim();
    let chain_len = req.delegation_chain.len();
    let mut prev_child: &ParsedEmchd = parsed;
    let mut parsed_parents: Vec<ParsedEmchd> = Vec::with_capacity(chain_len);

    // Pre-parse all parents so we can hold references cleanly during link-by-link validation.
    for (idx, link) in req.delegation_chain.iter().enumerate() {
        let Ok(parent) = parse_emchd_xml(&link.xml_bytes) else {
            return fail_step6(
                "MCHD_PARENT_XML_INVALID",
                format!("parent delegation link #{idx} XML is malformed"),
            );
        };
        match parent.format_version.as_deref() {
            Some("003" | "EMCHD_1" | "003.00") => {}
            other => {
                return fail_step6(
                    "MCHD_PARENT_XML_INVALID",
                    format!("parent delegation link #{idx} has unsupported format {other:?}"),
                );
            }
        }
        let Some(p_guid) = parent.guid_36.as_deref() else {
            return fail_step6(
                "MCHD_PARENT_XML_INVALID",
                format!("parent delegation link #{idx} missing 36-char GUID"),
            );
        };
        if !is_valid_uuid_36(p_guid) {
            return fail_step6(
                "MCHD_PARENT_XML_INVALID",
                format!("parent delegation link #{idx} has invalid GUID '{p_guid}'"),
            );
        }
        parsed_parents.push(parent);
    }

    for (idx, (link, parent)) in req
        .delegation_chain
        .iter()
        .zip(parsed_parents.iter())
        .enumerate()
    {
        let is_root_parent = idx + 1 == chain_len;

        // 1. Verify parent GOST UKEP signature & certificate chain at T_sig.
        let Ok(verified) = verify_cades_bes_detached(&link.xml_bytes, &link.detached_sig_der)
        else {
            return fail_step6(
                "MCHD_PARENT_SIG_INVALID",
                format!("parent delegation link #{idx} has invalid GOST UKEP"),
            );
        };
        let Ok(parent_signer_id) = verify_cert_chain_gost(
            &verified.signer_cert_der,
            &req.intermediates_der,
            &req.trusted_roots_der,
            t_tsp_unix,
        ) else {
            return fail_step6(
                "MCHD_PARENT_CHAIN_UNTRUSTED",
                format!(
                    "parent delegation link #{idx} certificate invalid or not anchored in trusted roots at T_sig"
                ),
            );
        };

        // 2. Verify parent signer authorization (root principal match vs intermediate notary UKEP).
        if is_root_parent {
            let cert_inn = parent_signer_id
                .inn_ul
                .as_deref()
                .or(parent_signer_id.inn_fl.as_deref())
                .unwrap_or("");
            let xml_inn = parent.principal_inn.as_deref().unwrap_or("");
            let ogrn_ok = match (
                parent_signer_id.ogrn.as_deref(),
                parent.principal_ogrn.as_deref(),
            ) {
                (Some(c), Some(x)) => c == x,
                _ => true,
            };
            if xml_inn.is_empty() || cert_inn != xml_inn || !ogrn_ok {
                return fail_step6(
                    "MCHD_PARENT_PRINCIPAL_MISMATCH",
                    format!(
                        "root parent link #{idx} UKEP signer INN='{cert_inn}' does not match <СведДовер> INN='{xml_inn}'"
                    ),
                );
            }
        } else if !link.notarized || !is_notary_signer(&parent_signer_id) {
            return fail_step6(
                "MCHD_NOTARY_UKEP_REQUIRED",
                format!(
                    "intermediate delegation link #{idx} lacks verified notary UKEP certification"
                ),
            );
        }

        // 3. Verify parent grants sub-delegation right (Art. 187 GK RF).
        if !parent.can_sub_delegate {
            return fail_step6(
                "MCHD_PARENT_NO_DELEGATION_RIGHT",
                format!("parent delegation link #{idx} does not grant right of sub-delegation"),
            );
        }
        if idx > 0 && !parent.can_subsequent_sub_delegate {
            return fail_step6(
                "MCHD_PARENT_NO_DELEGATION_RIGHT",
                format!(
                    "parent delegation link #{idx} permits only single sub-delegation, not subsequent sub-delegation"
                ),
            );
        }

        // 4. Verify GUID reference & participant linkage between child and parent.
        if let Some(ref expected_parent_guid) = prev_child.parent_guid_36
            && parent.guid_36.as_deref() != Some(expected_parent_guid.as_str())
        {
            return fail_step6(
                "MCHD_PARENT_GUID_MISMATCH",
                format!(
                    "child НомПредДовер='{expected_parent_guid}' does not match parent link #{idx} GUID {:?}",
                    parent.guid_36
                ),
            );
        }
        if is_root_parent
            && let Some(ref expected_root_guid) = parsed.root_guid_36
            && parent.guid_36.as_deref() != Some(expected_root_guid.as_str())
        {
            return fail_step6(
                "MCHD_PARENT_GUID_MISMATCH",
                format!(
                    "child НомКорнДовер='{expected_root_guid}' does not match root parent GUID {:?}",
                    parent.guid_36
                ),
            );
        }

        let parent_rep_inn = parent.rep_inn_fl.as_deref().unwrap_or("").trim();
        let parent_rep_snils = normalize_digits(parent.rep_snils.as_deref().unwrap_or(""));
        let linked_by_delegator_block =
            if prev_child.delegator_inn_fl.is_some() || prev_child.delegator_snils.is_some() {
                let d_inn_ok = prev_child
                    .delegator_inn_fl
                    .as_deref()
                    .is_some_and(|d| !parent_rep_inn.is_empty() && d.trim() == parent_rep_inn);
                let d_snils_ok = match prev_child.delegator_snils.as_deref() {
                    Some(ds) => {
                        !parent_rep_snils.is_empty() && normalize_digits(ds) == parent_rep_snils
                    }
                    None => true,
                };
                let principal_ok =
                    prev_child.principal_inn.as_deref() == parent.principal_inn.as_deref();
                d_inn_ok && d_snils_ok && principal_ok
            } else {
                // Child lists the sub-delegator directly in <СведДовер>.
                let child_delegator_inn = prev_child.principal_inn.as_deref().unwrap_or("").trim();
                let inn_link = !parent_rep_inn.is_empty() && child_delegator_inn == parent_rep_inn;
                let snils_link = match prev_child.principal_snils.as_deref() {
                    Some(cs) => {
                        !parent_rep_snils.is_empty() && normalize_digits(cs) == parent_rep_snils
                    }
                    None => true,
                };
                inn_link && snils_link
            };

        if !linked_by_delegator_block {
            return fail_step6(
                "MCHD_PARENT_PARTICIPANT_MISMATCH",
                format!(
                    "parent link #{idx} representative (INN='{parent_rep_inn}', SNILS='{parent_rep_snils}') does not match child's delegator"
                ),
            );
        }

        // 5. Verify authority codes: parent must hold required authority AND every child authority.
        if !req_code.is_empty()
            && !parent
                .authority_codes
                .iter()
                .any(|c| c.eq_ignore_ascii_case(req_code))
        {
            return fail_step6(
                "MCHD_PARENT_AUTHORITY_MISMATCH",
                format!(
                    "parent delegation link #{idx} does not grant required authority '{req_code}'"
                ),
            );
        }
        for child_auth in &prev_child.authority_codes {
            if !parent
                .authority_codes
                .iter()
                .any(|p| p.eq_ignore_ascii_case(child_auth))
            {
                return fail_step6(
                    "MCHD_PARENT_AUTHORITY_MISMATCH",
                    format!(
                        "child delegates authority '{child_auth}' not present in parent link #{idx}"
                    ),
                );
            }
        }

        // 6. Verify monetary limit narrowing across delegation chain.
        if let Some(parent_limit) = parent.max_amount_minor_i64 {
            if let Some(deal) = req.deal_amount_minor_i64
                && deal > parent_limit
            {
                return fail_step6(
                    "MCHD_PARENT_AMOUNT_LIMIT_EXCEEDED",
                    format!("deal amount {deal} exceeds parent link #{idx} limit {parent_limit}"),
                );
            }
            match prev_child.max_amount_minor_i64 {
                Some(child_limit) if child_limit <= parent_limit => {}
                other => {
                    return fail_step6(
                        "MCHD_PARENT_AMOUNT_LIMIT_EXCEEDED",
                        format!(
                            "child monetary limit {other:?} exceeds parent link #{idx} limit {parent_limit}"
                        ),
                    );
                }
            }
        }

        // 7. Verify parent temporal validity at [t_precheck, T_tsp] and Art. 187 §4 GK RF term bound.
        let (Some(p_from), Some(p_to)) = (parent.valid_from_utc, parent.valid_to_utc) else {
            return fail_step6(
                "MCHD_PARENT_MISSING_DATES",
                format!("parent delegation link #{idx} missing validity dates"),
            );
        };
        if t_precheck < p_from || t_tsp > p_to {
            return fail_step6(
                "MCHD_PARENT_EXPIRED_OR_NOT_YET_VALID",
                format!(
                    "parent delegation link #{idx} validity [{p_from}, {p_to}] does not cover [{t_precheck}, {t_tsp}]"
                ),
            );
        }
        if let (Some(c_from), Some(c_to)) = (prev_child.valid_from_utc, prev_child.valid_to_utc)
            && (c_from < p_from || c_to > p_to)
        {
            return fail_step6(
                "MCHD_SUBDELEGATION_EXCEEDS_PARENT_TERM",
                format!(
                    "sub-delegated MChD term [{c_from}, {c_to}] exceeds parent link #{idx} term [{p_from}, {p_to}] (Art. 187 §4 GK RF)"
                ),
            );
        }

        // 8. Check optional per-parent CPRR revocation status at [t_precheck, T_tsp].
        if let Some(ref p_cprr) = link.cprr_evidence {
            let mut p_hold = None;
            match evaluate_step4_temporal(parent, t_precheck, t_tsp, p_cprr, &mut p_hold) {
                Ok(res) if res.passed => {}
                Ok(res) => {
                    return fail_step6(
                        "MCHD_PARENT_REVOKED_OR_HOLD",
                        format!(
                            "parent link #{idx} CPRR check failed: {} ({})",
                            res.code, res.detail
                        ),
                    );
                }
                Err(err) => {
                    return fail_step6(
                        "MCHD_PARENT_REVOKED_OR_HOLD",
                        format!("parent link #{idx} CPRR error: {err}"),
                    );
                }
            }
        }

        prev_child = parent;
    }

    MchdStepResult {
        step: 6,
        name: "sub_delegation_chain".to_owned(),
        passed: true,
        code: "OK".to_owned(),
        detail: format!(
            "sub-delegation chain of depth {} verified (participants, delegation rights, authorities, limits, terms, notary UKEP)",
            req.delegation_chain.len()
        ),
    }
}

fn parse_emchd_xml(raw: &[u8]) -> Result<ParsedEmchd, CryptoGostError> {
    if raw.is_empty() {
        return Err(CryptoGostError::MchdValidationFailed(
            "empty EMCHD_1 XML".to_owned(),
        ));
    }
    let xml_str = match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(_) => {
            let (cow, had_err) = WINDOWS_1251.decode_without_bom_handling(raw);
            if had_err {
                return Err(CryptoGostError::MchdValidationFailed(
                    "EMCHD_1 XML is neither valid UTF-8 nor windows-1251".to_owned(),
                ));
            }
            cow.into_owned()
        }
    };

    let upper = xml_str.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err(CryptoGostError::MchdValidationFailed(
            "DOCTYPE/ENTITY forbidden in EMCHD_1 XML".to_owned(),
        ));
    }

    let mut reader = Reader::from_str(&xml_str);
    reader.config_mut().trim_text(true);

    let mut out = ParsedEmchd::default();
    let mut stack: Vec<String> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                process_emchd_tag(e, &mut stack, &mut out, false)?;
            }
            Ok(Event::Empty(ref e)) => {
                process_emchd_tag(e, &mut stack, &mut out, true)?;
            }
            Ok(Event::End(_)) => {
                let _ = stack.pop();
            }
            Ok(Event::DocType(_)) => {
                return Err(CryptoGostError::MchdValidationFailed(
                    "DOCTYPE forbidden in EMCHD_1 XML".to_owned(),
                ));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => {
                return Err(CryptoGostError::MchdValidationFailed(format!(
                    "malformed EMCHD_1 XML: {err}"
                )));
            }
        }
    }

    Ok(out)
}

fn process_emchd_tag(
    e: &quick_xml::events::BytesStart<'_>,
    stack: &mut Vec<String>,
    out: &mut ParsedEmchd,
    is_empty: bool,
) -> Result<(), CryptoGostError> {
    let name_binding = e.name();
    let raw_tag = std::str::from_utf8(name_binding.as_ref()).map_err(|err| {
        CryptoGostError::MchdValidationFailed(format!("invalid UTF-8 XML tag: {err}"))
    })?;
    let tag = raw_tag.rsplit_once(':').map_or(raw_tag, |(_, local)| local);
    stack.push(tag.to_owned());

    let in_principal = stack.iter().any(|s| s == "СведДовер");
    let in_delegator = stack
        .iter()
        .any(|s| s == "СведПерДов" || s == "СведПередов");
    let in_rep = stack.iter().any(|s| s == "СведУпПред");
    let in_auth = stack.iter().any(|s| s == "СведПолн");
    if in_delegator {
        out.sub_delegation_flag = true;
    }

    for attr_res in e.attributes() {
        let attr = attr_res.map_err(|err| {
            CryptoGostError::MchdValidationFailed(format!("malformed EMCHD_1 attribute: {err}"))
        })?;
        let raw_k = std::str::from_utf8(attr.key.as_ref()).map_err(|err| {
            CryptoGostError::MchdValidationFailed(format!("invalid UTF-8 attribute name: {err}"))
        })?;
        let k = raw_k.rsplit_once(':').map_or(raw_k, |(_, local)| local);
        let v = attr
            .unescape_value()
            .map_err(|err| {
                CryptoGostError::MchdValidationFailed(format!("invalid attribute value: {err}"))
            })?
            .into_owned();

        match k {
            "ВерсФорм" | "Формат" => {
                out.format_version = Some(v);
            }
            "НомДовер" | "ВнНомДовер" if out.guid_36.is_none() || k == "НомДовер" =>
            {
                out.guid_36 = Some(v);
            }
            "НомПредДовер" => {
                out.parent_guid_36 = Some(v);
                out.sub_delegation_flag = true;
            }
            "НомКорнДовер" => {
                out.root_guid_36 = Some(v);
                out.sub_delegation_flag = true;
            }
            "ДатаВыдДовер" | "ДатаНач" => {
                out.valid_from_utc = Some(parse_utc_iso_or_date(&v, false)?);
            }
            "СрокДейст" | "ДатаКон" => {
                out.valid_to_utc = Some(parse_utc_iso_or_date(&v, true)?);
            }
            "ПрПередов" => {
                if v == "1" || v.eq_ignore_ascii_case("true") {
                    out.sub_delegation_flag = true;
                } else if v == "2" {
                    out.can_sub_delegate = true;
                } else if v == "3" {
                    out.can_sub_delegate = true;
                    out.can_subsequent_sub_delegate = true;
                }
            }
            "ПризнПередов" => {
                if v == "1" || v.eq_ignore_ascii_case("true") {
                    out.sub_delegation_flag = true;
                }
            }
            "ПравоПередов" | "ПризнПраваПередов" => {
                if v == "1" || v == "3" || v.eq_ignore_ascii_case("true") {
                    out.can_sub_delegate = true;
                    out.can_subsequent_sub_delegate = true;
                } else if v == "2" {
                    out.can_sub_delegate = true;
                } else if v == "0" || v.eq_ignore_ascii_case("false") {
                    out.can_sub_delegate = false;
                    out.can_subsequent_sub_delegate = false;
                }
            }
            "ИННЮЛ" | "ИННФЛ" | "ИНН" => {
                if in_delegator && out.delegator_inn_fl.is_none() {
                    out.delegator_inn_fl = Some(v);
                } else if in_principal && out.principal_inn.is_none() {
                    out.principal_inn = Some(v);
                } else if in_rep && out.rep_inn_fl.is_none() {
                    out.rep_inn_fl = Some(v);
                }
            }
            "ОГРН" | "ОГРНИП" if in_principal => {
                out.principal_ogrn = Some(v);
            }
            "СНИЛС" => {
                if in_delegator && out.delegator_snils.is_none() {
                    out.delegator_snils = Some(v);
                } else if in_principal && out.principal_snils.is_none() {
                    out.principal_snils = Some(v);
                } else if in_rep {
                    out.rep_snils = Some(v);
                }
            }
            "КодПолн" if in_auth => {
                out.authority_codes.push(v);
            }
            "МаксСуммКоп" => {
                let parsed_kopecks: i64 = v.trim().parse().map_err(|_| {
                    CryptoGostError::MchdValidationFailed(format!("invalid МаксСуммКоп '{v}'"))
                })?;
                out.max_amount_minor_i64 = Some(parsed_kopecks);
            }
            _ => {}
        }
    }

    if is_empty {
        let _ = stack.pop();
    }
    Ok(())
}

fn normalize_digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

fn is_valid_uuid_36(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (idx, &ch) in b.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Deterministic UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`) or date-only (`YYYY-MM-DD`) parser to Unix
/// epoch seconds (zero external timezone crates, exact Gregorian civil-to-days formula).
fn parse_utc_iso_or_date(raw: &str, date_only_end_of_day: bool) -> Result<i64, CryptoGostError> {
    let s = raw.trim();
    if s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' {
        let year: i64 = s[0..4].parse().map_err(|_| bad_ts(raw))?;
        let month: u32 = s[5..7].parse().map_err(|_| bad_ts(raw))?;
        let day: u32 = s[8..10].parse().map_err(|_| bad_ts(raw))?;
        let days = civil_to_days(year, month, day)?;
        let sec = if date_only_end_of_day { 86_399 } else { 0 };
        return Ok(days * 86_400 + sec);
    }
    let b = s.as_bytes();
    if b.len() == 20
        && b[4] == b'-'
        && b[7] == b'-'
        && (b[10] == b'T' || b[10] == b't')
        && b[13] == b':'
        && b[16] == b':'
        && (b[19] == b'Z' || b[19] == b'z')
    {
        let year: i64 = s[0..4].parse().map_err(|_| bad_ts(raw))?;
        let month: u32 = s[5..7].parse().map_err(|_| bad_ts(raw))?;
        let day: u32 = s[8..10].parse().map_err(|_| bad_ts(raw))?;
        let hour: i64 = s[11..13].parse().map_err(|_| bad_ts(raw))?;
        let min: i64 = s[14..16].parse().map_err(|_| bad_ts(raw))?;
        let sec: i64 = s[17..19].parse().map_err(|_| bad_ts(raw))?;
        if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=59).contains(&sec) {
            return Err(bad_ts(raw));
        }
        let days = civil_to_days(year, month, day)?;
        return Ok(days * 86_400 + hour * 3_600 + min * 60 + sec);
    }
    Err(bad_ts(raw))
}

fn bad_ts(raw: &str) -> CryptoGostError {
    CryptoGostError::InvalidInput(format!("invalid UTC ISO-8601 timestamp '{raw}'"))
}

/// Howard Hinnant's exact proleptic Gregorian calendar algorithm (`1970-01-01 -> 0`).
fn civil_to_days(year: i64, month: u32, day: u32) -> Result<i64, CryptoGostError> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(CryptoGostError::InvalidInput(format!(
            "invalid calendar date {year}-{month:02}-{day:02}"
        )));
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Ok(era * 146_097 + doe - 719_468)
}
