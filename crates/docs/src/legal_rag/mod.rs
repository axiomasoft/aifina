//! Dated legal retrieval over imported, signed revisions. No provider or store I/O.
mod r0_substring_guard;
pub mod sources;
#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use aifina_authz::{PiiScrubber, bank_memo::UntrustedData};
use aifina_core::{BusinessDate, DocumentId, PrefixedUlid, ProblemDetails, UlidError};
use r0_substring_guard::{reject, verified_card};

/// Effective interval and publication date shared by all retrieval layers.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct LegalPeriod {
    /// First effective business date.
    pub valid_from: BusinessDate,
    /// Exclusive end of validity, open-ended when absent.
    pub valid_to: Option<BusinessDate>,
    /// Earliest date on which the item could be known.
    pub published_at: BusinessDate,
}

/// Economic and knowledge coordinates of a legal query.
#[derive(Clone, Copy, Debug)]
pub struct LegalAsOf {
    /// Date of the transaction under examination.
    pub economic_date: BusinessDate,
    /// Optional upper bound on publication dates.
    pub knowledge_date: Option<BusinessDate>,
}

impl LegalAsOf {
    fn includes(self, period: LegalPeriod) -> bool {
        period.valid_from <= self.economic_date
            && period.valid_to.is_none_or(|end| self.economic_date < end)
            && self
                .knowledge_date
                .is_none_or(|date| period.published_at <= date)
    }
}

/// Supplied by the trusted signed-source importer. The digest covers the entire raw UTF-8 revision.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SignedRevision {
    /// Identifier of this immutable revision.
    pub revision: DocumentId,
    /// Locator of the source artifact.
    pub source_ref: String,
    /// Reference to the key verified on import.
    pub signing_key_ref: String,
    /// Raw-byte SHA-256 from the authenticated source metadata.
    pub sha256: [u8; 32],
    /// Applicability of the revision.
    pub period: LegalPeriod,
    /// Entire original text, including whitespace and line endings.
    pub text: String,
}

/// Stable norm identity qualified by its exact document revision.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct NormKey {
    /// Revision containing this instance of the norm.
    pub revision: DocumentId,
    norm_id: PrefixedUlid,
}

impl NormKey {
    /// Bind a validated norm-prefixed identifier to its revision.
    pub fn new(revision: DocumentId, norm_id: &str) -> Result<Self, UlidError> {
        Ok(Self {
            revision,
            norm_id: PrefixedUlid::parse_with_prefix("norm", norm_id)?,
        })
    }

    /// Stable identity used for deduplication across revisions.
    pub fn norm_id(&self) -> &PrefixedUlid {
        &self.norm_id
    }
}

/// R1 extract bound to scalar offsets in its source.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LegalNorm {
    /// Identity of the extract.
    pub key: NormKey,
    /// Applicability of this norm.
    pub period: LegalPeriod,
    /// Half-open offsets in Unicode scalar values in the R0 revision.
    pub start: usize,
    /// First scalar after the extract.
    pub end: usize,
    /// Unmodified extract as imported.
    pub verbatim: String,
}

/// Dated table-of-contents entry for one norm.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LegalHeading {
    /// Norm described by this entry.
    pub key: NormKey,
    /// Applicability of this heading.
    pub period: LegalPeriod,
    /// Source heading as published.
    pub heading: String,
}

/// A directed cross-reference between revision-qualified norms.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LegalEdge {
    /// Citing norm.
    pub from: NormKey,
    /// Referenced norm.
    pub to: NormKey,
    /// Applicability of the link itself.
    pub period: LegalPeriod,
}

/// A relevance score produced by a trusted ranker, in billionths.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct VerifiedScore(i64);

impl TryFrom<i64> for VerifiedScore {
    type Error = &'static str;
    fn try_from(value: i64) -> Result<Self, Self::Error> {
        (0..=1_000_000_000)
            .contains(&value)
            .then_some(Self(value))
            .ok_or("relevance score outside 0..=1_000_000_000")
    }
}

/// Borrowed rows from a legal evidence snapshot.
pub struct LegalCorpus<'a> {
    /// R0 originals and signed metadata.
    pub revisions: &'a [SignedRevision],
    /// R1 passages indexed by revision and norm.
    pub norms: &'a [LegalNorm],
    /// R2 table of contents.
    pub headings: &'a [LegalHeading],
    /// Outgoing cross-references.
    pub edges: &'a [LegalEdge],
}

/// Verbatim evidence with a link back to its signed source.
#[derive(Clone, Debug)]
pub struct DirectCard<'a> {
    /// Complete R0 source and its trusted digest.
    pub revision: &'a SignedRevision,
    /// R1 passage and scalar span.
    pub norm: &'a LegalNorm,
    /// Applicable R2 heading.
    pub heading: &'a str,
}

/// Citation supplied with one draft assertion.
#[derive(Debug)]
pub struct LegalCitationClaim {
    /// Exact revision and norm claimed as support.
    pub norm: NormKey,
    /// Digest claimed for the complete original.
    pub revision_sha256: [u8; 32],
    /// Literal passage claimed as support.
    pub quote: String,
}

/// One assertion and the evidence offered for it.
#[derive(Debug)]
pub struct LegalAssertion {
    /// Generated statement.
    pub text: String,
    /// Citation to verify before returning the statement.
    pub citation: Option<LegalCitationClaim>,
}

/// Scrubbed representation of a verified passage.
pub struct ModelPassage {
    /// Opaque citation key.
    pub norm: NormKey,
    /// Raw revision digest the model can return with its citation.
    pub revision_sha256: [u8; 32],
    /// PII-scrubbed norm text.
    pub text: String,
    /// PII-scrubbed source heading.
    pub heading: String,
}

/// Input to the read-only legal generator.
pub struct LegalPrompt {
    /// External material preserved as untrusted data.
    pub passages: UntrustedData<Vec<ModelPassage>>,
    /// Empty capability set for this generation.
    pub tools: [&'static str; 0],
}

/// Result of dated retrieval and optional guarded generation.
#[derive(Debug)]
pub enum LegalAnswer<'a> {
    /// No eligible match reached the generation threshold.
    AbstainInsufficientEvidence {
        /// Headings available for manual lookup.
        headings: Vec<&'a str>,
    },
    /// Matching originals when the ranker supplied no verified score.
    DirectCards(Vec<DirectCard<'a>>),
    /// A source or citation failed verification.
    AbstainWithDirectR0Cards {
        /// Verified originals remaining for inspection.
        cards: Vec<DirectCard<'a>>,
        /// Actionable RFC 9457 error.
        problem: Box<ProblemDetails>,
    },
    /// Every assertion has a citation backed by the selected originals.
    Answer {
        /// Statements that passed the citation guard.
        assertions: Vec<LegalAssertion>,
        /// Provenance for the accepted citations.
        cards: Vec<DirectCard<'a>>,
    },
}

impl<'a> LegalCorpus<'a> {
    /// Seeds are direct matches. A score applies only to its own revision and norm,
    /// including when that norm is reached by a cross-reference.
    pub fn answer(
        &self,
        as_of: LegalAsOf,
        seeds: &[NormKey],
        scores: &BTreeMap<NormKey, VerifiedScore>,
        limit: usize,
        scrubber: &mut PiiScrubber,
        generate: impl FnOnce(LegalPrompt) -> Vec<LegalAssertion>,
    ) -> LegalAnswer<'a> {
        let revisions: BTreeMap<_, _> = self
            .revisions
            .iter()
            .filter(|r| as_of.includes(r.period))
            .map(|r| (&r.revision, r))
            .collect();
        let headings: BTreeMap<_, _> = self
            .headings
            .iter()
            .filter(|h| as_of.includes(h.period))
            .map(|h| (&h.key, h.heading.as_str()))
            .collect();
        let cards: BTreeMap<_, _> = self
            .norms
            .iter()
            .filter(|n| as_of.includes(n.period))
            .filter_map(|norm| {
                Some((
                    &norm.key,
                    DirectCard {
                        norm,
                        revision: *revisions.get(&norm.key.revision)?,
                        heading: headings.get(&norm.key)?,
                    },
                ))
            })
            .collect();
        let direct: BTreeSet<_> = seeds.iter().filter(|k| cards.contains_key(*k)).collect();
        let mut reached = direct.clone();
        let mut frontier = direct.clone();
        for _ in 0..2 {
            frontier = self
                .edges
                .iter()
                .filter(|e| {
                    as_of.includes(e.period)
                        && frontier.contains(&e.from)
                        && cards.contains_key(&e.to)
                        && !reached.contains(&e.to)
                })
                .map(|e| &e.to)
                .collect();
            reached.extend(&frontier);
        }

        let mut ranked: Vec<_> = reached.into_iter().collect();
        ranked.sort_by_key(|key| (Reverse(scores.get(key)), !direct.contains(key), *key));
        let best = ranked.first().and_then(|key| scores.get(key));
        let mut seen = BTreeSet::new();
        let selected: Vec<_> = ranked
            .into_iter()
            .filter(|key| (best.is_some() || direct.contains(key)) && seen.insert(&key.norm_id))
            .take(limit)
            .map(|key| cards[key].clone())
            .collect();
        if selected.is_empty() {
            let headings = cards
                .values()
                .filter(|card| seen.insert(&card.norm.key.norm_id))
                .take(limit)
                .map(|card| card.heading)
                .collect();
            return LegalAnswer::AbstainInsufficientEvidence { headings };
        }
        if best.is_some_and(|s| s.0 < 720_000_000) {
            return LegalAnswer::AbstainInsufficientEvidence {
                headings: selected.iter().map(|card| card.heading).collect(),
            };
        }
        let count = selected.len();
        let originals: Vec<_> = selected.into_iter().filter(verified_card).collect();
        if originals.len() != count {
            return reject(originals);
        }
        if best.is_none() {
            return LegalAnswer::DirectCards(originals);
        }

        let passages = originals
            .iter()
            .map(|card| ModelPassage {
                norm: card.norm.key.clone(),
                revision_sha256: card.revision.sha256,
                heading: scrubber.scrub_str(card.heading).text,
                text: scrubber.scrub_str(&card.norm.verbatim).text,
            })
            .collect();
        let assertions = generate(LegalPrompt {
            passages: UntrustedData::external(passages),
            tools: [],
        });
        if assertions.is_empty()
            || !assertions.iter().all(|assertion| {
                !assertion.text.trim().is_empty()
                    && assertion.citation.as_ref().is_some_and(|claim| {
                        originals
                            .iter()
                            .any(|card| r0_substring_guard::supports(card, claim))
                    })
            })
        {
            return reject(originals);
        }
        LegalAnswer::Answer {
            assertions,
            cards: originals,
        }
    }
}
