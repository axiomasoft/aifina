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
    aifina_crypto_gost::mchd_003::validate_mchd_003(input, xsd, crypto, consume_request)
}
