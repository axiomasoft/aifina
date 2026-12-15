//! Streaming `PiiScrubber` (`< 0.4 ms` per 4 KB, chunk-boundary safe) using Aho-Corasick for
//! session name dictionaries + linear checksum verification for 12-digit FL INN, 11-digit SNILS,
//! RF passport, Luhn card PAN, and personal bank accounts, while preserving 10-digit
//! corporate INNs and `40702*` corporate accounts (`Access 02 §2.3`).

use std::collections::BTreeMap;

use aho_corasick::{AhoCorasick, MatchKind};
use aifina_core::{ProblemDetails, SessionId};
use serde::{Deserialize, Serialize};

use crate::pii_checksums::{PiiTag, SpanMatch, floor_char_boundary, scan_structured_pii};

/// Minimum distinct people required before payroll aggregates may enter MCP context.
pub const MCP_MIN_PAYROLL_PEOPLE: usize = 3;

/// Session-local reversible token store (never shared across sessions).
#[derive(Clone)]
pub struct PiiScrubber {
    dictionary: SessionDictionary,
    name_matcher: Option<AhoCorasick>,
    max_name_bytes: usize,
    forward_map: BTreeMap<String, String>,
}

/// Plaintext vault contents. The adapter authenticates and encrypts these for the owning session.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDictionary {
    session_id: SessionId,
    known_literals: Vec<String>,
    reverse_map: BTreeMap<String, String>,
    counters: TokenCounters,
}

impl std::fmt::Debug for SessionDictionary {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("SessionDictionary")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct TokenCounters {
    person: usize,
    inn_fl: usize,
    snils: usize,
    passport: usize,
    card_pan: usize,
    account_fl: usize,
}

/// Result of scrubbing text (`scrub_str` or `finish`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubbedOutput {
    /// Text with all detected PII replaced by reversible session tokens (`[[PERSON_01]]`, ...).
    pub text: String,
    /// Number of replacements performed.
    pub replacements: usize,
}

impl std::fmt::Debug for PiiScrubber {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("PiiScrubber")
            .field("dictionary", &self.dictionary)
            .finish_non_exhaustive()
    }
}

impl PiiScrubber {
    /// Creates a new session-local [`PiiScrubber`] with a dictionary of known personal literals (names, phones and emails).
    pub fn new(session_id: SessionId, known_names: &[&str]) -> Result<Self, ProblemDetails> {
        let filtered: Vec<&str> = known_names
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let max_name_bytes = filtered.iter().map(|s| s.len()).max().unwrap_or(0);
        let name_matcher = if filtered.is_empty() {
            None
        } else {
            Some(
                AhoCorasick::builder()
                    .match_kind(MatchKind::LeftmostLongest)
                    .build(&filtered)
                    .map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.infra.upstream_unavailable",
                            format!("failed to build Aho-Corasick FIO automaton: {e}"),
                        )
                    })?,
            )
        };
        Ok(Self {
            dictionary: SessionDictionary {
                session_id,
                known_literals: filtered.into_iter().map(str::to_owned).collect(),
                reverse_map: BTreeMap::new(),
                counters: TokenCounters::default(),
            },
            name_matcher,
            max_name_bytes,
            forward_map: BTreeMap::new(),
        })
    }

    /// Returns the owning session ID.
    #[must_use]
    pub const fn session_id(&self) -> &SessionId {
        &self.dictionary.session_id
    }

    /// Token bindings for a physically separate conversation vault.
    pub fn surrogates(&self) -> impl Iterator<Item = (&str, &str)> {
        self.dictionary
            .reverse_map
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Snapshot for the session vault, including unobserved literals and token numbering.
    #[must_use]
    pub const fn dictionary(&self) -> &SessionDictionary {
        &self.dictionary
    }

    /// Rebuild the matcher and lookups from authenticated vault contents.
    pub fn from_dictionary(
        session: SessionId,
        dictionary: SessionDictionary,
    ) -> Result<Self, ProblemDetails> {
        if dictionary.session_id != session {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "PII dictionary belongs to another session",
            ));
        }
        let literals: Vec<_> = dictionary
            .known_literals
            .iter()
            .map(String::as_str)
            .collect();
        let mut scrubber = Self::new(session, &literals)?;
        scrubber.forward_map = dictionary
            .reverse_map
            .iter()
            .map(|(token, original)| (original.clone(), token.clone()))
            .collect();
        scrubber.dictionary = dictionary;
        Ok(scrubber)
    }

    /// Replaces all 6 PII identifier classes in `input` with reversible session-local tokens.
    pub fn scrub_str(&mut self, input: &str) -> ScrubbedOutput {
        let matches = self.find_all_matches(input, 0);
        self.replace_matches(input, 0, input.len(), &matches)
    }

    fn replace_matches(
        &mut self,
        input: &str,
        start: usize,
        end: usize,
        matches: &[SpanMatch],
    ) -> ScrubbedOutput {
        let mut out = String::with_capacity(end - start);
        let mut cursor = start;
        let mut replacements = 0usize;
        for m in matches {
            if m.end > end {
                break;
            }
            out.push_str(&input[cursor..m.start]);
            let original = &input[m.start..m.end];
            let token = self.intern_token(m.tag, original);
            out.push_str(&token);
            cursor = m.end;
            replacements += 1;
        }
        out.push_str(&input[cursor..end]);

        ScrubbedOutput {
            text: out,
            replacements,
        }
    }

    /// Restores session-local placeholder tokens back to original PII values inside the local host
    /// before computing `ArgumentsFingerprint` or `prepare()`.
    #[must_use]
    pub fn restore_tokens(&self, scrubbed: &str) -> String {
        let mut out = scrubbed.to_owned();
        for (token, original) in &self.dictionary.reverse_map {
            if out.contains(token.as_str()) {
                out = out.replace(token.as_str(), original);
            }
        }
        out
    }

    /// Creates a streaming scrubber holding back trailing bytes so matches split across arbitrary
    /// chunk boundaries are never leaked.
    #[must_use]
    pub fn into_streaming(self) -> StreamingPiiScrubber {
        let holdback_bytes = self.max_name_bytes.max(64);
        StreamingPiiScrubber {
            scrubber: self,
            buffer: String::new(),
            start: 0,
            holdback_bytes,
            total_replacements: 0,
        }
    }

    fn intern_token(&mut self, tag: PiiTag, original: &str) -> String {
        if let Some(existing) = self.forward_map.get(original) {
            return existing.clone();
        }
        let token = match tag {
            PiiTag::Person => {
                self.dictionary.counters.person += 1;
                format!("[[PERSON_{:02}]]", self.dictionary.counters.person)
            }
            PiiTag::InnFl => {
                self.dictionary.counters.inn_fl += 1;
                format!("[[INN_FL_{:02}]]", self.dictionary.counters.inn_fl)
            }
            PiiTag::Snils => {
                self.dictionary.counters.snils += 1;
                format!("[[SNILS_{:02}]]", self.dictionary.counters.snils)
            }
            PiiTag::Passport => {
                self.dictionary.counters.passport += 1;
                format!("[[PASSPORT_{:02}]]", self.dictionary.counters.passport)
            }
            PiiTag::CardPan => {
                self.dictionary.counters.card_pan += 1;
                format!("[[CARD_PAN_{:02}]]", self.dictionary.counters.card_pan)
            }
            PiiTag::AccountFl => {
                self.dictionary.counters.account_fl += 1;
                format!("[[ACCOUNT_FL_{:02}]]", self.dictionary.counters.account_fl)
            }
        };
        self.forward_map.insert(original.to_owned(), token.clone());
        self.dictionary
            .reverse_map
            .insert(token.clone(), original.to_owned());
        token
    }

    fn find_all_matches(&self, input: &str, start: usize) -> Vec<SpanMatch> {
        let mut matches = Vec::new();
        if let Some(ac) = &self.name_matcher {
            for m in ac.find_iter(&input[start..]) {
                matches.push(SpanMatch {
                    start: start + m.start(),
                    end: start + m.end(),
                    tag: PiiTag::Person,
                });
            }
        }
        scan_structured_pii(input, start, &mut matches);

        matches.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
        let mut deduped: Vec<SpanMatch> = Vec::with_capacity(matches.len());
        let mut last_end = 0usize;
        for m in matches {
            if m.start >= last_end {
                last_end = m.end;
                deduped.push(m);
            }
        }
        deduped
    }
}

/// Chunk-boundary-safe streaming wrapper around [`PiiScrubber`].
#[derive(Clone)]
pub struct StreamingPiiScrubber {
    scrubber: PiiScrubber,
    buffer: String,
    start: usize,
    holdback_bytes: usize,
    total_replacements: usize,
}

impl std::fmt::Debug for StreamingPiiScrubber {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("StreamingPiiScrubber")
            .field("total_replacements", &self.total_replacements)
            .finish_non_exhaustive()
    }
}

impl StreamingPiiScrubber {
    /// Feeds the next text chunk and returns already-safe scrubbed prefix.
    pub fn push_chunk(&mut self, chunk: &str) -> String {
        self.buffer.push_str(chunk);
        let cutoff = floor_char_boundary(
            &self.buffer,
            self.buffer.len().saturating_sub(self.holdback_bytes),
        );
        if cutoff <= self.start {
            return String::new();
        }
        self.emit(cutoff)
    }

    fn emit(&mut self, cutoff: usize) -> String {
        let matches = self.scrubber.find_all_matches(&self.buffer, self.start);
        let end = matches
            .iter()
            .find(|m| m.start < cutoff && cutoff < m.end)
            .map_or(cutoff, |m| m.start);
        let output = self
            .scrubber
            .replace_matches(&self.buffer, self.start, end, &matches);
        self.total_replacements += output.replacements;
        // A compact passport number depends on its preceding label, even across emissions.
        let drain = floor_char_boundary(&self.buffer, end.saturating_sub(32));
        self.buffer.drain(..drain);
        self.start = end - drain;
        output.text
    }

    /// Flushes the remaining buffered tail and returns final scrubbed output + inner scrubber.
    #[must_use]
    pub fn finish(mut self) -> (String, usize, PiiScrubber) {
        let tail = self.emit(self.buffer.len());
        (tail, self.total_replacements, self.scrubber)
    }
}

/// Blocks MCP serialization of payroll samples with fewer than `3` distinct individuals
/// (`Access 02 §2.3`).
pub fn guard_mcp_payroll_sample(distinct_people: usize) -> Result<(), ProblemDetails> {
    if distinct_people < MCP_MIN_PAYROLL_PEOPLE {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!(
                "MCP payroll context blocked: distinct_people={distinct_people} < {MCP_MIN_PAYROLL_PEOPLE}"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod assistant_metering {
    use super::*;
    use aifina_core::canonicalize_jcs_bytes;

    #[test]
    fn debug_omits_plaintext_dictionary_and_pending_chunks() -> Result<(), ProblemDetails> {
        let literal = "private-session-literal";
        let mut scrubber = PiiScrubber::new(SessionId::generate(), &[literal])?;
        scrubber.scrub_str(literal);
        assert!(!format!("{scrubber:?}").contains(literal));
        let mut stream = scrubber.into_streaming();
        stream.push_chunk("private-buffer");
        assert!(!format!("{stream:?}").contains("private-buffer"));
        Ok(())
    }

    #[test]
    fn streamed_identifiers_round_trip_only_in_their_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let literals = ["Иван Петров", "+7 (999) 123-45-67", "person@example.org"];
        let session = SessionId::from_parts(1, 0, 1);
        let other = SessionId::from_parts(1, 0, 2);
        let input = "Иван Петров, +7 (999) 123-45-67, person@example.org, ИНН 500100732259, паспорт 4512123456, СНИЛС 112-233-445 95, PAN 4111111111111111, 40802810099100001234 42307810099100001234, ИНН 7707083893, КБК 18210102010011000110, 40702810900000001234";
        let expected = "[[PERSON_01]], [[PERSON_02]], [[PERSON_03]], ИНН [[INN_FL_01]], паспорт [[PASSPORT_01]], СНИЛС [[SNILS_01]], PAN [[CARD_PAN_01]], [[ACCOUNT_FL_01]] [[ACCOUNT_FL_02]], ИНН 7707083893, КБК 18210102010011000110, 40702810900000001234";
        let mut stream = PiiScrubber::new(session.clone(), &literals)?.into_streaming();
        let mut masked = String::new();
        for (i, c) in input.char_indices() {
            masked.push_str(&stream.push_chunk(&input[i..i + c.len_utf8()]));
        }
        let (tail, count, scrubber) = stream.finish();
        masked.push_str(&tail);
        assert_eq!(count, 9);
        assert_eq!(masked, expected);
        let saved = canonicalize_jcs_bytes(scrubber.dictionary())?;
        let mut restored = PiiScrubber::from_dictionary(session, serde_json::from_slice(&saved)?)?;
        assert_eq!(restored.restore_tokens(&masked), input);
        assert_eq!(restored.scrub_str(input).text, expected);
        assert_eq!(
            restored.scrub_str("42301810099100001234").text,
            "[[ACCOUNT_FL_03]]"
        );
        assert!(
            PiiScrubber::from_dictionary(other.clone(), serde_json::from_slice(&saved)?).is_err()
        );
        assert_eq!(
            PiiScrubber::new(other, &[])?.restore_tokens(&masked),
            masked
        );
        Ok(())
    }
}
