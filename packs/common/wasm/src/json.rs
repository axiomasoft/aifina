//! Strict zero-float JSON parser and RFC 8785 JCS canonicalizer (`#![forbid(unsafe_code)]`).

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::math::{PackErr, cmp_jcs_key, parse_i64_str, parse_i64_unbounded};

/// Strict zero-float JSON value DOM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JVal {
    /// JSON `null`.
    Null,
    /// JSON boolean.
    Bool(bool),
    /// Signed 64-bit integer (non-float).
    Int(i64),
    /// UTF-8 string.
    Str(String),
    /// Ordered JSON array.
    Array(Vec<JVal>),
    /// JSON object keyed by string.
    Object(BTreeMap<String, JVal>),
}

/// Parses strict RFC 8259 JSON rejecting floating-point tokens and duplicate object keys.
pub fn parse_json(input: &str) -> Result<JVal, PackErr> {
    let mut p = Parser {
        input,
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(PackErr::invalid("trailing bytes after JSON value"));
    }
    Ok(val)
}

/// Serializes [`JVal`] into canonical RFC 8785 JCS text.
#[must_use]
pub fn to_jcs_string(val: &JVal) -> String {
    let mut out = String::new();
    write_jcs(val, &mut out);
    out
}

fn write_jcs(val: &JVal, out: &mut String) {
    match val {
        JVal::Null => out.push_str("null"),
        JVal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JVal::Int(n) => out.push_str(&n.to_string()),
        JVal::Str(s) => write_json_str(s, out),
        JVal::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_jcs(item, out);
            }
            out.push(']');
        }
        JVal::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&String, &JVal)> = map.iter().collect();
            entries.sort_by(|a, b| cmp_jcs_key(a.0, b.0));
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_str(k, out);
                out.push(':');
                write_jcs(v, out);
            }
            out.push('}');
        }
    }
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

struct Parser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
    fn parse_value(&mut self, depth: usize) -> Result<JVal, PackErr> {
        if depth > 64 {
            return Err(PackErr::invalid("JSON nesting depth exceeded"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.expect_lit(b"null").map(|()| JVal::Null),
            Some(b't') => self.expect_lit(b"true").map(|()| JVal::Bool(true)),
            Some(b'f') => self.expect_lit(b"false").map(|()| JVal::Bool(false)),
            Some(b'"') => self.parse_string().map(JVal::Str),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'-' | b'0'..=b'9') => self.parse_int().map(JVal::Int),
            _ => Err(PackErr::invalid("unexpected JSON token")),
        }
    }
    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), PackErr> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(PackErr::invalid("invalid JSON literal"))
        }
    }
    fn parse_int(&mut self) -> Result<i64, PackErr> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if matches!(b, b'.' | b'e' | b'E') {
                return Err(PackErr::invalid(
                    "floating-point JSON numbers are forbidden",
                ));
            } else {
                break;
            }
        }
        parse_i64_unbounded(&self.input[start..self.pos])
    }
    fn parse_string(&mut self) -> Result<String, PackErr> {
        if self.peek() != Some(b'"') {
            return Err(PackErr::invalid("expected '\"'"));
        }
        self.pos += 1;
        let mut out = String::new();
        let mut span = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                out.push_str(&self.input[span..self.pos]);
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                out.push_str(&self.input[span..self.pos]);
                self.pos += 1;
                let esc = self
                    .peek()
                    .ok_or_else(|| PackErr::invalid("unterminated escape"))?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => out.push(self.parse_unicode_escape()?),
                    _ => return Err(PackErr::invalid("invalid JSON escape")),
                }
                span = self.pos;
            } else if b < 0x20 {
                return Err(PackErr::invalid("unescaped control character in string"));
            } else {
                self.pos += 1;
            }
        }
        Err(PackErr::invalid("unterminated JSON string"))
    }
    fn parse_unicode_escape(&mut self) -> Result<char, PackErr> {
        let code = self.parse_hex4()?;
        let cp = if (0xD800..=0xDBFF).contains(&code) {
            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                return Err(PackErr::invalid("unpaired high surrogate"));
            }
            self.pos += 2;
            let low = self.parse_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(PackErr::invalid("invalid low surrogate"));
            }
            0x10000 + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00))
        } else {
            u32::from(code)
        };
        char::from_u32(cp).ok_or_else(|| PackErr::invalid("invalid unicode scalar"))
    }
    fn parse_hex4(&mut self) -> Result<u16, PackErr> {
        let s = self
            .input
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| PackErr::invalid("short \\u"))?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| PackErr::invalid("invalid hex in \\u"))
    }
    fn parse_array(&mut self, depth: usize) -> Result<JVal, PackErr> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JVal::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JVal::Array(items));
                }
                _ => return Err(PackErr::invalid("expected ',' or ']'")),
            }
        }
    }
    fn parse_object(&mut self, depth: usize) -> Result<JVal, PackErr> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JVal::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(PackErr::invalid("expected ':'"));
            }
            self.pos += 1;
            if map.insert(key, self.parse_value(depth)?).is_some() {
                return Err(PackErr::invalid("duplicate JSON object key"));
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JVal::Object(map));
                }
                _ => return Err(PackErr::invalid("expected ',' or '}'")),
            }
        }
    }
}

/// Typed object map alias.
pub type JObj = BTreeMap<String, JVal>;
/// Serializes key-value pairs into a canonical RFC 8785 JCS object string.
#[must_use]
pub fn jcs_obj(entries: &[(&str, JVal)]) -> String {
    to_jcs_string(&JVal::Object(
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect(),
    ))
}
/// Extracts a JSON object reference.
pub fn as_obj<'a>(v: &'a JVal, label: &str) -> Result<&'a JObj, PackErr> {
    if let JVal::Object(m) = v {
        Ok(m)
    } else {
        Err(PackErr::invalid(format!("`{label}` must be object")))
    }
}
/// Extracts a required string field.
pub fn req_str<'a>(obj: &'a JObj, key: &str) -> Result<&'a str, PackErr> {
    if let Some(JVal::Str(s)) = obj.get(key) {
        Ok(s.as_str())
    } else {
        Err(PackErr::invalid(format!("missing string `{key}`")))
    }
}
/// Extracts an optional string field.
pub fn opt_str<'a>(obj: &'a JObj, key: &str) -> Result<Option<&'a str>, PackErr> {
    match obj.get(key) {
        None | Some(JVal::Null) => Ok(None),
        Some(JVal::Str(s)) => Ok(Some(s.as_str())),
        _ => Err(PackErr::invalid(format!("bad opt string `{key}`"))),
    }
}
/// Extracts a required integer field.
pub fn req_i64(obj: &JObj, key: &str) -> Result<i64, PackErr> {
    if let Some(JVal::Int(n)) = obj.get(key) {
        Ok(*n)
    } else {
        Err(PackErr::invalid(format!("missing int `{key}`")))
    }
}
/// Extracts a required decimal-string monetary integer within GL bounds.
pub fn req_minor_str(obj: &JObj, key: &str) -> Result<i64, PackErr> {
    parse_i64_str(req_str(obj, key)?)
}
/// Extracts a required boolean field.
pub fn req_bool(obj: &JObj, key: &str) -> Result<bool, PackErr> {
    if let Some(JVal::Bool(b)) = obj.get(key) {
        Ok(*b)
    } else {
        Err(PackErr::invalid(format!("missing bool `{key}`")))
    }
}
/// Extracts an optional boolean field.
pub fn opt_bool(obj: &JObj, key: &str, fallback: bool) -> Result<bool, PackErr> {
    match obj.get(key) {
        None | Some(JVal::Null) => Ok(fallback),
        Some(JVal::Bool(b)) => Ok(*b),
        _ => Err(PackErr::invalid(format!("bad opt bool `{key}`"))),
    }
}
/// Extracts a required object field.
pub fn req_obj<'a>(obj: &'a JObj, key: &str) -> Result<&'a JObj, PackErr> {
    if let Some(JVal::Object(m)) = obj.get(key) {
        Ok(m)
    } else {
        Err(PackErr::invalid(format!("missing object `{key}`")))
    }
}
/// Extracts a required array field.
pub fn req_arr<'a>(obj: &'a JObj, key: &str) -> Result<&'a [JVal], PackErr> {
    if let Some(JVal::Array(a)) = obj.get(key) {
        Ok(a.as_slice())
    } else {
        Err(PackErr::invalid(format!("missing array `{key}`")))
    }
}
