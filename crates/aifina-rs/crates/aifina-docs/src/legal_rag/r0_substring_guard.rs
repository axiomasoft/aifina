use super::{DirectCard, LegalAnswer, LegalCitationClaim};
use aifina_core::ProblemDetails;
use sha2::{Digest, Sha256};

pub(super) fn verified_card(card: &DirectCard<'_>) -> bool {
    let r = card.revision;
    let n = card.norm;
    if r.source_ref.trim().is_empty()
        || r.signing_key_ref.trim().is_empty()
        || <[u8; 32]>::from(Sha256::digest(r.text.as_bytes())) != r.sha256
        || n.start >= n.end
        || n.verbatim.trim().is_empty()
    {
        return false;
    }
    let mut offsets = r
        .text
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(r.text.len()));
    let Some(start) = offsets.nth(n.start) else {
        return false;
    };
    offsets
        .nth(n.end - n.start - 1)
        .is_some_and(|end| r.text[start..end] == n.verbatim)
}

fn normalized(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '«' | '»' => result.push('"'),
            space if space.is_whitespace() => {
                if !result.ends_with(' ') {
                    result.push(' ');
                }
            }
            other => result.push(other),
        }
    }
    result
}

pub(super) fn supports(card: &DirectCard<'_>, claim: &LegalCitationClaim) -> bool {
    let quote = normalized(&claim.quote);
    card.norm.key == claim.norm
        && card.revision.sha256 == claim.revision_sha256
        && !quote.trim().is_empty()
        && normalized(&card.norm.verbatim).contains(&quote)
}

pub(super) fn reject(cards: Vec<DirectCard<'_>>) -> LegalAnswer<'_> {
    let problem = ProblemDetails::from_code(
        "aifina.ai.legal_quote_not_in_r0",
        "A citation could not be verified against its original revision and norm.",
    )
    .with_status(422)
    .with_hint("Consult the verified source cards and check the quoted passage.");
    LegalAnswer::AbstainWithDirectR0Cards {
        cards,
        problem: Box::new(problem),
    }
}
