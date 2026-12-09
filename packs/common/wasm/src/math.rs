//! Pure integer arithmetic, explicit rounding, and Hamilton allocation (0 floats, 0 unsafe).

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

/// GL invariant ceiling matching `aifina_core::MAX_GL_MINOR`.
pub const MAX_GL_MINOR: i64 = 999_999_999_999_999;

/// Structured RFC 9457-aligned pack error returned across WIT and native boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackErr {
    /// Machine-readable error code (e.g. `aifina.ledger.vat170_missing_base`).
    pub code: String,
    /// Human-readable error description.
    pub detail: String,
    /// Actionable remediation hint.
    pub hint: String,
}

impl PackErr {
    /// Builds a structured [`PackErr`].
    #[must_use]
    pub fn new(
        code: impl Into<String>,
        detail: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            detail: detail.into(),
            hint: hint.into(),
        }
    }

    /// Invalid input snapshot or parameter error (`aifina.tax.invalid_input`).
    #[must_use]
    pub fn invalid(detail: impl Into<String>) -> Self {
        Self::new(
            "aifina.tax.invalid_input",
            detail,
            "Provide canonical decimal integer strings and signed pack parameters",
        )
    }
}

/// Explicit rounding mode required by every tax calculation (NO `Default` impl).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoundingMode {
    /// Half away from zero (statutory tax rounding).
    HalfUp,
    /// Banker's rounding to nearest even.
    HalfEven,
    /// Round toward negative infinity.
    Floor,
    /// Round toward positive infinity.
    Ceil,
    /// Whole currency unit (100 minor units) half-away-from-zero.
    WholeUnitHalfUp,
}

/// Parses an explicit rounding mode string from signed `.atcp` data.
pub fn parse_rounding_mode(raw: &str) -> Result<RoundingMode, PackErr> {
    match raw {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        _ => Err(PackErr::invalid(format!(
            "unsupported rounding_mode `{raw}`"
        ))),
    }
}

/// Divides signed `num` by strictly positive `den` using an explicit [`RoundingMode`].
pub fn div_rounded_i128(num: i128, den: i128, rm: RoundingMode) -> Result<i128, PackErr> {
    if den <= 0 {
        return Err(PackErr::invalid("denominator must be strictly positive"));
    }
    match rm {
        RoundingMode::WholeUnitHalfUp => {
            let unit_den = den
                .checked_mul(100)
                .ok_or_else(|| PackErr::invalid("whole-unit denominator overflow"))?;
            div_round_half(num, unit_den, false)?
                .checked_mul(100)
                .ok_or_else(|| PackErr::invalid("whole-unit result overflow"))
        }
        RoundingMode::HalfUp => div_round_half(num, den, false),
        RoundingMode::HalfEven => div_round_half(num, den, true),
        RoundingMode::Floor | RoundingMode::Ceil => {
            let (q, r) = (num / den, num % den);
            let adj = match rm {
                RoundingMode::Floor if r < 0 => -1,
                RoundingMode::Ceil if r > 0 => 1,
                _ => 0,
            };
            q.checked_add(adj)
                .ok_or_else(|| PackErr::invalid("integer division overflow"))
        }
    }
}

fn div_round_half(num: i128, den: i128, tie_to_even: bool) -> Result<i128, PackErr> {
    let (q, r) = (num / den, num % den);
    let twice = r
        .unsigned_abs()
        .checked_mul(2)
        .ok_or_else(|| PackErr::invalid("remainder overflow"))?;
    let abs_den = den.unsigned_abs();
    let bump = if tie_to_even {
        twice > abs_den || (twice == abs_den && q % 2 != 0)
    } else {
        twice >= abs_den
    };
    let step = match (bump, num >= 0) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => -1,
    };
    q.checked_add(step)
        .ok_or_else(|| PackErr::invalid("rounded quotient overflow"))
}

/// Validates and parses a canonical decimal integer string within GL minor bounds.
pub fn parse_i64_str(raw: &str) -> Result<i64, PackErr> {
    let val = parse_i64_unbounded(raw)?;
    if !(-MAX_GL_MINOR..=MAX_GL_MINOR).contains(&val) {
        return Err(PackErr::invalid(format!(
            "monetary integer `{raw}` exceeds GL bounds"
        )));
    }
    Ok(val)
}

/// Validates and parses a canonical decimal integer string (`0`, `[1-9][0-9]*`, or `-[1-9][0-9]*`).
pub fn parse_i64_unbounded(raw: &str) -> Result<i64, PackErr> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return Err(PackErr::invalid("empty integer string"));
    }
    let digits = if bytes[0] == b'-' {
        if bytes.len() == 1 || bytes[1] == b'0' {
            return Err(PackErr::invalid(format!("noncanonical integer `{raw}`")));
        }
        &bytes[1..]
    } else {
        if bytes.len() > 1 && bytes[0] == b'0' {
            return Err(PackErr::invalid(format!("noncanonical integer `{raw}`")));
        }
        bytes
    };
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(PackErr::invalid(format!("invalid integer `{raw}`")));
    }
    raw.parse::<i64>()
        .map_err(|_| PackErr::invalid(format!("i64 overflow `{raw}`")))
}

/// Checked `i128` to `i64` conversion within GL bounds.
pub fn checked_gl_i64(val: i128, label: &str) -> Result<i64, PackErr> {
    let v = i64::try_from(val).map_err(|_| PackErr::invalid(format!("{label} overflow")))?;
    if !(-MAX_GL_MINOR..=MAX_GL_MINOR).contains(&v) {
        return Err(PackErr::invalid(format!("{label} exceeds GL bounds")));
    }
    Ok(v)
}

/// Exact keyed Hamilton largest-remainder allocation (`remainder DESC, weight DESC, key ASC`).
pub fn allocate_keyed_i64(
    total: i64,
    weights: &[(&str, i128)],
) -> Result<Vec<(String, i64)>, PackErr> {
    if weights.is_empty() {
        return Err(PackErr::invalid("empty allocation weights"));
    }
    let mut sum_w: i128 = 0;
    for &(k, w) in weights {
        if k.is_empty() || w < 0 {
            return Err(PackErr::invalid("invalid allocation weight or key"));
        }
        sum_w = sum_w
            .checked_add(w)
            .ok_or_else(|| PackErr::invalid("weight sum overflow"))?;
    }
    if sum_w <= 0 {
        return Err(PackErr::invalid("total allocation weight must be positive"));
    }
    let sign = if total < 0 { -1_i128 } else { 1_i128 };
    let abs_total = i128::from(total).unsigned_abs() as i128;

    let mut rows: Vec<(usize, &str, i128, i128, i128)> = Vec::with_capacity(weights.len());
    let mut floor_sum: i128 = 0;
    for (idx, &(key, w)) in weights.iter().enumerate() {
        let prod = abs_total
            .checked_mul(w)
            .ok_or_else(|| PackErr::invalid("allocation product overflow"))?;
        let base = prod / sum_w;
        let rem = prod % sum_w;
        floor_sum = floor_sum
            .checked_add(base)
            .ok_or_else(|| PackErr::invalid("floor sum overflow"))?;
        rows.push((idx, key, w, base, rem));
    }
    let mut leftover = abs_total - floor_sum;
    rows.sort_by(|a, b| {
        b.4.cmp(&a.4)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.as_bytes().cmp(b.1.as_bytes()))
            .then_with(|| a.0.cmp(&b.0))
    });
    for row in &mut rows {
        if leftover == 0 {
            break;
        }
        row.3 += 1;
        leftover -= 1;
    }
    rows.sort_by_key(|a| a.0);
    let mut out = Vec::with_capacity(rows.len());
    for (_, key, _, share, _) in rows {
        let signed = share
            .checked_mul(sign)
            .ok_or_else(|| PackErr::invalid("signed share overflow"))?;
        let minor = checked_gl_i64(signed, "allocated share")?;
        out.push((key.to_string(), minor));
    }
    Ok(out)
}

/// Deterministic UTF-16 code-unit key ordering for RFC 8785 JCS serialization.
#[must_use]
pub fn cmp_jcs_key(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}
