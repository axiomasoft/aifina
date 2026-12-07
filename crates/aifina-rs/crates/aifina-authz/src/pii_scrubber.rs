//! Streaming `PiiScrubber` (`< 0.4 ms` per 4 KB, chunk-boundary safe) using Aho-Corasick for
//! session name dictionaries + linear checksum verification for 12-digit FL INN, 11-digit SNILS,
//! RF passport, Luhn card PAN, and `40817*`/`40820*` personal accounts, while preserving 10-digit
//! corporate INNs and `40702*` corporate accounts (`Access 02 §2.3`).

use std::collections::BTreeMap;

use aho_corasick::{AhoCorasick, MatchKind};
use aifina_core::{ProblemDetails, SessionId};
use serde::{Deserialize, Serialize};

use crate::pii_checksums::{PiiTag, SpanMatch, floor_char_boundary, scan_structured_pii};

/// Minimum distinct people required before payroll aggregates may enter MCP context.
pub const MCP_MIN_PAYROLL_PEOPLE: usize = 3;

/// Session-local reversible token store (never shared across sessions).
#[derive(Debug, Clone)]
pub struct PiiScrubber {
    session_id: SessionId,
    name_matcher: Option<AhoCorasick>,
    max_name_bytes: usize,
    forward_map: BTreeMap<String, String>,
    reverse_map: BTreeMap<String, String>,
    counters: TokenCounters,
}

#[derive(Debug, Default, Clone)]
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

impl PiiScrubber {
    /// Creates a new session-local [`PiiScrubber`] with a dictionary of known personal names (FIO).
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
            session_id,
            name_matcher,
            max_name_bytes,
            forward_map: BTreeMap::new(),
            reverse_map: BTreeMap::new(),
            counters: TokenCounters::default(),
        })
    }

    /// Returns the owning session ID.
    #[must_use]
    pub const fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    /// Replaces all 6 PII identifier classes in `input` with reversible session-local tokens.
    pub fn scrub_str(&mut self, input: &str) -> ScrubbedOutput {
        let matches = self.find_all_matches(input);
        if matches.is_empty() {
            return ScrubbedOutput {
                text: input.to_owned(),
                replacements: 0,
            };
        }

        let mut out = String::with_capacity(input.len());
        let mut cursor = 0usize;
        let mut replacements = 0usize;
        for m in matches {
            if m.start < cursor {
                continue;
            }
            out.push_str(&input[cursor..m.start]);
            let original = &input[m.start..m.end];
            let token = self.intern_token(m.tag, original);
            out.push_str(&token);
            cursor = m.end;
            replacements += 1;
        }
        out.push_str(&input[cursor..]);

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
        for (token, original) in &self.reverse_map {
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
                self.counters.person += 1;
                format!("[[PERSON_{:02}]]", self.counters.person)
            }
            PiiTag::InnFl => {
                self.counters.inn_fl += 1;
                format!("[[INN_FL_{:02}]]", self.counters.inn_fl)
            }
            PiiTag::Snils => {
                self.counters.snils += 1;
                format!("[[SNILS_{:02}]]", self.counters.snils)
            }
            PiiTag::Passport => {
                self.counters.passport += 1;
                format!("[[PASSPORT_{:02}]]", self.counters.passport)
            }
            PiiTag::CardPan => {
                self.counters.card_pan += 1;
                format!("[[CARD_PAN_{:02}]]", self.counters.card_pan)
            }
            PiiTag::AccountFl => {
                self.counters.account_fl += 1;
                format!("[[ACCOUNT_FL_{:02}]]", self.counters.account_fl)
            }
        };
        self.forward_map.insert(original.to_owned(), token.clone());
        self.reverse_map.insert(token.clone(), original.to_owned());
        token
    }

    fn find_all_matches(&self, input: &str) -> Vec<SpanMatch> {
        let mut matches = Vec::new();
        if let Some(ac) = &self.name_matcher {
            for m in ac.find_iter(input) {
                matches.push(SpanMatch {
                    start: m.start(),
                    end: m.end(),
                    tag: PiiTag::Person,
                });
            }
        }
        scan_structured_pii(input, &mut matches);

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
#[derive(Debug, Clone)]
pub struct StreamingPiiScrubber {
    scrubber: PiiScrubber,
    buffer: String,
    holdback_bytes: usize,
    total_replacements: usize,
}

impl StreamingPiiScrubber {
    /// Feeds the next text chunk and returns already-safe scrubbed prefix.
    pub fn push_chunk(&mut self, chunk: &str) -> String {
        self.buffer.push_str(chunk);
        if self.buffer.len() <= self.holdback_bytes {
            return String::new();
        }
        let target_limit = self.buffer.len() - self.holdback_bytes;
        let safe_limit = floor_char_boundary(&self.buffer, target_limit);
        if safe_limit == 0 {
            return String::new();
        }

        let all_matches = self.scrubber.find_all_matches(&self.buffer);
        let mut emit_end = safe_limit;
        for m in &all_matches {
            if m.start < safe_limit && m.end > safe_limit {
                emit_end = m.start;
                break;
            }
        }
        let bytes = self.buffer.as_bytes();
        while emit_end > 0
            && is_token_continuation(bytes[emit_end - 1])
            && emit_end < self.buffer.len()
            && is_token_continuation(bytes[emit_end])
        {
            emit_end -= 1;
        }
        emit_end = floor_char_boundary(&self.buffer, emit_end);
        if emit_end == 0 {
            return String::new();
        }

        let mut emitted = String::with_capacity(emit_end);
        let mut cursor = 0usize;
        for m in all_matches {
            if m.end > emit_end {
                break;
            }
            if m.start < cursor {
                continue;
            }
            emitted.push_str(&self.buffer[cursor..m.start]);
            let token = self
                .scrubber
                .intern_token(m.tag, &self.buffer[m.start..m.end]);
            emitted.push_str(&token);
            cursor = m.end;
            self.total_replacements += 1;
        }
        emitted.push_str(&self.buffer[cursor..emit_end]);
        self.buffer.drain(..emit_end);
        emitted
    }

    /// Flushes the remaining buffered tail and returns final scrubbed output + inner scrubber.
    #[must_use]
    pub fn finish(mut self) -> (String, usize, PiiScrubber) {
        let tail = self.scrubber.scrub_str(&self.buffer);
        self.total_replacements += tail.replacements;
        (tail.text, self.total_replacements, self.scrubber)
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

fn is_token_continuation(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}
