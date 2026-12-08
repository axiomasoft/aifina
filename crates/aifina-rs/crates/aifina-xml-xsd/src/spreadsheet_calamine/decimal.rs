use super::*;

pub(super) fn decimal_to_cell_value(dec: Decimal) -> CellValue {
    let normalized = dec.normalize();
    let minor_units_i64 = normalized
        .checked_mul(Decimal::from(100))
        .filter(|scaled| scaled.fract().is_zero())
        .and_then(|scaled| i64::try_from(scaled).ok());
    CellValue::Decimal {
        decimal_str: normalized.to_string(),
        minor_units_i64,
    }
}

/// Maximum canonical decimal string length allowed when expanding exact scientific/high-precision
/// literals without rounding (`256` characters — prevents scientific-notation memory DoS).
const MAX_EXACT_DECIMAL_CHARS: usize = 256;

/// Canonicalizes a decimal or scientific numeric literal into an exact non-scientific decimal
/// string using pure integer/string manipulation (zero float arithmetic, zero silent rounding).
pub(super) fn canonicalize_decimal_literal(raw: &str) -> Result<String, XmlXsdError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "empty numeric literal".to_owned(),
        ));
    }
    let (negative, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };

    let (mantissa, exp): (&str, i64) = if let Some(e_idx) = rest.find(['e', 'E']) {
        let m = &rest[..e_idx];
        let exp_str = &rest[e_idx + 1..];
        if exp_str.is_empty() {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "invalid scientific numeric cell '{s}': empty exponent"
            )));
        }
        let parsed_exp: i64 = exp_str.parse().map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!(
                "invalid scientific exponent in numeric cell '{s}': {err}"
            ))
        })?;
        if parsed_exp.unsigned_abs() > 1_000 {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "numeric cell '{s}' exponent exceeds exact decimal precision bounds without rounding"
            )));
        }
        (m, parsed_exp)
    } else {
        (rest, 0)
    };

    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "invalid decimal numeric cell '{s}': multiple decimal points"
                )));
            }
            (i, f)
        }
        None => (mantissa, ""),
    };

    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "invalid decimal numeric cell '{s}'"
        )));
    }

    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);

    let mut point_pos = i64::try_from(int_part.len())
        .map_err(|_| {
            XmlXsdError::XmlMalformedOrEncoding("numeric literal length overflow".to_owned())
        })?
        .saturating_add(exp);

    let leading_zeros = digits.bytes().take_while(|&b| b == b'0').count();
    if leading_zeros == digits.len() {
        return Ok("0".to_owned());
    }
    let mut sig = digits[leading_zeros..].to_owned();
    point_pos = point_pos.saturating_sub(i64::try_from(leading_zeros).unwrap_or(i64::MAX));

    // Strip trailing fractional zeros (never strip integer zeros before the decimal point).
    while i64::try_from(sig.len()).unwrap_or(i64::MAX) > point_pos && sig.ends_with('0') {
        let _ = sig.pop();
    }

    let sign_len = usize::from(negative);
    let rendered_len = if point_pos <= 0 {
        let leading_frac_zeros = usize::try_from(point_pos.unsigned_abs()).unwrap_or(usize::MAX);
        sign_len
            .saturating_add(2)
            .saturating_add(leading_frac_zeros)
            .saturating_add(sig.len())
    } else {
        let p_usize = usize::try_from(point_pos).unwrap_or(usize::MAX);
        if p_usize >= sig.len() {
            sign_len.saturating_add(p_usize)
        } else {
            sign_len.saturating_add(sig.len()).saturating_add(1)
        }
    };
    if rendered_len > MAX_EXACT_DECIMAL_CHARS {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "numeric cell '{s}' exceeds exact decimal representation ceiling ({MAX_EXACT_DECIMAL_CHARS} chars) without rounding"
        )));
    }

    let mut out = String::with_capacity(rendered_len);
    if negative {
        out.push('-');
    }
    if point_pos <= 0 {
        out.push_str("0.");
        let zeros = usize::try_from(point_pos.unsigned_abs()).unwrap_or(0);
        for _ in 0..zeros {
            out.push('0');
        }
        out.push_str(&sig);
    } else {
        let p_usize = usize::try_from(point_pos).unwrap_or(sig.len());
        if p_usize >= sig.len() {
            out.push_str(&sig);
            for _ in 0..(p_usize - sig.len()) {
                out.push('0');
            }
        } else {
            out.push_str(&sig[..p_usize]);
            out.push('.');
            out.push_str(&sig[p_usize..]);
        }
    }
    Ok(out)
}

/// Parses an OOXML numeric `<v>` string into exact `CellValue::Decimal` WITHOUT passing through
/// IEEE-754 `f64` AND WITHOUT silent `rust_decimal::Decimal` rounding on long fractional mantissas.
///
/// Numbers representable losslessly in `Decimal` are verified by exact round-trip comparison and
/// populate `minor_units_i64` when `scale <= 2` and within `i64`. Numbers with longer fractional
/// mantissas (> 28 digits) preserve their exact canonical decimal representation verbatim with
/// `minor_units_i64: None` instead of returning a silently rounded value.
pub(super) fn parse_ooxml_numeric_exact(raw: &str) -> Result<CellValue, XmlXsdError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(CellValue::Empty);
    }
    let exact_canonical = canonicalize_decimal_literal(trimmed)?;
    if let Ok(dec) = Decimal::from_str(&exact_canonical) {
        let normalized = dec.normalize();
        if normalized.to_string() == exact_canonical {
            return Ok(decimal_to_cell_value(normalized));
        }
    }
    // Decimal overflowed or silently rounded excess fractional digits -> preserve exact original!
    Ok(CellValue::Decimal {
        decimal_str: exact_canonical,
        minor_units_i64: None,
    })
}
