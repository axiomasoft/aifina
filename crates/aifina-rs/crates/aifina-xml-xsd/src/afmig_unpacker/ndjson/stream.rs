use super::{JsonNumState, JsonStreamState, StreamingNdjsonValidator};
use crate::XmlXsdError;

impl StreamingNdjsonValidator {
    pub(in super::super) fn feed(
        &mut self,
        chunk: &[u8],
        entry_name: &str,
    ) -> Result<(), XmlXsdError> {
        self.validate_utf8_chunk(chunk, entry_name)?;
        for &b in chunk {
            match self.state {
                JsonStreamState::LineStart => match b {
                    b' ' | b'\t' | b'\r' | b'\n' => {}
                    _ => self.start_value(b, entry_name)?,
                },
                JsonStreamState::ExpectValue => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b'\n' => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': unexpected newline expecting value"
                        )));
                    }
                    _ => self.start_value(b, entry_name)?,
                },
                JsonStreamState::ArrayStart => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b']' => {
                        let _ = self.stack.pop();
                        self.state = JsonStreamState::AfterValue;
                    }
                    b'\n' => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': unclosed array at newline"
                        )));
                    }
                    _ => self.start_value(b, entry_name)?,
                },
                JsonStreamState::ObjectStart => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b'}' => {
                        let _ = self.stack.pop();
                        self.state = JsonStreamState::AfterValue;
                    }
                    b'"' => self.state = JsonStreamState::InString { is_key: true },
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': expected object key or '}}'"
                        )));
                    }
                },
                JsonStreamState::ObjectKey => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b'"' => self.state = JsonStreamState::InString { is_key: true },
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': expected object key string"
                        )));
                    }
                },
                JsonStreamState::ObjectColon => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b':' => self.state = JsonStreamState::ExpectValue,
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': expected ':' after object key"
                        )));
                    }
                },
                JsonStreamState::AfterValue => self.handle_after_value(b, entry_name)?,
                JsonStreamState::InString { is_key } => match b {
                    b'"' => {
                        self.state = if is_key {
                            JsonStreamState::ObjectColon
                        } else {
                            JsonStreamState::AfterValue
                        };
                    }
                    b'\\' => self.state = JsonStreamState::InStringEscape { is_key },
                    0x00..=0x1F => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': unescaped control char in string"
                        )));
                    }
                    _ => {}
                },
                JsonStreamState::InStringEscape { is_key } => match b {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        self.state = JsonStreamState::InString { is_key };
                    }
                    b'u' => {
                        self.state = JsonStreamState::InStringUnicode { is_key, rem: 4 };
                    }
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': invalid string escape"
                        )));
                    }
                },
                JsonStreamState::InStringUnicode { is_key, rem } => {
                    if !b.is_ascii_hexdigit() {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': invalid \\uXXXX escape"
                        )));
                    }
                    if rem <= 1 {
                        self.state = JsonStreamState::InString { is_key };
                    } else {
                        self.state = JsonStreamState::InStringUnicode {
                            is_key,
                            rem: rem - 1,
                        };
                    }
                }
                JsonStreamState::InKeyword { target, pos } => {
                    if pos < target.len() && b == target[pos] {
                        if pos + 1 == target.len() {
                            self.state = JsonStreamState::AfterValue;
                        } else {
                            self.state = JsonStreamState::InKeyword {
                                target,
                                pos: pos + 1,
                            };
                        }
                    } else {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': malformed literal"
                        )));
                    }
                }
                JsonStreamState::InNumber(ns) => match (ns, b) {
                    (JsonNumState::AfterMinus, b'0') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::LeadingZero);
                    }
                    (JsonNumState::AfterMinus, b'1'..=b'9') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::IntDigits);
                    }
                    (JsonNumState::LeadingZero, b'.') | (JsonNumState::IntDigits, b'.') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::AfterDot);
                    }
                    (JsonNumState::LeadingZero, b'e' | b'E')
                    | (JsonNumState::IntDigits, b'e' | b'E')
                    | (JsonNumState::FracDigits, b'e' | b'E') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::AfterExp);
                    }
                    (JsonNumState::IntDigits, b'0'..=b'9') => {}
                    (JsonNumState::AfterDot, b'0'..=b'9')
                    | (JsonNumState::FracDigits, b'0'..=b'9') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::FracDigits);
                    }
                    (JsonNumState::AfterExp, b'+' | b'-') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::AfterExpSign);
                    }
                    (JsonNumState::AfterExp, b'0'..=b'9')
                    | (JsonNumState::AfterExpSign, b'0'..=b'9')
                    | (JsonNumState::ExpDigits, b'0'..=b'9') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::ExpDigits);
                    }
                    (
                        JsonNumState::LeadingZero
                        | JsonNumState::IntDigits
                        | JsonNumState::FracDigits
                        | JsonNumState::ExpDigits,
                        _,
                    ) => {
                        self.state = JsonStreamState::AfterValue;
                        self.handle_after_value(b, entry_name)?;
                    }
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': malformed number"
                        )));
                    }
                },
            }
        }
        Ok(())
    }

    pub(in super::super) fn finish(self, entry_name: &str) -> Result<u64, XmlXsdError> {
        if self.utf8_carry_len > 0 {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "truncated UTF-8 sequence at EOF in '{entry_name}'"
            )));
        }
        if !self.stack.is_empty() {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': unclosed container at EOF"
            )));
        }
        match self.state {
            JsonStreamState::LineStart => Ok(self.record_count),
            JsonStreamState::AfterValue
            | JsonStreamState::InNumber(
                JsonNumState::LeadingZero
                | JsonNumState::IntDigits
                | JsonNumState::FracDigits
                | JsonNumState::ExpDigits,
            ) => Ok(self.record_count.saturating_add(1)),
            _ => Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': truncated value at EOF"
            ))),
        }
    }
}
