//! RU 152-FZ policy facade over [`erp_sdk_org::pii_vault::ledger_sanitizer`].

use std::sync::Arc;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
pub use erp_sdk_org::pii_vault::ledger_sanitizer::{
    LedgerSanitizerPolicy, PII_LEAK_VIOLATION_CODE, PiiLeakFinding,
    PiiLedgerSanitizerMiddleware as SdkPiiLedgerSanitizerMiddleware,
    sanitize_command_envelope_with_policy,
};

use crate::pii_vault::blind_index::{
    is_valid_inn_12_digits, is_valid_luhn_digits, is_valid_snils_digits,
};

/// Russian 152-FZ policy plugging surrogate naming, sole-proprietor INN exemption,
/// and RU/Cyrillic PII detectors into [`SdkPiiLedgerSanitizerMiddleware`].
#[derive(Debug, Default, Clone, Copy)]
pub struct RuLedgerSanitizerPolicy;

impl LedgerSanitizerPolicy for RuLedgerSanitizerPolicy {
    fn person_surrogate_name(&self, party_id: &str) -> String {
        format!("Физлицо #{party_id}")
    }

    fn is_exempt_public_tax_id_field(&self, key: &str, is_sole_proprietor_ctx: bool) -> bool {
        is_sole_proprietor_ctx
            && matches!(
                key,
                "inn" | "counterpartyInn" | "soleProprietorInn" | "taxRegistrationId" | "egripInn"
            )
    }

    fn scan_text(&self, input: &str, allow_public_tax_id: bool) -> Vec<&'static str> {
        scan_text_for_raw_pii(input, allow_public_tax_id)
    }

    fn invalid_payload_code(&self) -> &str {
        "aifina.validation.invalid_payload"
    }
}

/// Shared [`CommandBus`] middleware blocking raw RU PII from ledger/document/audit writes
/// and enforcing `Физлицо #<party_id>` surrogate naming for `party_party(kind = 'person')`.
pub struct PiiLedgerSanitizerMiddleware {
    inner: SdkPiiLedgerSanitizerMiddleware,
}

impl PiiLedgerSanitizerMiddleware {
    /// Wraps an inner [`CommandBus`] with zero-ledger RU PII sanitization.
    #[must_use]
    pub fn new(inner: Arc<dyn CommandBus>) -> Self {
        Self {
            inner: SdkPiiLedgerSanitizerMiddleware::new(inner, Arc::new(RuLedgerSanitizerPolicy)),
        }
    }
}

impl CommandBus for PiiLedgerSanitizerMiddleware {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.inner.dispatch(ctx, cmd)
    }
}

/// Enforces `party_party.name = "Физлицо #<party_id>"` and scans EVERY field in `cmd.payload`
/// using [`RuLedgerSanitizerPolicy`].
pub fn sanitize_command_envelope(cmd: &mut CommandEnvelope) -> Result<(), ProblemDetails> {
    sanitize_command_envelope_with_policy(cmd, &RuLedgerSanitizerPolicy)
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
