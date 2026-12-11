//! RU SKZI entry point for 7-step MChD `003` (`EMCHD_1`) validation against FNS CPRR evidence.

use aifina_core::{PrefixedUlid, ProblemDetails};
pub use aifina_crypto_gost::mchd_003::{
    CprrStatus, CprrThreeFieldEvidence, MAX_DELEGATION_DEPTH, MAX_EDO_CPRR_TTL_SECONDS,
    Mchd003ValidationInput, Mchd003Verdict, MchdParentLink,
};
use aifina_ports::{CryptoProvider, XsdValidator};

/// Validates a signed `EMCHD_1` mandate using XSD schema, certified SKZI provider, and atomic
/// single-use CPRR request claim.
pub fn validate_mchd_003(
    input: &Mchd003ValidationInput<'_>,
    xsd: &dyn XsdValidator,
    crypto: &dyn CryptoProvider,
    consume_request: &mut dyn FnMut(&PrefixedUlid) -> Result<bool, ProblemDetails>,
) -> Result<Mchd003Verdict, ProblemDetails> {
    aifina_crypto_gost::mchd_003::validate_mchd_003(input, xsd, crypto, consume_request)
}
