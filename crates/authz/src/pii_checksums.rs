//! Linear structured-PII scanner and checksum validators (`INN FL 12`, `SNILS mod 101`,
//! `RF passport`, `Luhn PAN`, personal accounts vs corporate `INN 10` and `40702*`).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PiiTag {
    Person,
    InnFl,
    Snils,
    Passport,
    CardPan,
    AccountFl,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SpanMatch {
    pub start: usize,
    pub end: usize,
    pub tag: PiiTag,
}

pub(crate) fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub(crate) fn scan_structured_pii(input: &str, start: usize, out: &mut Vec<SpanMatch>) {
    let bytes = input.as_bytes();
    let mut i = start;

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
        let mut candidate = None;

        while j < bytes.len() && d_len < 32 {
            let b = bytes[j];
            if b.is_ascii_digit() {
                digits[d_len] = b - b'0';
                d_len += 1;
                j += 1;
                if bytes.get(j).is_none_or(|b| !b.is_ascii_alphanumeric())
                    && let Some(tag) = classify_digit_run(
                        &digits[..d_len],
                        sep_count,
                        &input[run_start..j],
                        input,
                        run_start,
                    )
                {
                    candidate = Some(SpanMatch {
                        start: run_start,
                        end: j,
                        tag,
                    });
                }
            } else if (b == b' ' || b == b'-')
                && j + 1 < bytes.len()
                && bytes[j + 1].is_ascii_digit()
            {
                sep_count += 1;
                j += 1;
            } else {
                break;
            }
        }

        if let Some(span) = candidate {
            i = span.end;
            out.push(span);
        } else {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
}

fn classify_digit_run(
    digits: &[u8],
    sep_count: usize,
    span: &str,
    full_input: &str,
    run_start: usize,
) -> Option<PiiTag> {
    if digits.len() == 20 && sep_count == 0 {
        if matches!(&span[..5], "40802" | "40817" | "40820")
            || ("42301"..="42307").contains(&&span[..5])
        {
            return Some(PiiTag::AccountFl);
        }
        return None;
    }

    if digits.len() == 10 {
        if sep_count == 0 {
            if is_valid_inn_10(digits) && !has_passport_prefix(full_input, run_start) {
                return None;
            }
            if has_passport_prefix(full_input, run_start) {
                return Some(PiiTag::Passport);
            }
            return None;
        }
        if is_formatted_rf_passport(span) {
            return Some(PiiTag::Passport);
        }
        return None;
    }

    if digits.len() == 11 && is_valid_snils(digits) {
        return Some(PiiTag::Snils);
    }

    if digits.len() == 12 && sep_count == 0 && is_valid_inn_12(digits) {
        return Some(PiiTag::InnFl);
    }

    if (13..=19).contains(&digits.len()) && is_valid_luhn(digits) {
        return Some(PiiTag::CardPan);
    }

    None
}

fn is_formatted_rf_passport(span: &str) -> bool {
    let b = span.as_bytes();
    match b.len() {
        11 => b[4] == b' ' || b[4] == b'-',
        12 => (b[2] == b' ' || b[2] == b'-') && (b[5] == b' ' || b[5] == b'-'),
        _ => false,
    }
}

fn has_passport_prefix(full_input: &str, run_start: usize) -> bool {
    let prefix_start = floor_char_boundary(full_input, run_start.saturating_sub(32));
    let ctx = full_input[prefix_start..run_start].to_ascii_lowercase();
    ctx.contains("паспорт") || ctx.contains("passport") || ctx.contains("серия")
}

/// Validate the ten ASCII digits of a corporate identifier using the shared scanner.
pub fn valid_company_tax_id(raw: &str) -> bool {
    if raw.len() != 10 || !raw.bytes().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let mut digits = [0; 10];
    for (out, byte) in digits.iter_mut().zip(raw.bytes()) {
        *out = byte - b'0';
    }
    is_valid_inn_10(&digits)
}

fn is_valid_inn_10(d: &[u8]) -> bool {
    if d.len() != 10 {
        return false;
    }
    const W: [u32; 9] = [2, 4, 10, 3, 5, 9, 4, 6, 8];
    let sum: u32 = W.iter().zip(&d[..9]).map(|(w, x)| w * u32::from(*x)).sum();
    let check = ((sum % 11) % 10) as u8;
    d[9] == check
}

fn is_valid_inn_12(d: &[u8]) -> bool {
    if d.len() != 12 {
        return false;
    }
    const W1: [u32; 10] = [7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    const W2: [u32; 11] = [3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    let sum1: u32 = W1
        .iter()
        .zip(&d[..10])
        .map(|(w, x)| w * u32::from(*x))
        .sum();
    let c1 = ((sum1 % 11) % 10) as u8;
    if d[10] != c1 {
        return false;
    }
    let sum2: u32 = W2
        .iter()
        .zip(&d[..11])
        .map(|(w, x)| w * u32::from(*x))
        .sum();
    let c2 = ((sum2 % 11) % 10) as u8;
    d[11] == c2
}

fn is_valid_snils(d: &[u8]) -> bool {
    if d.len() != 11 {
        return false;
    }
    let base_num: u64 = d[..9].iter().fold(0u64, |acc, &x| acc * 10 + u64::from(x));
    if base_num <= 1_001_998 {
        return false;
    }
    let sum: u32 = d[..9]
        .iter()
        .enumerate()
        .map(|(idx, &x)| u32::from(x) * u32::try_from(9 - idx).unwrap_or(0))
        .sum();
    let expected = if sum < 100 {
        sum
    } else if sum == 100 || sum == 101 {
        0
    } else {
        let r = sum % 101;
        if r == 100 { 0 } else { r }
    };
    let actual = u32::from(d[9]) * 10 + u32::from(d[10]);
    actual == expected
}

fn is_valid_luhn(d: &[u8]) -> bool {
    if !(13..=19).contains(&d.len()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &digit in d.iter().rev() {
        let mut val = u32::from(digit);
        if double {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
        double = !double;
    }
    sum.is_multiple_of(10)
}
