//! GS1 application identifiers used for individually marked stock and logistics units.

/// AI 01 and AI 21 identify the unit independently of its verification fields.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Sgtin<'a> {
    /// Fourteen GTIN digits, including leading zeroes.
    pub gtin: &'a str,
    /// Variable-length serial, terminated by GS or the end of the scan.
    pub serial: &'a str,
}

/// Decode a scanner element string and report whether it contains both verification fields.
pub fn parse_kiz(scan: &str) -> Option<(Sgtin<'_>, bool)> {
    let (gtin, rest) = scan.strip_prefix("01")?.split_at_checked(14)?;
    if !gtin.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = rest
        .strip_prefix('\x1d')
        .unwrap_or(rest)
        .strip_prefix("21")?;
    let mut fields = rest.split_terminator('\x1d');
    let serial = fields.next()?;
    if serial.is_empty() || serial.len() > 20 || !serial.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let (mut key, mut signature) = (false, false);
    for field in fields {
        let (ai, value) = field.split_at_checked(2)?;
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        match ai {
            "91" if !key => key = true,
            "92" if !signature => signature = true,
            _ => return None,
        }
    }
    Some((Sgtin { gtin, serial }, key && signature))
}

/// Verify an 18-digit logistics unit identifier including its GS1 Mod-10 check digit.
pub fn valid_sscc(sscc: &str) -> bool {
    if sscc.len() != 18 || !sscc.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let sum: u16 = sscc
        .bytes()
        .enumerate()
        .map(|(i, b)| u16::from(b - b'0') * if i % 2 == 0 { 3 } else { 1 })
        .sum();
    sum.is_multiple_of(10)
}
