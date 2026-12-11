//! Signed file layout for legal evidence in an ATCP archive.
use super::*;
use serde::{Deserialize, Serialize};

/// A signed inventory, with origins before extracts, headings and outgoing references.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LegalSources {
    /// Complete original revisions.
    pub revisions: Vec<SignedRevision>,
    /// Revision-qualified extracts.
    pub norms: Vec<LegalNorm>,
    /// Table of contents.
    pub headings: Vec<LegalHeading>,
    /// Dated references.
    pub edges: Vec<LegalEdge>,
}

impl LegalSources {
    /// Check all signed bytes and scalar spans before publishing any rows.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        use sha2::{Digest, Sha256};
        let revisions: BTreeMap<_, _> = self.revisions.iter().map(|r| (&r.revision, r)).collect();
        let valid = |p: LegalPeriod| p.valid_to.is_none_or(|end| p.valid_from < end);
        let key_ok = |k: &NormKey| k.norm_id.prefix() == "norm";
        if self.revisions.is_empty()
            || revisions.len() != self.revisions.len()
            || !self.revisions.iter().all(|r| {
                valid(r.period)
                    && !r.source_ref.trim().is_empty()
                    && !r.signing_key_ref.trim().is_empty()
                    && <[u8; 32]>::from(Sha256::digest(r.text.as_bytes())) == r.sha256
            })
            || !self.norms.iter().all(|n| {
                valid(n.period)
                    && key_ok(&n.key)
                    && revisions.get(&n.key.revision).is_some_and(|revision| {
                        r0_substring_guard::verified_card(&DirectCard {
                            revision,
                            norm: n,
                            heading: "",
                        })
                    })
            })
            || !self
                .headings
                .iter()
                .all(|h| valid(h.period) && key_ok(&h.key) && !h.heading.trim().is_empty())
            || !self
                .edges
                .iter()
                .all(|e| valid(e.period) && key_ok(&e.from) && key_ok(&e.to))
        {
            return Err(ProblemDetails::from_code(
                "aifina.ai.legal_quote_not_in_r0",
                "Invalid legal inventory, period, digest or scalar span",
            )
            .with_status(422));
        }
        Ok(())
    }
    /// Search the dated store snapshot without a model or unverified scores.
    pub fn search(
        &self,
        as_of: LegalAsOf,
        text: &str,
        limit: usize,
        session: aifina_core::SessionId,
    ) -> Result<impl Serialize, ProblemDetails> {
        let term = text.trim().to_lowercase();
        if term.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Missing search text",
            )
            .with_status(422));
        }
        let seeds = self
            .norms
            .iter()
            .filter(|n| n.verbatim.to_lowercase().contains(&term))
            .map(|n| n.key.clone())
            .chain(
                self.headings
                    .iter()
                    .filter(|h| h.heading.to_lowercase().contains(&term))
                    .map(|h| h.key.clone()),
            )
            .collect::<Vec<_>>();
        let corpus = LegalCorpus {
            revisions: &self.revisions,
            norms: &self.norms,
            headings: &self.headings,
            edges: &self.edges,
        };
        let answer = corpus.answer(
            as_of,
            &seeds,
            &BTreeMap::new(),
            limit,
            &mut PiiScrubber::new(session, &[])?,
            |_| Vec::new(),
        );
        use serde_json::json;
        match answer {
            LegalAnswer::AbstainInsufficientEvidence { headings } => {
                Ok(json!({"status":"AbstainInsufficientEvidence","headings":headings}))
            }
            LegalAnswer::DirectCards(cards) => Ok(
                json!({"status":"DirectCards","cards":cards.iter().map(|c|json!({"revision":c.revision.revision,"sourceRef":c.revision.source_ref,"signingKeyRef":c.revision.signing_key_ref,"sha256":c.revision.sha256,"normId":c.norm.key.norm_id,"start":c.norm.start,"end":c.norm.end,"quote":c.norm.verbatim,"heading":c.heading})).collect::<Vec<_>>()}),
            ),
            LegalAnswer::AbstainWithDirectR0Cards { problem, .. } => Err(*problem),
            LegalAnswer::Answer { .. } => Err(ProblemDetails::from_code(
                "aifina.core.invalid_payload",
                "Unexpected generated answer",
            )),
        }
    }
}
