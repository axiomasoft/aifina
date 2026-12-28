//! Recover printed series coordinates without changing historic attribution.
use super::balance::invalid;
use aifina_core::ProblemDetails;
/// Coordinates recovered from an existing formatted number.
pub struct PrintedSeries<'a> {
    /// Printed prefix.
    pub prefix: &'a str,
    /// Fiscal year.
    pub year: i16,
    /// Writer subseries.
    pub node: &'a str,
    /// Original counter width.
    pub width: i64,
    /// Allocated counter.
    pub counter: i64,
}
/// Recognize a canonical printed number. Legacy free-form numbers have no allocator to advance.
pub fn recover_series(number: &str) -> Result<Option<PrintedSeries<'_>>, ProblemDetails> {
    let Some((head, digits)) = number.rsplit_once('-') else {
        return Ok(None);
    };
    let Some((base, last)) = head.rsplit_once('-') else {
        return Ok(None);
    };
    let year = |s: &str| {
        if s.len() == 4 && s.bytes().all(|c| c.is_ascii_digit()) {
            s.parse::<i16>().ok()
        } else {
            None
        }
    };
    let (prefix, year, node) = if let Some(y) = year(last) {
        (base, y, "MAIN")
    } else if let Some((prefix, y)) = base.rsplit_once('-')
        && let Some(y) = year(y)
    {
        (prefix, y, last)
    } else {
        return Ok(None);
    };
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return Ok(None);
    }
    let counter = digits
        .parse::<i64>()
        .map_err(|_| invalid("invalid historical counter"))?;
    if counter <= 0 || digits.len() > 12 || prefix.is_empty() || node.is_empty() {
        return Err(invalid("invalid historical sequence"));
    }
    Ok(Some(PrintedSeries {
        prefix,
        year,
        node,
        width: digits.len() as i64,
        counter,
    }))
}
