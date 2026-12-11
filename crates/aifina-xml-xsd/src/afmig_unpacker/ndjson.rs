use super::MAX_JSON_DEPTH;
use crate::XmlXsdError;

mod stream;

/// True `O(1)`-memory streaming RFC 8259 NDJSON validator (zero line buffering, zero DOM
/// allocation): validates UTF-8 and strict RFC 8259 grammar on fixed-size byte chunks while
/// counting non-empty JSONL records.
#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonContainer {
    Array,
    Object,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonNumState {
    AfterMinus,
    LeadingZero,
    IntDigits,
    AfterDot,
    FracDigits,
    AfterExp,
    AfterExpSign,
    ExpDigits,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonStreamState {
    LineStart,
    ExpectValue,
    ArrayStart,
    ObjectStart,
    ObjectKey,
    ObjectColon,
    AfterValue,
    InString { is_key: bool },
    InStringEscape { is_key: bool },
    InStringUnicode { is_key: bool, rem: u8 },
    InNumber(JsonNumState),
    InKeyword { target: &'static [u8], pos: usize },
}

pub(super) struct StreamingNdjsonValidator {
    state: JsonStreamState,
    stack: Vec<JsonContainer>,
    utf8_carry: [u8; 4],
    utf8_carry_len: usize,
    record_count: u64,
}

impl StreamingNdjsonValidator {
    pub(super) fn new() -> Self {
        Self {
            state: JsonStreamState::LineStart,
            stack: Vec::with_capacity(16),
            utf8_carry: [0u8; 4],
            utf8_carry_len: 0,
            record_count: 0,
        }
    }

    fn validate_utf8_chunk(
        &mut self,
        mut chunk: &[u8],
        entry_name: &str,
    ) -> Result<(), XmlXsdError> {
        if self.utf8_carry_len > 0 {
            let mut combined = [0u8; 8];
            let carry_len = self.utf8_carry_len;
            combined[..carry_len].copy_from_slice(&self.utf8_carry[..carry_len]);
            let take = (4usize.saturating_sub(carry_len)).min(chunk.len());
            combined[carry_len..carry_len + take].copy_from_slice(&chunk[..take]);
            let total = carry_len + take;
            match std::str::from_utf8(&combined[..total]) {
                Ok(_) => {
                    self.utf8_carry_len = 0;
                    chunk = &chunk[take..];
                }
                Err(err) => {
                    if err.valid_up_to() > 0 {
                        let consumed_from_chunk = err.valid_up_to().saturating_sub(carry_len);
                        self.utf8_carry_len = 0;
                        chunk = &chunk[consumed_from_chunk..];
                    } else if err.error_len().is_none() {
                        // Still incomplete multi-byte character (chunk was tiny).
                        self.utf8_carry[..total].copy_from_slice(&combined[..total]);
                        self.utf8_carry_len = total;
                        return Ok(());
                    } else {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "non-UTF-8 NDJSON byte sequence in '{entry_name}'"
                        )));
                    }
                }
            }
        }

        let mut rest = chunk;
        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(_) => break,
                Err(err) => {
                    if err.error_len().is_some() {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "non-UTF-8 NDJSON byte sequence in '{entry_name}'"
                        )));
                    }
                    let tail = &rest[err.valid_up_to()..];
                    if tail.len() > 4 {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "non-UTF-8 NDJSON byte sequence in '{entry_name}'"
                        )));
                    }
                    self.utf8_carry[..tail.len()].copy_from_slice(tail);
                    self.utf8_carry_len = tail.len();
                    rest = &[];
                }
            }
        }
        Ok(())
    }

    fn start_value(&mut self, b: u8, entry_name: &str) -> Result<(), XmlXsdError> {
        match b {
            b'{' => {
                if self.stack.len() >= MAX_JSON_DEPTH {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "NDJSON nesting depth exceeds {MAX_JSON_DEPTH} in '{entry_name}'"
                    )));
                }
                self.stack.push(JsonContainer::Object);
                self.state = JsonStreamState::ObjectStart;
                Ok(())
            }
            b'[' => {
                if self.stack.len() >= MAX_JSON_DEPTH {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "NDJSON nesting depth exceeds {MAX_JSON_DEPTH} in '{entry_name}'"
                    )));
                }
                self.stack.push(JsonContainer::Array);
                self.state = JsonStreamState::ArrayStart;
                Ok(())
            }
            b'"' => {
                self.state = JsonStreamState::InString { is_key: false };
                Ok(())
            }
            b'-' => {
                self.state = JsonStreamState::InNumber(JsonNumState::AfterMinus);
                Ok(())
            }
            b'0' => {
                self.state = JsonStreamState::InNumber(JsonNumState::LeadingZero);
                Ok(())
            }
            b'1'..=b'9' => {
                self.state = JsonStreamState::InNumber(JsonNumState::IntDigits);
                Ok(())
            }
            b't' => {
                self.state = JsonStreamState::InKeyword {
                    target: b"true",
                    pos: 1,
                };
                Ok(())
            }
            b'f' => {
                self.state = JsonStreamState::InKeyword {
                    target: b"false",
                    pos: 1,
                };
                Ok(())
            }
            b'n' => {
                self.state = JsonStreamState::InKeyword {
                    target: b"null",
                    pos: 1,
                };
                Ok(())
            }
            _ => Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': unexpected token byte 0x{b:02x}"
            ))),
        }
    }

    fn handle_after_value(&mut self, b: u8, entry_name: &str) -> Result<(), XmlXsdError> {
        match b {
            b' ' | b'\t' | b'\r' => Ok(()),
            b'\n' => {
                if self.stack.is_empty() {
                    self.record_count = self.record_count.saturating_add(1);
                    self.state = JsonStreamState::LineStart;
                    Ok(())
                } else {
                    Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "invalid JSONL record in '{entry_name}': unclosed container at newline"
                    )))
                }
            }
            b',' => match self.stack.last() {
                Some(JsonContainer::Array) => {
                    self.state = JsonStreamState::ExpectValue;
                    Ok(())
                }
                Some(JsonContainer::Object) => {
                    self.state = JsonStreamState::ObjectKey;
                    Ok(())
                }
                None => Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "invalid JSONL record in '{entry_name}': unexpected trailing comma"
                ))),
            },
            b']' => {
                if self.stack.last() == Some(&JsonContainer::Array) {
                    let _ = self.stack.pop();
                    self.state = JsonStreamState::AfterValue;
                    Ok(())
                } else {
                    Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "invalid JSONL record in '{entry_name}': mismatched ']'"
                    )))
                }
            }
            b'}' => {
                if self.stack.last() == Some(&JsonContainer::Object) {
                    let _ = self.stack.pop();
                    self.state = JsonStreamState::AfterValue;
                    Ok(())
                } else {
                    Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "invalid JSONL record in '{entry_name}': mismatched '}}'"
                    )))
                }
            }
            _ => Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': trailing token byte 0x{b:02x}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests;
