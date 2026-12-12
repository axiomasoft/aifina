//! RU connector entry point for validating an MChD against registry evidence.
use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_crypto_gost::mchd_003::{Mchd003ValidationInput, Mchd003Verdict};
use aifina_ports::{CryptoProvider, XsdValidator};

/// Validate the signed mandate using the connector's schema, SKZI and atomic CPRR request claim.
pub fn validate_mchd_003(
    input: &Mchd003ValidationInput<'_>,
    xsd: &dyn XsdValidator,
    crypto: &dyn CryptoProvider,
    consume_request: &mut dyn FnMut(&PrefixedUlid) -> Result<bool, ProblemDetails>,
) -> Result<Mchd003Verdict, ProblemDetails> {
    use aifina_crypto_gost::{CprrStatus, mchd_003};
    if !input.is_tax_declaration {
        return mchd_003::validate_mchd_003(input, xsd, crypto, consume_request);
    }
    // A historically valid signature does not authorize a new filing after revocation.
    let reject = || {
        aifina_core::problem_from_code(
            "aifina.edo.mchd_invalid_or_revoked",
            "current signing authority required",
        )
    };
    if input.schema_id != "EMCHD_1_003" {
        return Err(reject());
    }
    let mut request = None;
    let verdict = mchd_003::validate_mchd_003(input, xsd, crypto, &mut |id| {
        Ok(request.replace(id.to_owned()).is_none())
    })?;
    if !input
        .cprr_evidence
        .is_some_and(|e| e.status == CprrStatus::Active && e.revocation_effective_at_ms.is_none())
        || aifina_core::BusinessDate::from_utc_ms(input.now_ms).map_err(|_| reject())?
            > verdict.valid_to
        || !consume_request(&request.ok_or_else(reject)?)?
    {
        return Err(reject());
    }
    Ok(verdict)
}
