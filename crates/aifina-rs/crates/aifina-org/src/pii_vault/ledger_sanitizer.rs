//! `PiiLedgerSanitizerMiddleware` (`INV-PII-ZERO-LEDGER`, `L16`, `ADR-013`).
//!
//! Wraps the shared [`aifina_ports::CommandBus`] to enforce BEFORE any database or audit write:
//! 1. `party_party` with `kind = "person"` MUST persist `name = "Физлицо #<party_id>"` (raw FIO
//!    is stripped from `party_party.name` and isolated in `pii_vault_cipher`).
//! 2. Free-text fields (`description`, `memo`, `reason`, `comment`, `note`, `narration`, `purpose`)
//!    are scanned for raw RF passports, `SNILS mod 101`, 12-digit FL INNs (exempting explicit
//!    sole-proprietor EGRIP counterparty INN fields), Luhn card PANs, `40817*`/`40820*` personal
//!    accounts, and Cyrillic FIO triplets.
//! 3. Any detected leak is rejected with RFC 9457 `HTTP 422` (`violations[].code =
//!    "pii_raw_leak_in_ledger_forbidden"`) **without echoing the leaking PII value**.

use std::sync::Arc;

use aifina_core::{ProblemDetails, ProblemViolation, TenantCtx};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use serde_json::Value;

use crate::pii_vault::blind_index::{
    is_valid_inn_12_digits, is_valid_luhn_digits, is_valid_snils_digits,
};

/// Canonical machine violation code for raw PII rejected before ledger/audit persistence.
pub const PII_LEAK_VIOLATION_CODE: &str = "pii_raw_leak_in_ledger_forbidden";

/// Detected raw PII leak finding (strictly without echoing the raw sensitive value!).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiiLeakFinding {
    /// JSON field path where the leak was found.
    pub field: String,
    /// Stable PII class tag (`rf_passport`, `snils`, `inn_fl_12`, `card_pan`, `account_fl`, `fio`).
    pub kind: &'static str,
}

/// Shared [`CommandBus`] middleware blocking raw PII from entering ledger/document/audit writes
/// and enforcing `Физлицо #<party_id>` surrogate naming for `party_party(kind = 'person')`.
pub struct PiiLedgerSanitizerMiddleware {
    inner: Arc<dyn CommandBus>,
}

impl PiiLedgerSanitizerMiddleware {
    /// Wraps an inner [`CommandBus`] with zero-ledger PII sanitization.
    #[must_use]
    pub fn new(inner: Arc<dyn CommandBus>) -> Self {
        Self { inner }
    }
}

impl CommandBus for PiiLedgerSanitizerMiddleware {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        mut cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            sanitize_command_envelope(&mut cmd)?;
            self.inner.dispatch(ctx, cmd).await
        })
    }
}

/// Enforces `party_party.name = "Физлицо #<party_id>"` when `kind == "person"` and scans
/// all free-text fields in `cmd.payload` for raw PII before any write executes.
pub fn sanitize_command_envelope(cmd: &mut CommandEnvelope) -> Result<(), ProblemDetails> {
    if is_party_upsert_command(&cmd.command_key) {
        enforce_person_party_surrogate(&mut cmd.payload)?;
    }

    // Vault-scoped subject creation carries encrypted/vault-bound PII inside its dedicated
    // `piiPayload` object; free-text ledger/audit fields outside `piiPayload` are still scanned!
    let skip_subtree =
        if cmd.command_key.starts_with("pii.") || is_party_upsert_command(&cmd.command_key) {
            Some("piiPayload")
        } else {
            None
        };

    let mut findings = Vec::new();
    let is_sole_proprietor_ctx = payload_is_sole_proprietor(&cmd.payload);
    scan_json_value(
        &cmd.payload,
        "",
        skip_subtree,
        is_sole_proprietor_ctx,
        &mut findings,
    );

    if !findings.is_empty() {
        let mut problem = ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "raw personal data is forbidden in ledger, document, and audit text fields; reference pii_subject_id instead",
        )
        .with_status(422);
        problem.violations = findings
            .into_iter()
            .map(|f| ProblemViolation {
                field: f.field,
                code: PII_LEAK_VIOLATION_CODE.to_owned(),
                message: format!(
                    "detected forbidden raw PII class '{}' in non-vault field (value redacted)",
                    f.kind
                ),
            })
            .collect();
        return Err(problem);
    }

    Ok(())
}

fn is_party_upsert_command(command_key: &str) -> bool {
    matches!(
        command_key,
        "org.party.upsert" | "party.upsert" | "party.create"
    )
}

fn payload_is_sole_proprietor(payload: &Value) -> bool {
    payload
        .get("kind")
        .or_else(|| payload.get("partyKind"))
        .and_then(Value::as_str)
        .is_some_and(|k| k.eq_ignore_ascii_case("sole_proprietor"))
}

/// Enforces `name = "Физлицо #<party_id>"` for `party_party` payloads with `kind == "person"`.
pub(crate) fn enforce_person_party_surrogate(payload: &mut Value) -> Result<(), ProblemDetails> {
    let Some(obj) = payload.as_object_mut() else {
        return Ok(());
    };
    let is_person = obj
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|k| k.eq_ignore_ascii_case("person"));
    if !is_person {
        return Ok(());
    }
    let party_id = obj
        .get("partyId")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "person party requires partyId (pty_...) to construct surrogate name",
            )
            .with_status(422)
        })?;
    let surrogate = format!("Физлицо #{party_id}");
    obj.insert("name".to_owned(), Value::String(surrogate.clone()));
    obj.insert("nameSortKey".to_owned(), Value::String(surrogate));
    Ok(())
}

fn is_egrip_sole_proprietor_inn_field(key: &str, is_sole_proprietor_ctx: bool) -> bool {
    is_sole_proprietor_ctx
        && matches!(
            key,
            "inn" | "counterpartyInn" | "soleProprietorInn" | "taxRegistrationId" | "egripInn"
        )
}

fn is_always_scanned_text_key(key: &str) -> bool {
    matches!(
        key,
        "description"
            | "memo"
            | "reason"
            | "comment"
            | "note"
            | "notes"
            | "narration"
            | "purpose"
            | "paymentPurpose"
            | "breakGlassReason"
            | "text"
            | "title"
            | "name"
    )
}

fn scan_json_value(
    value: &Value,
    path: &str,
    skip_subtree: Option<&str>,
    is_sole_proprietor_ctx: bool,
    out: &mut Vec<PiiLeakFinding>,
) {
    match value {
        Value::Object(map) => {
            let local_sp = is_sole_proprietor_ctx || payload_is_sole_proprietor(value);
            for (k, v) in map {
                if skip_subtree == Some(k.as_str()) {
                    continue;
                }
                let child_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if let Value::String(s) = v {
                    let allow_inn_12 = is_egrip_sole_proprietor_inn_field(k, local_sp);
                    if is_always_scanned_text_key(k) || !allow_inn_12 {
                        for kind in scan_text_for_raw_pii(s, allow_inn_12) {
                            out.push(PiiLeakFinding {
                                field: child_path.clone(),
                                kind,
                            });
                        }
                    }
                } else {
                    scan_json_value(v, &child_path, skip_subtree, local_sp, out);
                }
            }
        }
        Value::Array(arr) => {
            for (idx, item) in arr.iter().enumerate() {
                let child_path = format!("{path}[{idx}]");
                if let Value::String(s) = item {
                    for kind in scan_text_for_raw_pii(s, false) {
                        out.push(PiiLeakFinding {
                            field: child_path.clone(),
                            kind,
                        });
                    }
                } else {
                    scan_json_value(item, &child_path, skip_subtree, is_sole_proprietor_ctx, out);
                }
            }
        }
        Value::String(s) => {
            for kind in scan_text_for_raw_pii(s, false) {
                out.push(PiiLeakFinding {
                    field: path.to_owned(),
                    kind,
                });
            }
        }
        _ => {}
    }
}

/// Scans `input` for raw RF passports, `SNILS mod 101`, 12-digit FL INNs (unless
/// `allow_sole_proprietor_inn_12`), Luhn card PANs, `40817*`/`40820*` personal accounts,
/// and Cyrillic FIO triplets (`Фамилия Имя Отчество`).
#[must_use]
pub fn scan_text_for_raw_pii(input: &str, allow_sole_proprietor_inn_12: bool) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            continue;
        }

        let run_start = i;
        let mut digits = [0u8; 32];
        let mut d_len = 0usize;
        let mut sep_count = 0usize;
        let mut j = i;
        let mut last_digit_end = i;

        while j < bytes.len() && d_len < 32 {
            let b = bytes[j];
            if b.is_ascii_digit() {
                digits[d_len] = b - b'0';
                d_len += 1;
                j += 1;
                last_digit_end = j;
            } else if (b == b' ' || b == b'-' || b == b':')
                && j + 1 < bytes.len()
                && bytes[j + 1].is_ascii_digit()
            {
                sep_count += 1;
                j += 1;
            } else {
                break;
            }
        }

        if last_digit_end < bytes.len() && bytes[last_digit_end].is_ascii_alphabetic() {
            i = last_digit_end + 1;
            continue;
        }

        let span = &input[run_start..last_digit_end];
        let slice = &digits[..d_len];
        let detected = classify_digit_run(
            slice,
            sep_count,
            span,
            input,
            run_start,
            allow_sole_proprietor_inn_12,
        );
        if let Some(tag) = detected {
            if !kinds.contains(&tag) {
                kinds.push(tag);
            }
            i = last_digit_end;
        } else {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
    }

    if contains_cyrillic_fio_triplet(input) && !kinds.contains(&"fio") {
        kinds.push("fio");
    }

    kinds
}

fn classify_digit_run(
    digits: &[u8],
    sep_count: usize,
    span: &str,
    full_input: &str,
    run_start: usize,
    allow_sole_proprietor_inn_12: bool,
) -> Option<&'static str> {
    if digits.len() == 20 && sep_count == 0 {
        if span.starts_with("40817") || span.starts_with("40820") {
            return Some("account_fl");
        }
        return None;
    }

    if digits.len() == 10 {
        if sep_count == 0 {
            if has_passport_prefix(full_input, run_start) {
                return Some("rf_passport");
            }
            return None;
        }
        if is_formatted_rf_passport(span) {
            return Some("rf_passport");
        }
        return None;
    }

    if digits.len() == 11 && is_valid_snils_digits(digits) {
        return Some("snils");
    }

    if digits.len() == 12 && sep_count == 0 && is_valid_inn_12_digits(digits) {
        if allow_sole_proprietor_inn_12 {
            return None;
        }
        return Some("inn_fl_12");
    }

    if (13..=19).contains(&digits.len()) && is_valid_luhn_digits(digits) {
        return Some("card_pan");
    }

    None
}

fn is_formatted_rf_passport(span: &str) -> bool {
    let b = span.as_bytes();
    match b.len() {
        11 => matches!(b[4], b' ' | b'-' | b':'),
        12 => matches!(b[2], b' ' | b'-') && matches!(b[5], b' ' | b'-'),
        _ => false,
    }
}

fn has_passport_prefix(full_input: &str, run_start: usize) -> bool {
    let mut start = run_start.saturating_sub(40);
    while start > 0 && !full_input.is_char_boundary(start) {
        start -= 1;
    }
    let ctx = full_input[start..run_start].to_lowercase();
    ctx.contains("паспорт") || ctx.contains("passport") || ctx.contains("серия")
}

fn is_capitalized_cyrillic_word(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !is_cyrillic_upper(first) {
        return false;
    }
    let rest: Vec<char> = chars.collect();
    rest.len() >= 2 && rest.iter().all(|&c| is_cyrillic_lower(c) || c == '-')
}

fn is_cyrillic_upper(c: char) -> bool {
    ('\u{0410}'..='\u{042F}').contains(&c) || c == '\u{0401}'
}

fn is_cyrillic_lower(c: char) -> bool {
    ('\u{0430}'..='\u{044F}').contains(&c) || c == '\u{0451}'
}

fn has_patronymic_suffix(word: &str) -> bool {
    let low = word.to_lowercase();
    [
        "ович",
        "евич",
        "ич",
        "овна",
        "евна",
        "ична",
        "инична",
        "овича",
        "евича",
        "овны",
        "евны",
        "овичу",
        "евичу",
        "овне",
        "евне",
    ]
    .iter()
    .any(|suf| low.ends_with(suf) && low.chars().count() >= 5)
}

fn contains_cyrillic_fio_triplet(input: &str) -> bool {
    let words: Vec<&str> = input
        .split(|c: char| !c.is_alphabetic() && c != '-')
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() < 3 {
        return false;
    }
    for win in words.windows(3) {
        if is_capitalized_cyrillic_word(win[0])
            && is_capitalized_cyrillic_word(win[1])
            && is_capitalized_cyrillic_word(win[2])
            && has_patronymic_suffix(win[2])
        {
            return true;
        }
    }
    false
}
