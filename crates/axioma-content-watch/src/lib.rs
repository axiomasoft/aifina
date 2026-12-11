//! Pure clean-room decisions over regulatory evidence, dual-reader
//! disagreement holds, and TUF release breaker policy parameterized by
//! `allowlisted_hosts` from pack policy.
#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, canonicalize_jcs_bytes};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod release;
pub use release::*;

/// Reasons a candidate cannot proceed to the next stage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hold {
    /// Source is outside the policy allowlist.
    Source,
    /// Quotation is empty or absent from the source act.
    Quote,
    /// The change worsens obligations before official publication.
    RetroactiveBurden,
    /// Independent provider identities are required.
    Provider,
    /// The independent reconstruction differs from the extraction.
    Disagreement,
    /// Exclusion needs passing included and excluded controls.
    ExclusionPair,
    /// The profile population or a regional overlay control failed.
    Polygon,
    /// A reviewer rejected the candidate or the required quorum is missing.
    Review,
    /// The release circuit breaker is open.
    Breaker,
    /// The target, metadata freshness or delegated signature threshold failed.
    Ceremony,
}

/// Official evidence available to both readers. This is the entire verifier request.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct VerifierInput<'a> {
    /// Canonical DNS hostname taken from the final HTTPS response.
    pub host: &'a str,
    /// Official publication date.
    pub published_on: BusinessDate,
    /// Verbatim changed passage including surrounding exceptions.
    pub text: &'a str,
}

impl VerifierInput<'_> {
    /// Validate provenance against `allowlisted_hosts` before any model receives the passage.
    pub fn clean_room(&self, allowlisted_hosts: &[String]) -> Result<(), Hold> {
        let host_allowed = allowlisted_hosts.iter().any(|allowed| allowed == self.host);
        if host_allowed && !self.text.trim().is_empty() {
            Ok(())
        } else {
            Err(Hold::Source)
        }
    }

    /// Canonical outbound request to the independent verifier.
    pub fn verifier_request(&self, allowlisted_hosts: &[String]) -> Result<Vec<u8>, Hold> {
        self.clean_room(allowlisted_hosts)?;
        canonicalize_jcs_bytes(self).map_err(|_| Hold::Source)
    }
}

/// Normalized, data-only rule edit reconstructed separately by both readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormChange<'a> {
    /// Pack rule key under review.
    pub rule_code: &'a str,
    /// Exact replacement term (decimal quantities remain textual).
    pub replacement: &'a str,
    /// Evidence substring, including case and punctuation.
    pub verbatim_quote: &'a str,
    /// Date the change takes effect.
    pub effective_on: BusinessDate,
    /// Independent legal classification of a worsening change.
    pub worsens_position: bool,
    /// The norm contains a conditional exception.
    pub require_exclusion_pair_test: bool,
    /// Overlay jurisdiction, or None for a base-tier change.
    pub region: Option<&'a str>,
}

/// Observed application of the candidate to two designated test profiles.
#[derive(Debug, Serialize, Deserialize)]
pub struct ExclusionPair {
    /// Positive and negative controls must refer to distinct polygon profiles.
    pub included_profile: u16,
    /// Control subject to the exclusion.
    pub excluded_profile: u16,
}

/// A candidate that passed source, quotation, temporal and independent-reader gates.
#[derive(Debug)]
pub struct Candidate<'a> {
    payload_jcs: Vec<u8>,
    digest: [u8; 32],
    region: Option<&'a str>,
    worsens_position: bool,
    exclusion: Option<ExclusionPair>,
}

impl Candidate<'_> {
    /// Exact canonical target bytes for custody, replay and the release ceremony.
    pub fn payload_jcs(&self) -> &[u8] {
        &self.payload_jcs
    }

    /// SHA-256 of the JCS evidence and agreed change, used to correlate subsequent evidence.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
}

/// Compare independent results over the same official passage.
#[expect(
    clippy::too_many_arguments,
    reason = "separate source, policy slices, dual-reader outputs, and exclusion pair"
)]
pub fn verify_change<'a>(
    source: &VerifierInput<'_>,
    allowlisted_hosts: &[String],
    exclusion_markers: &[String],
    extractor_provider: &str,
    extracted: &NormChange<'a>,
    verifier_provider: &str,
    verified: &NormChange<'_>,
    exclusion: Option<ExclusionPair>,
) -> Result<Candidate<'a>, Hold> {
    source.clean_room(allowlisted_hosts)?;
    let canonical_provider = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    };
    if !canonical_provider(extractor_provider)
        || !canonical_provider(verifier_provider)
        || extractor_provider == verifier_provider
    {
        return Err(Hold::Provider);
    }
    if extracted != verified
        || extracted.rule_code.trim().is_empty()
        || extracted.replacement.trim().is_empty()
        || extracted.region.is_some_and(|s| s.trim().is_empty())
    {
        return Err(Hold::Disagreement);
    }
    if extracted.verbatim_quote.trim().is_empty() || !source.text.contains(extracted.verbatim_quote)
    {
        return Err(Hold::Quote);
    }
    if extracted.worsens_position && extracted.effective_on < source.published_on {
        return Err(Hold::RetroactiveBurden);
    }
    let text = source.text.to_lowercase();
    let needs_pair = extracted.require_exclusion_pair_test
        || exclusion_markers
            .iter()
            .any(|term| !term.is_empty() && text.contains(&term.to_lowercase()));
    match &exclusion {
        None if needs_pair => return Err(Hold::ExclusionPair),
        Some(pair)
            if pair.included_profile == pair.excluded_profile
                || pair.included_profile >= release::PROFILES
                || pair.excluded_profile >= release::PROFILES =>
        {
            return Err(Hold::ExclusionPair);
        }
        _ => {}
    }
    let bytes =
        canonicalize_jcs_bytes(&(source, extracted, &exclusion)).map_err(|_| Hold::Disagreement)?;
    Ok(Candidate {
        digest: Sha256::digest(&bytes).into(),
        payload_jcs: bytes,
        region: extracted.region,
        worsens_position: extracted.worsens_position,
        exclusion,
    })
}

#[cfg(test)]
mod tests;
