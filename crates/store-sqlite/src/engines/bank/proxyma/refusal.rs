//! Parse only the controlled gateway's explicit rate refusal. Transport errors stay uncertain.
use super::{EgressResponse, Reply};

pub(super) fn limited(response: &EgressResponse, now: i64) -> Option<Reply> {
    if response.status_code != 429 {
        return None;
    }
    let mut headers = response
        .headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("retry-after"));
    let retry_after_ms = headers.next().and_then(|(_, value)| {
        if headers.next().is_some() {
            return None;
        }
        let raw = value.trim_matches([' ', '\t']);
        if raw.bytes().all(|b| b.is_ascii_digit()) {
            return raw.parse::<i64>().ok()?.checked_mul(1000);
        }
        // IMF-fixdate, GMT only. Reject trailing data, invalid days and other time zones.
        if raw.len() != 29 || !raw.ends_with(" GMT") {
            return None;
        }
        jiff::fmt::rfc2822::parse(raw)
            .ok()?
            .timestamp()
            .as_millisecond()
            .checked_sub(now)
    });
    Some(Reply::RateLimited { retry_after_ms })
}
