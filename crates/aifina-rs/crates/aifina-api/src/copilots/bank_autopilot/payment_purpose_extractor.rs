//! Literal payment-purpose patterns supplied by an authenticated accounting pack.
use aifina_core::{
    Money, ProblemDetails, RationalRate, RoundingMode, apply_rational_rate, scan_json_strict,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VatRule {
    rounding: RoundingMode,
    patterns: Vec<String>,
    rate: RationalRate,
}

/// Pack-resolved literal patterns. Construct once from verified pack resources.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patterns {
    vat_rules: Vec<VatRule>,
    invoice_prefixes: Vec<String>,
    contract_prefixes: Vec<String>,
}

/// Extracted references and inclusive VAT. Absent VAT evidence is distinct from zero VAT.
#[derive(Debug, PartialEq, Eq)]
pub struct PaymentPurpose {
    /// Invoice reference following a configured marker.
    pub invoice: Option<String>,
    /// Contract reference following a configured marker.
    pub contract: Option<String>,
    /// Explicit inclusive rate and component in the payment currency.
    pub vat: Option<(RationalRate, Money)>,
}

/// No model, network access or tool dispatch. Memo text is only matched as data.
pub struct PaymentPurposeExtractor(Patterns);

fn invalid(message: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", message.to_string())
}

fn starts_at_boundary(text: &str, position: usize) -> bool {
    text[..position]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric())
}

fn reference(text: &str, prefixes: &[String]) -> Option<String> {
    prefixes.iter().find_map(|prefix| {
        text.char_indices().find_map(|(i, _)| {
            if !starts_at_boundary(text, i) {
                return None;
            }
            let suffix = &text[i..];
            let (marker, tail) = suffix.split_at_checked(prefix.len())?;
            if marker.to_lowercase() != *prefix {
                return None;
            }
            let tail = tail.trim_start();
            let id: String = tail
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '/'))
                .collect();
            (!id.is_empty()).then_some(id)
        })
    })
}

impl PaymentPurposeExtractor {
    /// The caller resolves the rule resource from its verified pack.
    pub fn from_pack(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(invalid)?;
        let p: Patterns = serde_json::from_slice(bytes).map_err(invalid)?;
        if p.vat_rules.is_empty()
            || p.vat_rules.iter().any(|r| {
                r.rounding != RoundingMode::HalfUp
                    || r.rate.num() < 0
                    || r.rate.den() <= r.rate.num()
                    || r.patterns.is_empty()
            })
            || p.vat_rules
                .iter()
                .flat_map(|r| &r.patterns)
                .chain(&p.invoice_prefixes)
                .chain(&p.contract_prefixes)
                .any(|s| s.is_empty() || s.trim() != s || s.to_lowercase() != *s)
        {
            return Err(invalid(
                "invalid inclusive VAT rate, marker or rounding mode",
            ));
        }
        Ok(Self(p))
    }

    /// Extract deterministic data and refuse contradictory VAT evidence.
    pub fn extract(&self, memo: &str, gross: Money) -> Result<PaymentPurpose, ProblemDetails> {
        let original = memo.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = original.to_lowercase();
        let mut rate = None;
        for rule in &self.0.vat_rules {
            if rule.patterns.iter().any(|p| {
                text.match_indices(p).any(|(i, _)| {
                    starts_at_boundary(&text, i)
                        && text[i + p.len()..]
                            .chars()
                            .next()
                            .is_none_or(|c| !c.is_alphanumeric())
                })
            }) {
                if rate.is_some_and(|prior| prior != (rule.rate, rule.rounding)) {
                    return Err(invalid("conflicting inclusive VAT rates"));
                }
                rate = Some((rule.rate, rule.rounding));
            }
        }
        let vat = rate
            .map(|(r, rounding)| {
                let minor = apply_rational_rate(gross.minor, r, rounding)?;
                Money::new(minor, gross.currency).map(|amount| (r, amount))
            })
            .transpose()
            .map_err(invalid)?;
        Ok(PaymentPurpose {
            vat,
            invoice: reference(&original, &self.0.invoice_prefixes),
            contract: reference(&original, &self.0.contract_prefixes),
        })
    }
}
