//! Pure streaming offline XML/XSD structural validator (`AIFINA_OP_VALIDATE_XML_XSD = 0x0201`)
//! on `quick-xml = "0.37"`.
//!
//! Responsibilities (`ADR-002`, invariant `P9`):
//! - Zero network I/O and hard rejection (`status 31`) of `<!DOCTYPE`, `<!ENTITY`, external
//!   `xsi:schemaLocation="http..."`, and external `xs:import` / `xs:include` URIs.
//! - Structural validation of elements, required child sequences, required attributes, and GNIVC
//!   Table #970 lexical types (`N(19.2)`, `N(26.11)`, `N(15)`, `T(=20)`, `DATE`, INN, KPP, OKTMO,
//!   KBK, KVO, line `5б` `НомСчФПродАв`/`ДатаСчФПродАв`) with deterministic `status 32`.
//! - Optional extraction of canonical XML cell coordinates for downstream Dart evaluation.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::str::FromStr;
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::XmlXsdError;
use crate::encoding_1c::decode_fns_xml;

/// Maximum permitted XML element nesting depth (anti-DoS).
const MAX_XML_DEPTH: usize = 64;

/// GNIVC FNS Table #970 lexical type constraint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GnivcType {
    /// Decimal numeric type `N(total_digits.fraction_digits)` or integer `N(total_digits)`.
    Numeric {
        /// Maximum total number of decimal digits (excluding sign and decimal point).
        total_digits: u8,
        /// Maximum fractional digits (`0` for integer `N(15)`).
        fraction_digits: u8,
        /// Whether a leading `-` sign is permitted.
        allow_negative: bool,
    },
    /// Exact character length `T(=len)` (e.g. `T(=20)` for KBK).
    TextExact {
        /// Required exact character count.
        len: usize,
        /// Whether all characters must be ASCII digits.
        digits_only: bool,
    },
    /// Bounded text length `T(min..=max)`.
    TextRange {
        /// Minimum character length.
        min: usize,
        /// Maximum character length.
        max: usize,
    },
    /// Russian calendar date `DD.MM.YYYY`.
    DateRu,
    /// ISO calendar date `YYYY-MM-DD`.
    DateIso,
    /// Russian Taxpayer Identification Number (10 digits UL or 12 digits FL/IP).
    Inn,
    /// Russian Tax Registration Reason Code (`\d{4}[0-9A-Z]{2}\d{3}`).
    Kpp,
    /// Russian Municipal Territory Code (`8` or `11` digits).
    Oktmo,
    /// Russian Budget Classification Code (`20` digits, `T(=20)`).
    Kbk,
    /// VAT Operation Type Code (`2` digits, `01..=99`).
    Kvo,
    /// Fixed enumeration of allowed string literals.
    Enum {
        /// Allowed literal values.
        values: Vec<String>,
    },
    /// Boolean lexical type (`true`, `false`, `1`, `0`).
    Bool,
    /// General compiled XSD simpleType restriction facets (zero float arithmetic; exact `Decimal`).
    XsdRestriction {
        /// Base XSD primitive (`string`, `decimal`, `integer`, `date`, `boolean`).
        base: String,
        /// Optional exact length (`xs:length`).
        #[serde(default)]
        exact_length: Option<usize>,
        /// Optional minimum length (`xs:minLength`).
        #[serde(default)]
        min_length: Option<usize>,
        /// Optional maximum length (`xs:maxLength`).
        #[serde(default)]
        max_length: Option<usize>,
        /// Optional `xs:totalDigits`.
        #[serde(default)]
        total_digits: Option<u8>,
        /// Optional `xs:fractionDigits`.
        #[serde(default)]
        fraction_digits: Option<u8>,
        /// Optional inclusive lower bound as decimal string (`xs:minInclusive`).
        #[serde(default)]
        min_inclusive: Option<String>,
        /// Optional inclusive upper bound as decimal string (`xs:maxInclusive`).
        #[serde(default)]
        max_inclusive: Option<String>,
        /// Optional allowed enumeration values (`xs:enumeration`).
        #[serde(default)]
        enumerations: Vec<String>,
        /// Optional XSD lexical pattern (`xs:pattern`).
        #[serde(default)]
        pattern: Option<String>,
    },
}

fn default_one() -> usize {
    1
}

/// Child element particle rule (`minOccurs` / `maxOccurs`) inside a compiled XSD element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdChildSpec {
    /// Child element local name.
    pub name: String,
    /// Minimum required occurrences (`xs:element/@minOccurs`, default `1`).
    #[serde(default = "default_one")]
    pub min_occurs: usize,
    /// Maximum allowed occurrences (`None` means `unbounded`; default `Some(1)` in XSD).
    #[serde(default)]
    pub max_occurs: Option<usize>,
}

/// Attribute specification inside a compiled offline XSD element rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdAttributeSpec {
    /// Attribute local name.
    pub name: String,
    /// Whether this attribute is mandatory (`use="required"`).
    pub required: bool,
    /// Whether this attribute is forbidden (`use="prohibited"`).
    #[serde(default)]
    pub prohibited: bool,
    /// Optional GNIVC lexical type constraint.
    pub gnivc_type: Option<GnivcType>,
}

/// Single mutually exclusive branch inside an `<xs:choice>` compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdChoiceBranch {
    /// Direct child element names belonging to this branch.
    pub elements: Vec<String>,
    /// Required child element names when this branch is selected (`minOccurs >= 1` within branch).
    #[serde(default)]
    pub required_when_selected: Vec<String>,
    /// Minimum occurrences of each child element per single selection of this branch.
    #[serde(default)]
    pub element_min_occurs: BTreeMap<String, usize>,
    /// Maximum occurrences of each child element per single selection of this branch (`None` = `unbounded`).
    #[serde(default)]
    pub element_max_occurs: BTreeMap<String, Option<usize>>,
    /// Ordered sequence slot per child element name within a single selection of this branch
    /// when the branch is a non-repeating `<xs:sequence>` (empty for unordered branches).
    #[serde(default)]
    pub sequence_slots: BTreeMap<String, usize>,
    /// Whether this branch can match empty content (e.g. `<xs:element minOccurs="0"/>`).
    #[serde(default)]
    pub emptiable: bool,
}

/// Compiled `<xs:choice>` compositor constraint (top-level or nested inside `<xs:sequence>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdChoiceGroup {
    /// Minimum occurrences required for the `<xs:choice>` group (`minOccurs`, default `1`).
    pub min_occurs: usize,
    /// Maximum occurrences permitted for the `<xs:choice>` group (`maxOccurs`, default `Some(1)`).
    #[serde(default)]
    pub max_occurs: Option<usize>,
    /// Mutually exclusive branches of this `<xs:choice>`.
    pub branches: Vec<XsdChoiceBranch>,
}

/// Element specification inside a compiled offline XSD schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdElementSpec {
    /// Canonical XPath-like element path (e.g. `/Файл/Документ/СвСчФакт`).
    pub path: String,
    /// Required direct child element names (at least one occurrence each).
    pub required_children: Vec<String>,
    /// Ordered sequence constraint for direct children when non-empty.
    pub sequence_order: Vec<String>,
    /// Sequence slot index per child element name (supports nested `<xs:choice>` inside `<xs:sequence>`
    /// where all branches of a nested choice share the choice's slot while sibling ordering stays enforced).
    #[serde(default)]
    pub sequence_slots: BTreeMap<String, usize>,
    /// Allowed direct child particles with `minOccurs` / `maxOccurs` bounds.
    #[serde(default)]
    pub allowed_children: Vec<XsdChildSpec>,
    /// Reject any child element not listed in `allowed_children`.
    #[serde(default)]
    pub strict_children: bool,
    /// Reject any attribute not listed in `attributes` (excluding `xmlns`/`xsi:*`).
    #[serde(default)]
    pub strict_attributes: bool,
    /// Whether direct children form a top-level `<xs:choice>` compositor.
    #[serde(default)]
    pub is_choice: bool,
    /// Compiled `<xs:choice>` groups (top-level or nested inside `<xs:sequence>`).
    #[serde(default)]
    pub choice_groups: Vec<XsdChoiceGroup>,
    /// Attribute rules for this element.
    pub attributes: Vec<XsdAttributeSpec>,
    /// Optional GNIVC lexical type for element text content.
    pub text_type: Option<GnivcType>,
}

/// Compiled offline XSD schema representation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineXsdSchema {
    /// Canonical schema identifier (e.g. `ON_NSCHFDOPPR`, `NO_NDS`).
    pub schema_id: String,
    /// Format version (e.g. `5.03`, `5.12`).
    pub format_version: String,
    /// Expected root element local name (typically `Файл`).
    pub root_element: String,
    /// Element rules keyed by canonical slash-separated path.
    pub elements: BTreeMap<String, XsdElementSpec>,
}

/// Offline catalog of compiled FNS/SFR XSD schemas (loaded from `.atcp` bytes or built-in).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct XsdCatalogPack {
    /// Schemas keyed by `(schema_id, format_version)` or `schema_id@format_version`.
    pub schemas: BTreeMap<String, OfflineXsdSchema>,
}

/// Options for `validate_xml_xsd`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct XsdValidationOptions {
    /// Explicit schema selector (`schema_id@format_version`); auto-detected from XML when `None`.
    pub schema_key: Option<String>,
    /// Extract canonical cell coordinates (`path`, `target`, `value`) into the report.
    pub extract_cells: bool,
}

impl Default for XsdValidationOptions {
    fn default() -> Self {
        Self {
            schema_key: None,
            extract_cells: true,
        }
    }
}

/// Single structural or GNIVC lexical violation recorded during offline validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdViolation {
    /// Canonical XML element path where the violation occurred.
    pub xml_path: String,
    /// Attribute or child element name involved.
    pub target: String,
    /// Violation code (`MISSING_REQUIRED_ATTR`, `MISSING_REQUIRED_CHILD`, `SEQUENCE_ORDER`, `GNIVC_LEXICAL`).
    pub code: String,
    /// Human-readable deterministic explanation.
    pub message: String,
}

/// Extracted canonical coordinate from validated XML for downstream Dart evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedXmlCell {
    /// Canonical slash-separated element path.
    pub xml_path: String,
    /// Attribute name (or `#text` for element text content).
    pub target: String,
    /// Exact string value.
    pub value: String,
}

/// Deterministic validation report returned as RFC 8785 JCS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdValidationReport {
    /// Whether the XML document passed all structural and lexical checks.
    pub valid: bool,
    /// Matched schema identifier.
    pub schema_id: String,
    /// Matched format version.
    pub format_version: String,
    /// Detected source encoding (`windows-1251`, `UTF-8`, etc.).
    pub detected_encoding: String,
    /// Lowercase hex SHA-256 of the raw untouched input bytes.
    pub raw_sha256: String,
    /// Structural and GNIVC lexical violations (empty when `valid == true`).
    pub violations: Vec<XsdViolation>,
    /// Extracted canonical XML cell coordinates when requested.
    pub extracted_cells: Vec<ExtractedXmlCell>,
}

impl XsdCatalogPack {
    /// Constructs a catalog containing baseline structural schemas for all 9 statutory FNS/SFR
    /// forms (`ON_NSCHFDOPPR 5.03`, `ON_NKORSCHFDOPPR 5.02`, `NO_NDS 5.12`, `1110355 5.03`,
    /// `6-НДФЛ`, `РСВ`, `ЕФС-1`, `ON_DOCNPNO 5.03`, `БФО 5.11`).
    #[must_use]
    pub fn builtin_fns_sfr_baseline() -> Self {
        let mut pack = Self::default();
        for schema in [
            schema_upd_503(),
            schema_ukd_502(),
            schema_nds_512(),
            schema_uved_1110355_503(),
            schema_ndfl6(),
            schema_rsv(),
            schema_efs1(),
            schema_docnpno_503(),
            schema_bfo_511(),
        ] {
            let key = format!("{}@{}", schema.schema_id, schema.format_version);
            pack.schemas.insert(key, schema);
        }
        pack
    }

    /// Loads a catalog from serialized JSON bytes, raw `.xsd` XML bytes, or falls back to the
    /// baseline pack when `pack_bytes` is empty.
    pub fn from_bytes(pack_bytes: &[u8]) -> Result<Self, XmlXsdError> {
        if pack_bytes.is_empty() {
            return Ok(Self::builtin_fns_sfr_baseline());
        }
        let trimmed_start = pack_bytes
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .unwrap_or(0);
        let head = &pack_bytes[trimmed_start..];

        if head.starts_with(b"{") {
            let parsed: Self = serde_json::from_slice(pack_bytes).map_err(|err| {
                XmlXsdError::InvalidInput(format!("invalid XSD catalog JSON pack: {err}"))
            })?;
            return Ok(parsed);
        }

        if head.starts_with(b"<") {
            let compiled = compile_raw_xsd_bytes(pack_bytes)?;
            let mut pack = Self::default();
            let key = format!("{}@{}", compiled.schema_id, compiled.format_version);
            pack.schemas.insert(key, compiled);
            return Ok(pack);
        }

        Err(XmlXsdError::InvalidInput(
            "unrecognized XSD catalog pack format (expected JSON catalog or raw .xsd)".to_owned(),
        ))
    }

    /// Resolves a schema by explicit key or by inspecting `ИдФайл` / `ВерсФорм` / root tag.
    #[must_use]
    pub fn resolve(
        &self,
        explicit_key: Option<&str>,
        root_tag: &str,
        id_file: Option<&str>,
        vers_form: Option<&str>,
    ) -> Option<&OfflineXsdSchema> {
        if let Some(key) = explicit_key {
            if let Some(s) = self.schemas.get(key) {
                return Some(s);
            }
            if let Some(s) = self
                .schemas
                .values()
                .find(|s| s.schema_id.eq_ignore_ascii_case(key))
            {
                return Some(s);
            }
        }

        if let Some(id) = id_file {
            let upper = id.to_ascii_uppercase();
            for schema in self.schemas.values() {
                if upper.starts_with(&schema.schema_id.to_ascii_uppercase()) {
                    if let Some(vf) = vers_form {
                        if schema.format_version == vf {
                            return Some(schema);
                        }
                    } else {
                        return Some(schema);
                    }
                }
            }
            for schema in self.schemas.values() {
                if upper.starts_with(&schema.schema_id.to_ascii_uppercase()) {
                    return Some(schema);
                }
            }
        }

        if let Some(vf) = vers_form
            && let Some(s) = self
                .schemas
                .values()
                .find(|s| s.format_version == vf && s.root_element == root_tag)
        {
            return Some(s);
        }

        if self.schemas.len() == 1 {
            return self.schemas.values().next();
        }

        self.schemas.values().find(|s| s.root_element == root_tag)
    }
}

/// Validates a single value against a GNIVC Table #970 lexical type.
pub fn validate_gnivc_lexical(value: &str, expected: &GnivcType) -> Result<(), String> {
    match expected {
        GnivcType::Numeric {
            total_digits,
            fraction_digits,
            allow_negative,
        } => validate_numeric_lexical(value, *total_digits, *fraction_digits, *allow_negative),
        GnivcType::TextExact { len, digits_only } => {
            let count = value.chars().count();
            if count != *len {
                return Err(format!("expected exact length {len}, got {count}"));
            }
            if *digits_only && !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err("expected ASCII digits only".to_owned());
            }
            Ok(())
        }
        GnivcType::TextRange { min, max } => {
            let count = value.chars().count();
            if count < *min || count > *max {
                return Err(format!("expected length in {min}..={max}, got {count}"));
            }
            Ok(())
        }
        GnivcType::DateRu => validate_date_ru(value),
        GnivcType::DateIso => validate_date_iso(value),
        GnivcType::Inn => {
            let len = value.len();
            if (len == 10 || len == 12) && value.bytes().all(|b| b.is_ascii_digit()) {
                Ok(())
            } else {
                Err(format!(
                    "invalid INN lexical format '{value}' (expected 10 or 12 digits)"
                ))
            }
        }
        GnivcType::Kpp => {
            let b = value.as_bytes();
            let ok = b.len() == 9
                && b[0..4].iter().all(u8::is_ascii_digit)
                && b[4..6]
                    .iter()
                    .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
                && b[6..9].iter().all(u8::is_ascii_digit);
            if ok {
                Ok(())
            } else {
                Err(format!("invalid KPP lexical format '{value}'"))
            }
        }
        GnivcType::Oktmo => {
            let len = value.len();
            if (len == 8 || len == 11) && value.bytes().all(|b| b.is_ascii_digit()) {
                Ok(())
            } else {
                Err(format!(
                    "invalid OKTMO lexical format '{value}' (expected 8 or 11 digits)"
                ))
            }
        }
        GnivcType::Kbk => {
            if value.len() == 20 && value.bytes().all(|b| b.is_ascii_digit()) {
                Ok(())
            } else {
                Err(format!(
                    "invalid KBK lexical format '{value}' (expected T(=20) digits)"
                ))
            }
        }
        GnivcType::Kvo => {
            if value.len() == 2 && value.bytes().all(|b| b.is_ascii_digit()) {
                Ok(())
            } else {
                Err(format!(
                    "invalid KVO lexical format '{value}' (expected 2 digits)"
                ))
            }
        }
        GnivcType::Enum { values } => {
            if values.iter().any(|allowed| allowed == value) {
                Ok(())
            } else {
                Err(format!(
                    "value '{value}' not in allowed enumeration {values:?}"
                ))
            }
        }
        GnivcType::Bool => {
            if matches!(value, "true" | "false" | "1" | "0") {
                Ok(())
            } else {
                Err(format!("invalid xs:boolean lexical value '{value}'"))
            }
        }
        GnivcType::XsdRestriction {
            base,
            exact_length,
            min_length,
            max_length,
            total_digits,
            fraction_digits,
            min_inclusive,
            max_inclusive,
            enumerations,
            pattern,
        } => validate_xsd_restriction_lexical(
            value,
            base,
            *exact_length,
            *min_length,
            *max_length,
            *total_digits,
            *fraction_digits,
            min_inclusive.as_deref(),
            max_inclusive.as_deref(),
            enumerations,
            pattern.as_deref(),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_xsd_restriction_lexical(
    value: &str,
    base: &str,
    exact_length: Option<usize>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    total_digits: Option<u8>,
    fraction_digits: Option<u8>,
    min_inclusive: Option<&str>,
    max_inclusive: Option<&str>,
    enumerations: &[String],
    pattern: Option<&str>,
) -> Result<(), String> {
    if !enumerations.is_empty() && !enumerations.iter().any(|e| e == value) {
        return Err(format!(
            "value '{value}' not in XSD enumeration {enumerations:?}"
        ));
    }

    let char_len = value.chars().count();
    if let Some(exact) = exact_length
        && char_len != exact
    {
        return Err(format!(
            "value '{value}' length {char_len} != xs:length({exact})"
        ));
    }
    if let Some(min_l) = min_length
        && char_len < min_l
    {
        return Err(format!(
            "value '{value}' length {char_len} < xs:minLength({min_l})"
        ));
    }
    if let Some(max_l) = max_length
        && char_len > max_l
    {
        return Err(format!(
            "value '{value}' length {char_len} > xs:maxLength({max_l})"
        ));
    }

    match base {
        "boolean" => {
            if !matches!(value, "true" | "false" | "1" | "0") {
                return Err(format!("invalid xs:boolean value '{value}'"));
            }
        }
        "date" => {
            validate_date_iso(value)?;
        }
        "integer" | "int" | "long" | "short" | "byte" | "nonNegativeInteger"
        | "positiveInteger" | "unsignedInt" | "unsignedLong" | "decimal" => {
            let is_int = base != "decimal";
            let eff_frac = if is_int {
                0
            } else {
                fraction_digits.unwrap_or(28)
            };
            let eff_total = total_digits.unwrap_or(28);
            let allow_neg = !matches!(
                base,
                "nonNegativeInteger" | "positiveInteger" | "unsignedInt" | "unsignedLong"
            );
            validate_numeric_lexical(value, eff_total, eff_frac, allow_neg)?;
            let dec = Decimal::from_str(value)
                .map_err(|e| format!("invalid decimal value '{value}': {e}"))?;
            if base == "positiveInteger" && dec <= Decimal::ZERO {
                return Err(format!("xs:positiveInteger must be > 0, got '{value}'"));
            }
            if let Some(min_str) = min_inclusive
                && let Ok(min_d) = Decimal::from_str(min_str)
                && dec < min_d
            {
                return Err(format!("value '{value}' < xs:minInclusive({min_str})"));
            }
            if let Some(max_str) = max_inclusive
                && let Ok(max_d) = Decimal::from_str(max_str)
                && dec > max_d
            {
                return Err(format!("value '{value}' > xs:maxInclusive({max_str})"));
            }
        }
        _ => {}
    }

    if let Some(pat) = pattern
        && !match_xsd_pattern(pat, value)
    {
        return Err(format!("value '{value}' does not match xs:pattern '{pat}'"));
    }

    Ok(())
}

/// Deterministic, step-bounded matcher for XSD `<xs:pattern>` regular expressions (anchored full
/// match per XML Schema Part 2 §F, supporting literals, `\d`, `\w`, `\s`, `.`, `[...]`, `[^...]`,
/// `(a|b)`, `?`, `*`, `+`, `{m}`, `{m,n}`, `{m,}`).
fn match_xsd_pattern(pattern: &str, text: &str) -> bool {
    let p = pattern
        .strip_prefix('^')
        .unwrap_or(pattern)
        .strip_suffix('$')
        .unwrap_or(pattern);
    let chars: Vec<char> = text.chars().collect();
    let mut budget = 20_000usize;
    match_pat_alts(p, &chars, 0, &mut budget).contains(&chars.len())
}

fn split_top_level_alts(pat: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth_paren = 0usize;
    let mut in_bracket = false;
    let mut escaped = false;
    let mut start = 0usize;
    for (idx, ch) in pat.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '[' if !in_bracket => in_bracket = true,
            ']' if in_bracket => in_bracket = false,
            '(' if !in_bracket => depth_paren += 1,
            ')' if !in_bracket => depth_paren = depth_paren.saturating_sub(1),
            '|' if !in_bracket && depth_paren == 0 => {
                out.push(&pat[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(&pat[start..]);
    out
}

fn match_pat_alts(pat: &str, chars: &[char], pos: usize, budget: &mut usize) -> BTreeSet<usize> {
    let mut results = BTreeSet::new();
    for alt in split_top_level_alts(pat) {
        for end_pos in match_pat_seq(alt, chars, pos, budget) {
            results.insert(end_pos);
        }
    }
    results
}

#[derive(Clone)]
enum PatAtom<'a> {
    Any,
    Digit,
    Word,
    Space,
    Literal(char),
    Class { negated: bool, spec: &'a str },
    Group(&'a str),
}

fn parse_pat_tokens(seq: &str) -> Vec<(PatAtom<'_>, usize, Option<usize>)> {
    let mut tokens = Vec::new();
    let bytes = seq.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let atom = match bytes[i] {
            b'\\' if i + 1 < bytes.len() => {
                let next_ch = seq[i + 1..].chars().next().unwrap_or('\\');
                i += 1 + next_ch.len_utf8();
                match next_ch {
                    'd' => PatAtom::Digit,
                    'w' => PatAtom::Word,
                    's' => PatAtom::Space,
                    c => PatAtom::Literal(c),
                }
            }
            b'.' => {
                i += 1;
                PatAtom::Any
            }
            b'[' => {
                let start = i + 1;
                let mut j = start;
                let mut esc = false;
                while j < bytes.len() {
                    if esc {
                        esc = false;
                    } else if bytes[j] == b'\\' {
                        esc = true;
                    } else if bytes[j] == b']' && j > start {
                        break;
                    }
                    j += 1;
                }
                let raw_spec = &seq[start..j.min(bytes.len())];
                i = (j + 1).min(bytes.len());
                if let Some(rest) = raw_spec.strip_prefix('^') {
                    PatAtom::Class {
                        negated: true,
                        spec: rest,
                    }
                } else {
                    PatAtom::Class {
                        negated: false,
                        spec: raw_spec,
                    }
                }
            }
            b'(' => {
                let start = i + 1;
                let mut depth = 1usize;
                let mut j = start;
                let mut esc = false;
                let mut in_br = false;
                while j < bytes.len() && depth > 0 {
                    if esc {
                        esc = false;
                    } else {
                        match bytes[j] {
                            b'\\' => esc = true,
                            b'[' if !in_br => in_br = true,
                            b']' if in_br => in_br = false,
                            b'(' if !in_br => depth += 1,
                            b')' if !in_br => depth -= 1,
                            _ => {}
                        }
                    }
                    if depth > 0 {
                        j += 1;
                    }
                }
                let inner = &seq[start..j.min(bytes.len())];
                i = (j + 1).min(bytes.len());
                PatAtom::Group(inner)
            }
            _ => {
                let ch = seq[i..].chars().next().unwrap_or('\0');
                i += ch.len_utf8();
                PatAtom::Literal(ch)
            }
        };

        // Parse optional quantifier (`?`, `*`, `+`, `{m}`, `{m,n}`, `{m,}`).
        let (min_q, max_q) = if i < bytes.len() {
            match bytes[i] {
                b'?' => {
                    i += 1;
                    (0, Some(1))
                }
                b'*' => {
                    i += 1;
                    (0, None)
                }
                b'+' => {
                    i += 1;
                    (1, None)
                }
                b'{' => {
                    if let Some(rel_end) = seq[i + 1..].find('}') {
                        let body = &seq[i + 1..i + 1 + rel_end];
                        let parsed = if let Some((a, b)) = body.split_once(',') {
                            let lo = a.trim().parse::<usize>().ok();
                            let hi = if b.trim().is_empty() {
                                Some(None)
                            } else {
                                b.trim().parse::<usize>().ok().map(Some)
                            };
                            lo.zip(hi)
                        } else {
                            body.trim().parse::<usize>().ok().map(|n| (n, Some(n)))
                        };
                        if let Some((lo, hi)) = parsed {
                            i = i + 1 + rel_end + 1;
                            (lo, hi)
                        } else {
                            (1, Some(1))
                        }
                    } else {
                        (1, Some(1))
                    }
                }
                _ => (1, Some(1)),
            }
        } else {
            (1, Some(1))
        };

        tokens.push((atom, min_q, max_q));
    }
    tokens
}

fn char_matches_class(ch: char, negated: bool, spec: &str) -> bool {
    let sc: Vec<char> = spec.chars().collect();
    let mut k = 0usize;
    let mut matched = false;
    while k < sc.len() {
        if sc[k] == '\\' && k + 1 < sc.len() {
            let hit = match sc[k + 1] {
                'd' => ch.is_ascii_digit(),
                'w' => ch.is_alphanumeric() || ch == '_',
                's' => ch.is_whitespace(),
                lit => ch == lit,
            };
            if hit {
                matched = true;
                break;
            }
            k += 2;
        } else if k + 2 < sc.len() && sc[k + 1] == '-' {
            if ch >= sc[k] && ch <= sc[k + 2] {
                matched = true;
                break;
            }
            k += 3;
        } else {
            if ch == sc[k] {
                matched = true;
                break;
            }
            k += 1;
        }
    }
    if negated { !matched } else { matched }
}

fn match_atom_once(
    atom: &PatAtom<'_>,
    chars: &[char],
    pos: usize,
    budget: &mut usize,
) -> BTreeSet<usize> {
    if *budget == 0 {
        return BTreeSet::new();
    }
    *budget = budget.saturating_sub(1);
    let mut out = BTreeSet::new();
    match atom {
        PatAtom::Group(inner) => return match_pat_alts(inner, chars, pos, budget),
        PatAtom::Any => {
            if pos < chars.len() && chars[pos] != '\n' {
                out.insert(pos + 1);
            }
        }
        PatAtom::Digit => {
            if pos < chars.len() && chars[pos].is_ascii_digit() {
                out.insert(pos + 1);
            }
        }
        PatAtom::Word => {
            if pos < chars.len() && (chars[pos].is_alphanumeric() || chars[pos] == '_') {
                out.insert(pos + 1);
            }
        }
        PatAtom::Space => {
            if pos < chars.len() && chars[pos].is_whitespace() {
                out.insert(pos + 1);
            }
        }
        PatAtom::Literal(c) => {
            if pos < chars.len() && chars[pos] == *c {
                out.insert(pos + 1);
            }
        }
        PatAtom::Class { negated, spec } => {
            if pos < chars.len() && char_matches_class(chars[pos], *negated, spec) {
                out.insert(pos + 1);
            }
        }
    }
    out
}

fn match_pat_seq(seq: &str, chars: &[char], start: usize, budget: &mut usize) -> BTreeSet<usize> {
    let tokens = parse_pat_tokens(seq);
    let mut states = BTreeSet::new();
    states.insert(start);

    for (atom, min_q, max_q) in tokens {
        if states.is_empty() || *budget == 0 {
            return BTreeSet::new();
        }
        let mut next_states = BTreeSet::new();
        for s in states {
            let mut cur = BTreeSet::new();
            cur.insert(s);
            let limit = max_q.unwrap_or(chars.len().saturating_sub(s) + 1);
            for rep in 0..=limit {
                if rep >= min_q {
                    next_states.extend(cur.iter().copied());
                }
                if rep == limit || cur.is_empty() || *budget == 0 {
                    break;
                }
                let mut step_next = BTreeSet::new();
                for p in cur {
                    step_next.extend(match_atom_once(&atom, chars, p, budget));
                }
                cur = step_next;
            }
        }
        states = next_states;
    }
    states
}

fn validate_numeric_lexical(
    value: &str,
    total_digits: u8,
    fraction_digits: u8,
    allow_negative: bool,
) -> Result<(), String> {
    if value.is_empty() {
        return Err("empty numeric value".to_owned());
    }
    let body = if let Some(rest) = value.strip_prefix('-') {
        if !allow_negative {
            return Err("negative sign forbidden for unsigned GNIVC numeric type".to_owned());
        }
        rest
    } else {
        value
    };
    if body.is_empty() {
        return Err("numeric value has no digits".to_owned());
    }

    let (int_part, frac_part) = match body.split_once('.') {
        Some((i, f)) => {
            if fraction_digits == 0 {
                return Err(format!(
                    "decimal point forbidden for integer N({total_digits})"
                ));
            }
            if f.is_empty() || f.contains('.') {
                return Err(format!("malformed fractional part in '{value}'"));
            }
            (i, Some(f))
        }
        None => (body, None),
    };

    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("non-digit characters in integer part '{value}'"));
    }

    let frac_len = match frac_part {
        Some(f) => {
            if !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("non-digit characters in fractional part '{value}'"));
            }
            if f.len() > usize::from(fraction_digits) {
                return Err(format!(
                    "fractional digits {} exceed N({total_digits}.{fraction_digits}) limit",
                    f.len()
                ));
            }
            f.len()
        }
        None => 0,
    };

    if int_part.len() + frac_len > usize::from(total_digits) {
        return Err(format!(
            "total digits {} exceed N({total_digits}.{fraction_digits}) limit",
            int_part.len() + frac_len
        ));
    }
    Ok(())
}

fn validate_date_ru(value: &str) -> Result<(), String> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[2] != b'.' || bytes[5] != b'.' {
        return Err(format!("expected DD.MM.YYYY date, got '{value}'"));
    }
    let day: u32 = value[0..2]
        .parse()
        .map_err(|_| format!("invalid day in '{value}'"))?;
    let month: u32 = value[3..5]
        .parse()
        .map_err(|_| format!("invalid month in '{value}'"))?;
    let year: u32 = value[6..10]
        .parse()
        .map_err(|_| format!("invalid year in '{value}'"))?;
    validate_calendar_ymd(year, month, day, value)
}

fn validate_date_iso(value: &str) -> Result<(), String> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(format!("expected YYYY-MM-DD date, got '{value}'"));
    }
    let year: u32 = value[0..4]
        .parse()
        .map_err(|_| format!("invalid year in '{value}'"))?;
    let month: u32 = value[5..7]
        .parse()
        .map_err(|_| format!("invalid month in '{value}'"))?;
    let day: u32 = value[8..10]
        .parse()
        .map_err(|_| format!("invalid day in '{value}'"))?;
    validate_calendar_ymd(year, month, day, value)
}

fn validate_calendar_ymd(year: u32, month: u32, day: u32, raw: &str) -> Result<(), String> {
    if !(1900..=2100).contains(&year) || !(1..=12).contains(&month) {
        return Err(format!("date out of calendar bounds: '{raw}'"));
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    if day < 1 || day > max_day {
        return Err(format!("invalid calendar day in date '{raw}'"));
    }
    Ok(())
}

/// Rejects forbidden XXE / `DOCTYPE` / `ENTITY` / external schema URI constructs in raw decoded
/// XML or XSD text (invariant `P9`, `status 31`).
fn scan_forbidden_xml_constructs(xml_text: &str) -> Result<(), XmlXsdError> {
    let upper = xml_text.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "<!DOCTYPE declaration is strictly forbidden (XXE/P9 guard)".to_owned(),
        ));
    }
    if upper.contains("<!ENTITY") {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "<!ENTITY declaration is strictly forbidden (XXE/Billion Laughs guard)".to_owned(),
        ));
    }
    Ok(())
}

/// Checks if a schemaLocation / import URI points to an external network or traversal resource.
fn is_forbidden_external_uri(uri: &str) -> bool {
    let lower = uri.trim().to_ascii_lowercase();
    lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("ftp://")
        || lower.contains("file://")
        || lower.contains("..")
}

/// Extracts local XML element/attribute name stripping namespace prefix (`ns:Name -> Name`).
fn local_name_str(raw: &[u8]) -> Result<String, XmlXsdError> {
    let s = std::str::from_utf8(raw).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 XML name: {err}"))
    })?;
    Ok(s.rsplit_once(':').map_or(s, |(_, local)| local).to_owned())
}

/// Lightweight AST node parsed from a raw `.xsd` document (Pass 1 of offline XSD compiler).
#[derive(Debug, Clone)]
struct XsdNode {
    tag: String,
    attrs: BTreeMap<String, String>,
    children: Vec<XsdNode>,
}

/// Strips optional XML namespace prefix (`xs:decimal` -> `decimal`, `tns:MyType` -> `MyType`).
fn strip_qname_prefix(qname: &str) -> &str {
    let trimmed = qname.trim();
    trimmed.rsplit_once(':').map_or(trimmed, |(_, local)| local)
}

fn parse_occurs_min(attrs: &BTreeMap<String, String>) -> usize {
    attrs
        .get("minOccurs")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(1)
}

/// Parses XSD `maxOccurs` (`"unbounded"` -> `None`, omitted -> `Some(1)`).
fn parse_occurs_max(attrs: &BTreeMap<String, String>) -> Option<usize> {
    match attrs.get("maxOccurs").map(|s| s.trim()) {
        None => Some(1),
        Some("unbounded") => None,
        Some(v) => v.parse::<usize>().ok().or(Some(1)),
    }
}

fn parse_xsd_dom(xml_text: &str) -> Result<XsdNode, XmlXsdError> {
    let mut reader = Reader::from_str(xml_text);
    reader.config_mut().trim_text(true);

    let mut stack: Vec<XsdNode> = Vec::new();
    let mut root: Option<XsdNode> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                        "XSD nesting depth exceeded {MAX_XML_DEPTH}"
                    )));
                }
                let node = build_xsd_node(e)?;
                stack.push(node);
            }
            Ok(Event::Empty(ref e)) => {
                let node = build_xsd_node(e)?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
            }
            Ok(Event::End(_)) => {
                let finished = stack.pop().ok_or_else(|| {
                    XmlXsdError::XmlMalformedOrEncoding("unbalanced closing tag in .xsd".to_owned())
                })?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(finished);
                } else {
                    root = Some(finished);
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden inside .xsd schema".to_owned(),
                ));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "malformed .xsd schema: {err}"
                )));
            }
        }
    }

    root.ok_or_else(|| XmlXsdError::XmlMalformedOrEncoding("empty .xsd schema document".to_owned()))
}

fn build_xsd_node(e: &BytesStart<'_>) -> Result<XsdNode, XmlXsdError> {
    let tag = local_name_str(e.name().as_ref())?;
    let mut attrs = BTreeMap::new();
    for attr_res in e.attributes() {
        let attr = attr_res.map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("malformed XSD attribute: {err}"))
        })?;
        let key = local_name_str(attr.key.as_ref())?;
        let val = attr
            .unescape_value()
            .map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!("invalid XSD attribute value: {err}"))
            })?
            .into_owned();
        attrs.insert(key, val);
    }

    if matches!(tag.as_str(), "import" | "include" | "redefine")
        && let Some(loc) = attrs.get("schemaLocation")
        && is_forbidden_external_uri(loc)
    {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "external xs:{tag} schemaLocation '{loc}' is strictly forbidden (P9 offline law)"
        )));
    }

    Ok(XsdNode {
        tag,
        attrs,
        children: Vec::new(),
    })
}

struct XsdEnv<'a> {
    top_elements: BTreeMap<String, &'a XsdNode>,
    complex_types: BTreeMap<String, &'a XsdNode>,
    simple_types: BTreeMap<String, &'a XsdNode>,
    top_attributes: BTreeMap<String, &'a XsdNode>,
    attr_groups: BTreeMap<String, &'a XsdNode>,
}

#[derive(Default, Clone)]
struct SimpleFacetAcc {
    base: Option<String>,
    exact_length: Option<usize>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    total_digits: Option<u8>,
    fraction_digits: Option<u8>,
    min_inclusive: Option<String>,
    max_inclusive: Option<String>,
    enumerations: Vec<String>,
    pattern: Option<String>,
}

impl SimpleFacetAcc {
    fn is_constrained(&self) -> bool {
        self.exact_length.is_some()
            || self.min_length.is_some()
            || self.max_length.is_some()
            || self.total_digits.is_some()
            || self.fraction_digits.is_some()
            || self.min_inclusive.is_some()
            || self.max_inclusive.is_some()
            || !self.enumerations.is_empty()
            || self.pattern.is_some()
            || self.base.as_deref().is_some_and(|b| {
                matches!(
                    b,
                    "boolean"
                        | "date"
                        | "integer"
                        | "int"
                        | "long"
                        | "short"
                        | "byte"
                        | "nonNegativeInteger"
                        | "positiveInteger"
                        | "unsignedInt"
                        | "unsignedLong"
                        | "decimal"
                )
            })
    }

    fn into_gnivc_type(self) -> Option<GnivcType> {
        if !self.is_constrained() {
            return None;
        }
        Some(GnivcType::XsdRestriction {
            base: self.base.unwrap_or_else(|| "string".to_owned()),
            exact_length: self.exact_length,
            min_length: self.min_length,
            max_length: self.max_length,
            total_digits: self.total_digits,
            fraction_digits: self.fraction_digits,
            min_inclusive: self.min_inclusive,
            max_inclusive: self.max_inclusive,
            enumerations: self.enumerations,
            pattern: self.pattern,
        })
    }
}

fn resolve_simple_type_by_name(name: &str, env: &XsdEnv<'_>, depth: usize) -> SimpleFacetAcc {
    if depth >= MAX_XML_DEPTH {
        return SimpleFacetAcc::default();
    }
    let local = strip_qname_prefix(name);
    if let Some(st_node) = env.simple_types.get(local) {
        return resolve_simple_type_node(st_node, env, depth + 1);
    }
    SimpleFacetAcc {
        base: Some(local.to_owned()),
        ..SimpleFacetAcc::default()
    }
}

fn resolve_simple_type_node(node: &XsdNode, env: &XsdEnv<'_>, depth: usize) -> SimpleFacetAcc {
    if depth >= MAX_XML_DEPTH {
        return SimpleFacetAcc::default();
    }
    let Some(restr) = node.children.iter().find(|c| c.tag == "restriction") else {
        return SimpleFacetAcc::default();
    };
    let mut acc = if let Some(base_attr) = restr.attrs.get("base") {
        resolve_simple_type_by_name(base_attr, env, depth + 1)
    } else if let Some(inline_st) = restr.children.iter().find(|c| c.tag == "simpleType") {
        resolve_simple_type_node(inline_st, env, depth + 1)
    } else {
        SimpleFacetAcc::default()
    };

    for facet in &restr.children {
        let Some(val) = facet.attrs.get("value") else {
            continue;
        };
        match facet.tag.as_str() {
            "length" => acc.exact_length = val.trim().parse().ok(),
            "minLength" => acc.min_length = val.trim().parse().ok(),
            "maxLength" => acc.max_length = val.trim().parse().ok(),
            "totalDigits" => acc.total_digits = val.trim().parse().ok(),
            "fractionDigits" => acc.fraction_digits = val.trim().parse().ok(),
            "minInclusive" => acc.min_inclusive = Some(val.trim().to_owned()),
            "maxInclusive" => acc.max_inclusive = Some(val.trim().to_owned()),
            "enumeration" => acc.enumerations.push(val.clone()),
            "pattern" => acc.pattern = Some(val.clone()),
            _ => {}
        }
    }
    acc
}

fn compile_attribute_node(
    attr_node: &XsdNode,
    env: &XsdEnv<'_>,
    depth: usize,
) -> Option<XsdAttributeSpec> {
    if let Some(ref_qname) = attr_node.attrs.get("ref") {
        let ref_local = strip_qname_prefix(ref_qname);
        let mut base_spec = env
            .top_attributes
            .get(ref_local)
            .and_then(|n| compile_attribute_node(n, env, depth + 1))
            .unwrap_or(XsdAttributeSpec {
                name: ref_local.to_owned(),
                required: false,
                prohibited: false,
                gnivc_type: None,
            });
        if let Some(use_val) = attr_node.attrs.get("use") {
            base_spec.required = use_val == "required";
            base_spec.prohibited = use_val == "prohibited";
        }
        return Some(base_spec);
    }

    let name = attr_node.attrs.get("name")?.clone();
    let use_val = attr_node.attrs.get("use").map(String::as_str);
    let required = use_val == Some("required");
    let prohibited = use_val == Some("prohibited");

    let gnivc_type =
        if let Some(inline_st) = attr_node.children.iter().find(|c| c.tag == "simpleType") {
            resolve_simple_type_node(inline_st, env, depth + 1).into_gnivc_type()
        } else if let Some(t_qname) = attr_node.attrs.get("type") {
            resolve_simple_type_by_name(t_qname, env, depth + 1).into_gnivc_type()
        } else {
            None
        };

    Some(XsdAttributeSpec {
        name,
        required,
        prohibited,
        gnivc_type,
    })
}

struct ChildParticle<'a> {
    name: String,
    min_occurs: usize,
    max_occurs: Option<usize>,
    decl_node: &'a XsdNode,
}

#[derive(Default)]
struct ResolvedComplex<'a> {
    children: Vec<ChildParticle<'a>>,
    ordered_sequence: bool,
    next_seq_slot: usize,
    sequence_slots: BTreeMap<String, usize>,
    is_choice: bool,
    choice_groups: Vec<XsdChoiceGroup>,
    allow_any_child: bool,
    allow_any_attr: bool,
    attributes: Vec<XsdAttributeSpec>,
    text_type: Option<GnivcType>,
}

fn mul_max_occurs(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.saturating_mul(y)),
        _ => None,
    }
}

struct ChoiceBranchInfo {
    elements: Vec<String>,
    required_when_selected: Vec<String>,
    element_min_occurs: BTreeMap<String, usize>,
    element_max_occurs: BTreeMap<String, Option<usize>>,
    sequence_slots: BTreeMap<String, usize>,
    slot_count: usize,
    emptiable: bool,
}

impl ChoiceBranchInfo {
    fn empty(emptiable: bool) -> Self {
        Self {
            elements: Vec::new(),
            required_when_selected: Vec::new(),
            element_min_occurs: BTreeMap::new(),
            element_max_occurs: BTreeMap::new(),
            sequence_slots: BTreeMap::new(),
            slot_count: 0,
            emptiable,
        }
    }
}

fn add_max_occurs(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.saturating_add(y)),
        _ => None,
    }
}

fn max_of_max_occurs(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        _ => None,
    }
}

/// Collects direct element names, per-selection occurrence bounds, and required-when-selected
/// element names from one branch of an `<xs:choice>` compositor.
fn inspect_choice_branch(branch_node: &XsdNode, depth: usize) -> ChoiceBranchInfo {
    if depth >= MAX_XML_DEPTH {
        return ChoiceBranchInfo::empty(true);
    }
    let min_occ = parse_occurs_min(&branch_node.attrs);
    let max_occ = parse_occurs_max(&branch_node.attrs);
    match branch_node.tag.as_str() {
        "element" => {
            let name_opt = if let Some(ref_qname) = branch_node.attrs.get("ref") {
                Some(strip_qname_prefix(ref_qname).to_owned())
            } else {
                branch_node.attrs.get("name").cloned()
            };
            let Some(name) = name_opt else {
                return ChoiceBranchInfo::empty(true);
            };
            let req = if min_occ >= 1 {
                vec![name.clone()]
            } else {
                Vec::new()
            };
            let mut element_min_occurs = BTreeMap::new();
            element_min_occurs.insert(name.clone(), min_occ);
            let mut element_max_occurs = BTreeMap::new();
            element_max_occurs.insert(name.clone(), max_occ);
            let mut sequence_slots = BTreeMap::new();
            sequence_slots.insert(name.clone(), 0);
            ChoiceBranchInfo {
                elements: vec![name],
                required_when_selected: req,
                element_min_occurs,
                element_max_occurs,
                sequence_slots,
                slot_count: 1,
                emptiable: min_occ == 0,
            }
        }
        "sequence" | "all" => {
            let mut elems = Vec::new();
            let mut reqs = Vec::new();
            let mut element_min_occurs: BTreeMap<String, usize> = BTreeMap::new();
            let mut element_max_occurs: BTreeMap<String, Option<usize>> = BTreeMap::new();
            let mut sequence_slots: BTreeMap<String, usize> = BTreeMap::new();
            let mut next_slot: usize = 0;
            let mut order_valid = branch_node.tag == "sequence" && max_occ == Some(1);
            let mut all_children_emptiable = true;
            for child in &branch_node.children {
                let c = inspect_choice_branch(child, depth + 1);
                if order_valid && !c.elements.is_empty() {
                    if !c.sequence_slots.is_empty() {
                        for (k, s) in c.sequence_slots {
                            if sequence_slots.contains_key(&k) {
                                order_valid = false;
                                sequence_slots.clear();
                                break;
                            }
                            sequence_slots.insert(k, next_slot.saturating_add(s));
                        }
                        if order_valid {
                            next_slot = next_slot.saturating_add(c.slot_count.max(1));
                        }
                    } else {
                        for e in &c.elements {
                            if sequence_slots.contains_key(e) {
                                order_valid = false;
                                sequence_slots.clear();
                                break;
                            }
                            sequence_slots.insert(e.clone(), next_slot);
                        }
                        if order_valid {
                            next_slot = next_slot.saturating_add(1);
                        }
                    }
                }
                for e in c.elements {
                    if !elems.contains(&e) {
                        elems.push(e);
                    }
                }
                for (k, c_min) in c.element_min_occurs {
                    let scaled_min = min_occ.saturating_mul(c_min);
                    element_min_occurs
                        .entry(k)
                        .and_modify(|v| *v = v.saturating_add(scaled_min))
                        .or_insert(scaled_min);
                }
                for (k, c_max) in c.element_max_occurs {
                    let scaled_max = mul_max_occurs(max_occ, c_max);
                    element_max_occurs
                        .entry(k)
                        .and_modify(|v| *v = add_max_occurs(*v, scaled_max))
                        .or_insert(scaled_max);
                }
                if min_occ >= 1 {
                    for r in c.required_when_selected {
                        if !reqs.contains(&r) {
                            reqs.push(r);
                        }
                    }
                }
                if !c.emptiable {
                    all_children_emptiable = false;
                }
            }
            let emptiable = min_occ == 0 || all_children_emptiable;
            let slot_count = if order_valid { next_slot } else { 0 };
            ChoiceBranchInfo {
                elements: elems,
                required_when_selected: reqs,
                element_min_occurs,
                element_max_occurs,
                sequence_slots,
                slot_count,
                emptiable,
            }
        }
        "choice" => {
            let mut elems = Vec::new();
            let mut element_max_occurs: BTreeMap<String, Option<usize>> = BTreeMap::new();
            let mut any_emptiable = min_occ == 0;
            for child in &branch_node.children {
                let c = inspect_choice_branch(child, depth + 1);
                for e in c.elements {
                    if !elems.contains(&e) {
                        elems.push(e);
                    }
                }
                for (k, c_max) in c.element_max_occurs {
                    let scaled_max = mul_max_occurs(max_occ, c_max);
                    element_max_occurs
                        .entry(k)
                        .and_modify(|v| *v = max_of_max_occurs(*v, scaled_max))
                        .or_insert(scaled_max);
                }
                if c.emptiable {
                    any_emptiable = true;
                }
            }
            ChoiceBranchInfo {
                elements: elems,
                required_when_selected: Vec::new(),
                element_min_occurs: BTreeMap::new(),
                element_max_occurs,
                sequence_slots: BTreeMap::new(),
                slot_count: 0,
                emptiable: any_emptiable,
            }
        }
        "any" => ChoiceBranchInfo::empty(min_occ == 0),
        _ => ChoiceBranchInfo::empty(true),
    }
}

fn collect_compositor_particles<'a>(
    node: &'a XsdNode,
    env: &XsdEnv<'a>,
    outer_min: usize,
    outer_max: Option<usize>,
    in_ordered_seq: bool,
    out: &mut ResolvedComplex<'a>,
    depth: usize,
) {
    if depth >= MAX_XML_DEPTH {
        return;
    }
    let this_min = outer_min.saturating_mul(parse_occurs_min(&node.attrs));
    let this_max = mul_max_occurs(outer_max, parse_occurs_max(&node.attrs));

    match node.tag.as_str() {
        "sequence" => {
            let ordered_here = this_max == Some(1);
            if ordered_here {
                out.ordered_sequence = true;
            }
            for child in &node.children {
                collect_compositor_particles(
                    child,
                    env,
                    this_min,
                    this_max,
                    in_ordered_seq || ordered_here,
                    out,
                    depth + 1,
                );
            }
        }
        "all" => {
            for child in &node.children {
                collect_compositor_particles(child, env, this_min, this_max, false, out, depth + 1);
            }
        }
        "choice" => {
            if !in_ordered_seq {
                out.is_choice = true;
            }
            let base_slot = out.next_seq_slot;
            let mut max_end_slot = base_slot;
            let mut branches = Vec::new();
            let choice_is_non_repeating = this_max == Some(1);

            for child in &node.children {
                if !matches!(
                    child.tag.as_str(),
                    "element" | "sequence" | "choice" | "all" | "any"
                ) {
                    continue;
                }
                let branch_info = inspect_choice_branch(child, depth + 1);
                if !branch_info.elements.is_empty() {
                    let branch_sequence_slots = if branch_info.slot_count > 1 {
                        branch_info.sequence_slots
                    } else {
                        BTreeMap::new()
                    };
                    branches.push(XsdChoiceBranch {
                        elements: branch_info.elements,
                        required_when_selected: branch_info.required_when_selected,
                        element_min_occurs: branch_info.element_min_occurs,
                        element_max_occurs: branch_info.element_max_occurs,
                        sequence_slots: branch_sequence_slots,
                        emptiable: branch_info.emptiable,
                    });
                }

                // Every branch inside a non-repeating nested choice starts at `base_slot` so
                // parent sequence ordering BEFORE and AFTER the choice remains strictly enforced.
                out.next_seq_slot = base_slot;
                // Inside choice, each individual branch particle gets min=0 in flat `children`
                // while cardinality & mutual exclusion are enforced by `XsdChoiceGroup`.
                collect_compositor_particles(
                    child,
                    env,
                    0,
                    this_max,
                    in_ordered_seq && choice_is_non_repeating,
                    out,
                    depth + 1,
                );
                if out.next_seq_slot > max_end_slot {
                    max_end_slot = out.next_seq_slot;
                }
            }

            if in_ordered_seq {
                out.next_seq_slot = max_end_slot.max(base_slot.saturating_add(1));
            }
            if !branches.is_empty() {
                out.choice_groups.push(XsdChoiceGroup {
                    min_occurs: this_min,
                    max_occurs: this_max,
                    branches,
                });
            }
        }
        "element" => {
            let (name, decl_node) = if let Some(ref_qname) = node.attrs.get("ref") {
                let ref_local = strip_qname_prefix(ref_qname);
                let target = env.top_elements.get(ref_local).copied().unwrap_or(node);
                (ref_local.to_owned(), target)
            } else if let Some(n) = node.attrs.get("name") {
                (n.clone(), node)
            } else {
                return;
            };
            if in_ordered_seq {
                let slot = out.next_seq_slot;
                out.sequence_slots.entry(name.clone()).or_insert(slot);
                out.next_seq_slot = out.next_seq_slot.saturating_add(1);
            }
            out.children.push(ChildParticle {
                name,
                min_occurs: this_min,
                max_occurs: this_max,
                decl_node,
            });
        }
        "any" => {
            out.allow_any_child = true;
        }
        _ => {}
    }
}

fn collect_attributes_from_container(
    container: &XsdNode,
    env: &XsdEnv<'_>,
    out: &mut Vec<XsdAttributeSpec>,
    allow_any_attr: &mut bool,
    depth: usize,
) {
    if depth >= MAX_XML_DEPTH {
        return;
    }
    for child in &container.children {
        match child.tag.as_str() {
            "attribute" => {
                if let Some(spec) = compile_attribute_node(child, env, depth + 1) {
                    if let Some(existing) = out.iter_mut().find(|a| a.name == spec.name) {
                        *existing = spec;
                    } else {
                        out.push(spec);
                    }
                }
            }
            "attributeGroup" => {
                if let Some(ref_qname) = child.attrs.get("ref") {
                    let local = strip_qname_prefix(ref_qname);
                    if let Some(grp_node) = env.attr_groups.get(local) {
                        collect_attributes_from_container(
                            grp_node,
                            env,
                            out,
                            allow_any_attr,
                            depth + 1,
                        );
                    }
                }
            }
            "anyAttribute" => {
                *allow_any_attr = true;
            }
            _ => {}
        }
    }
}

fn resolve_complex_type_node<'a>(
    ct_node: &'a XsdNode,
    env: &XsdEnv<'a>,
    depth: usize,
) -> ResolvedComplex<'a> {
    let mut resolved = ResolvedComplex::default();
    if depth >= MAX_XML_DEPTH {
        return resolved;
    }

    for child in &ct_node.children {
        match child.tag.as_str() {
            "sequence" | "all" | "choice" => {
                collect_compositor_particles(
                    child,
                    env,
                    1,
                    Some(1),
                    false,
                    &mut resolved,
                    depth + 1,
                );
            }
            "complexContent" => {
                for cc in &child.children {
                    if matches!(cc.tag.as_str(), "extension" | "restriction") {
                        if cc.tag == "extension"
                            && let Some(base_qname) = cc.attrs.get("base")
                        {
                            let base_local = strip_qname_prefix(base_qname);
                            if let Some(base_ct) = env.complex_types.get(base_local) {
                                let base_res = resolve_complex_type_node(base_ct, env, depth + 1);
                                resolved.children.extend(base_res.children);
                                resolved.ordered_sequence |= base_res.ordered_sequence;
                                resolved.next_seq_slot = base_res.next_seq_slot;
                                resolved.sequence_slots.extend(base_res.sequence_slots);
                                resolved.is_choice |= base_res.is_choice;
                                resolved.choice_groups.extend(base_res.choice_groups);
                                resolved.allow_any_child |= base_res.allow_any_child;
                                resolved.allow_any_attr |= base_res.allow_any_attr;
                                resolved.attributes.extend(base_res.attributes);
                                if resolved.text_type.is_none() {
                                    resolved.text_type = base_res.text_type;
                                }
                            }
                        }
                        for inner in &cc.children {
                            if matches!(inner.tag.as_str(), "sequence" | "all" | "choice") {
                                collect_compositor_particles(
                                    inner,
                                    env,
                                    1,
                                    Some(1),
                                    resolved.ordered_sequence,
                                    &mut resolved,
                                    depth + 1,
                                );
                            }
                        }
                        collect_attributes_from_container(
                            cc,
                            env,
                            &mut resolved.attributes,
                            &mut resolved.allow_any_attr,
                            depth + 1,
                        );
                    }
                }
            }
            "simpleContent" => {
                for sc in &child.children {
                    if matches!(sc.tag.as_str(), "extension" | "restriction") {
                        if let Some(base_qname) = sc.attrs.get("base") {
                            let base_local = strip_qname_prefix(base_qname);
                            if let Some(base_ct) = env.complex_types.get(base_local) {
                                let base_res = resolve_complex_type_node(base_ct, env, depth + 1);
                                resolved.attributes.extend(base_res.attributes);
                                resolved.text_type = base_res.text_type;
                            } else {
                                resolved.text_type =
                                    resolve_simple_type_by_name(base_qname, env, depth + 1)
                                        .into_gnivc_type();
                            }
                        }
                        if sc.tag == "restriction" {
                            let fake_st = XsdNode {
                                tag: "simpleType".to_owned(),
                                attrs: BTreeMap::new(),
                                children: vec![sc.clone()],
                            };
                            let restr_type = resolve_simple_type_node(&fake_st, env, depth + 1)
                                .into_gnivc_type();
                            if restr_type.is_some() {
                                resolved.text_type = restr_type;
                            }
                        }
                        collect_attributes_from_container(
                            sc,
                            env,
                            &mut resolved.attributes,
                            &mut resolved.allow_any_attr,
                            depth + 1,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    collect_attributes_from_container(
        ct_node,
        env,
        &mut resolved.attributes,
        &mut resolved.allow_any_attr,
        depth + 1,
    );

    resolved
}

fn materialize_xsd_element<'a>(
    path: &str,
    elem_node: &'a XsdNode,
    env: &XsdEnv<'a>,
    out_elements: &mut BTreeMap<String, XsdElementSpec>,
    depth: usize,
) {
    if depth >= MAX_XML_DEPTH {
        return;
    }

    let resolved: ResolvedComplex<'a> =
        if let Some(inline_ct) = elem_node.children.iter().find(|c| c.tag == "complexType") {
            resolve_complex_type_node(inline_ct, env, depth + 1)
        } else if let Some(inline_st) = elem_node.children.iter().find(|c| c.tag == "simpleType") {
            ResolvedComplex {
                text_type: resolve_simple_type_node(inline_st, env, depth + 1).into_gnivc_type(),
                ..ResolvedComplex::default()
            }
        } else if let Some(type_qname) = elem_node.attrs.get("type") {
            let local = strip_qname_prefix(type_qname);
            if let Some(named_ct) = env.complex_types.get(local) {
                resolve_complex_type_node(named_ct, env, depth + 1)
            } else {
                ResolvedComplex {
                    text_type: resolve_simple_type_by_name(type_qname, env, depth + 1)
                        .into_gnivc_type(),
                    ..ResolvedComplex::default()
                }
            }
        } else {
            ResolvedComplex::default()
        };

    let mut required_children = Vec::new();
    let mut sequence_order = Vec::new();
    let mut allowed_children = Vec::new();

    for p in &resolved.children {
        if p.min_occurs >= 1 && !required_children.contains(&p.name) {
            required_children.push(p.name.clone());
        }
        if resolved.ordered_sequence
            && resolved.choice_groups.is_empty()
            && !sequence_order.contains(&p.name)
        {
            sequence_order.push(p.name.clone());
        }
        if let Some(existing) = allowed_children
            .iter_mut()
            .find(|c: &&mut XsdChildSpec| c.name == p.name)
        {
            existing.min_occurs = existing.min_occurs.saturating_add(p.min_occurs);
            existing.max_occurs = match (existing.max_occurs, p.max_occurs) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                _ => None,
            };
        } else {
            allowed_children.push(XsdChildSpec {
                name: p.name.clone(),
                min_occurs: p.min_occurs,
                max_occurs: p.max_occurs,
            });
        }
    }

    out_elements.insert(
        path.to_owned(),
        XsdElementSpec {
            path: path.to_owned(),
            required_children,
            sequence_order,
            sequence_slots: resolved.sequence_slots,
            allowed_children,
            strict_children: !resolved.allow_any_child,
            strict_attributes: !resolved.allow_any_attr,
            is_choice: resolved.is_choice,
            choice_groups: resolved.choice_groups,
            attributes: resolved.attributes,
            text_type: resolved.text_type,
        },
    );

    for p in &resolved.children {
        let child_path = format!("{path}/{}", p.name);
        if !out_elements.contains_key(&child_path) {
            materialize_xsd_element(&child_path, p.decl_node, env, out_elements, depth + 1);
        }
    }
}

fn collect_referenced_element_names(node: &XsdNode, out: &mut BTreeSet<String>) {
    if node.tag == "element"
        && let Some(ref_qname) = node.attrs.get("ref")
    {
        out.insert(strip_qname_prefix(ref_qname).to_owned());
    }
    for child in &node.children {
        collect_referenced_element_names(child, out);
    }
}

/// Compiles a raw offline `.xsd` XML document into `OfflineXsdSchema`, supporting named
/// `xs:complexType`, named/inline `xs:simpleType` restrictions, `type`/`ref` references,
/// `xs:extension`, `xs:attributeGroup`, `minOccurs`/`maxOccurs`, and strict child/attribute
/// enforcement while rejecting `DOCTYPE`, `ENTITY`, and external `xs:import`/`xs:include` (`P9`).
pub fn compile_raw_xsd_bytes(xsd_bytes: &[u8]) -> Result<OfflineXsdSchema, XmlXsdError> {
    let decoded = decode_fns_xml(xsd_bytes)?;
    scan_forbidden_xml_constructs(&decoded.decoded_utf8)?;

    let schema_node = parse_xsd_dom(&decoded.decoded_utf8)?;

    let mut env = XsdEnv {
        top_elements: BTreeMap::new(),
        complex_types: BTreeMap::new(),
        simple_types: BTreeMap::new(),
        top_attributes: BTreeMap::new(),
        attr_groups: BTreeMap::new(),
    };
    let mut top_element_order: Vec<String> = Vec::new();

    for child in &schema_node.children {
        match child.tag.as_str() {
            "element" => {
                if let Some(name) = child.attrs.get("name") {
                    top_element_order.push(name.clone());
                    env.top_elements.insert(name.clone(), child);
                }
            }
            "complexType" => {
                if let Some(name) = child.attrs.get("name") {
                    env.complex_types.insert(name.clone(), child);
                }
            }
            "simpleType" => {
                if let Some(name) = child.attrs.get("name") {
                    env.simple_types.insert(name.clone(), child);
                }
            }
            "attribute" => {
                if let Some(name) = child.attrs.get("name") {
                    env.top_attributes.insert(name.clone(), child);
                }
            }
            "attributeGroup" => {
                if let Some(name) = child.attrs.get("name") {
                    env.attr_groups.insert(name.clone(), child);
                }
            }
            _ => {}
        }
    }

    let mut referenced_elems = BTreeSet::new();
    collect_referenced_element_names(&schema_node, &mut referenced_elems);

    let root_name = if env.top_elements.contains_key("Файл") {
        "Файл".to_owned()
    } else if let Some(unreferenced) = top_element_order
        .iter()
        .find(|name| !referenced_elems.contains(*name))
    {
        unreferenced.clone()
    } else {
        top_element_order
            .into_iter()
            .next()
            .unwrap_or_else(|| "Файл".to_owned())
    };

    let mut elements: BTreeMap<String, XsdElementSpec> = BTreeMap::new();
    if let Some(root_node) = env.top_elements.get(&root_name) {
        let root_path = format!("/{root_name}");
        materialize_xsd_element(&root_path, root_node, &env, &mut elements, 0);
    }

    Ok(OfflineXsdSchema {
        schema_id: "CUSTOM_XSD".to_owned(),
        format_version: "1.0".to_owned(),
        root_element: root_name,
        elements,
    })
}

/// Validates an XML document offline against an `XsdCatalogPack`, returning a structured report
/// even when structural/lexical violations occur (so FFI can emit both status `32` and the JCS
/// violation report).
pub fn validate_xml_xsd_with_report(
    xml_bytes: &[u8],
    catalog: &XsdCatalogPack,
    options: &XsdValidationOptions,
) -> Result<XsdValidationReport, XmlXsdError> {
    let raw_sha256 = hex::encode(Sha256::digest(xml_bytes));
    let decoded = decode_fns_xml(xml_bytes)?;
    scan_forbidden_xml_constructs(&decoded.decoded_utf8)?;

    // First pass: quick header peek for root tag, `ИдФайл`, `ВерсФорм`, and XXE/external URI check.
    let (root_tag, id_file, vers_form) = probe_xml_root_metadata(&decoded.decoded_utf8)?;

    let schema = catalog
        .resolve(
            options.schema_key.as_deref(),
            &root_tag,
            id_file.as_deref(),
            vers_form.as_deref(),
        )
        .ok_or_else(|| {
            XmlXsdError::XsdSchemaViolation(format!(
                "no offline XSD schema matched root='{root_tag}', ИдФайл={id_file:?}, ВерсФорм={vers_form:?}"
            ))
        })?;

    let mut violations = Vec::new();
    let mut extracted_cells = Vec::new();

    if root_tag != schema.root_element {
        violations.push(XsdViolation {
            xml_path: format!("/{root_tag}"),
            target: root_tag,
            code: "ROOT_ELEMENT_MISMATCH".to_owned(),
            message: format!("expected root element '{}'", schema.root_element),
        });
    }

    // Second pass: full streaming validation of elements, attributes, sequences, and GNIVC types.
    let mut reader = Reader::from_str(&decoded.decoded_utf8);
    reader.config_mut().trim_text(true);

    let mut path_stack: Vec<String> = Vec::new();
    let mut child_counts: Vec<BTreeMap<String, usize>> = Vec::new();
    let mut child_order: Vec<Vec<String>> = Vec::new();
    let mut child_seq_pos: Vec<usize> = Vec::new();
    let mut saw_text_stack: Vec<bool> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                handle_element_open(
                    e,
                    schema,
                    options.extract_cells,
                    &mut path_stack,
                    &mut child_counts,
                    &mut child_order,
                    &mut child_seq_pos,
                    &mut saw_text_stack,
                    &mut violations,
                    &mut extracted_cells,
                    false,
                )?;
            }
            Ok(Event::Empty(ref e)) => {
                handle_element_open(
                    e,
                    schema,
                    options.extract_cells,
                    &mut path_stack,
                    &mut child_counts,
                    &mut child_order,
                    &mut child_seq_pos,
                    &mut saw_text_stack,
                    &mut violations,
                    &mut extracted_cells,
                    true,
                )?;
            }
            Ok(Event::Text(ref t)) => {
                if !path_stack.is_empty() {
                    let text_val = t
                        .unescape()
                        .map_err(|err| {
                            XmlXsdError::XmlMalformedOrEncoding(format!(
                                "invalid XML text entity: {err}"
                            ))
                        })?
                        .into_owned();
                    if !text_val.is_empty() {
                        if let Some(flag) = saw_text_stack.last_mut() {
                            *flag = true;
                        }
                        let current_path = format!("/{}", path_stack.join("/"));
                        if let Some(spec) = schema.elements.get(&current_path)
                            && let Some(ref gtype) = spec.text_type
                            && let Err(msg) = validate_gnivc_lexical(&text_val, gtype)
                        {
                            violations.push(XsdViolation {
                                xml_path: current_path.clone(),
                                target: "#text".to_owned(),
                                code: "GNIVC_LEXICAL".to_owned(),
                                message: msg,
                            });
                        }
                        if options.extract_cells {
                            extracted_cells.push(ExtractedXmlCell {
                                xml_path: current_path,
                                target: "#text".to_owned(),
                                value: text_val,
                            });
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let end_name = local_name_str(e.name().as_ref())?;
                close_element(
                    &end_name,
                    schema,
                    &mut path_stack,
                    &mut child_counts,
                    &mut child_order,
                    &mut child_seq_pos,
                    &mut saw_text_stack,
                    &mut violations,
                )?;
            }
            Ok(Event::DocType(_)) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden (XXE guard)".to_owned(),
                ));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "malformed XML syntax: {err}"
                )));
            }
        }
    }

    if !path_stack.is_empty() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "unclosed XML elements remaining: {path_stack:?}"
        )));
    }

    Ok(XsdValidationReport {
        valid: violations.is_empty(),
        schema_id: schema.schema_id.clone(),
        format_version: schema.format_version.clone(),
        detected_encoding: decoded.encoding.as_label().to_owned(),
        raw_sha256,
        violations,
        extracted_cells,
    })
}

/// Validates an XML document offline and returns `Err(XmlXsdError::XsdSchemaViolation)` (`status 32`)
/// if any structural or GNIVC lexical rule is violated.
pub fn validate_xml_xsd(
    xml_bytes: &[u8],
    catalog: &XsdCatalogPack,
    options: &XsdValidationOptions,
) -> Result<XsdValidationReport, XmlXsdError> {
    let report = validate_xml_xsd_with_report(xml_bytes, catalog, options)?;
    if !report.valid {
        let first = report
            .violations
            .first()
            .map_or("unknown schema violation", |v| v.message.as_str());
        return Err(XmlXsdError::XsdSchemaViolation(format!(
            "{} violation(s) against {}@{}: {}",
            report.violations.len(),
            report.schema_id,
            report.format_version,
            first
        )));
    }
    Ok(report)
}

fn probe_xml_root_metadata(
    xml_text: &str,
) -> Result<(String, Option<String>, Option<String>), XmlXsdError> {
    let mut reader = Reader::from_str(xml_text);
    reader.config_mut().trim_text(true);

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e) | Event::Empty(ref e)) => {
                let root = local_name_str(e.name().as_ref())?;
                let mut id_file = None;
                let mut vers_form = None;
                for attr_res in e.attributes() {
                    let attr = attr_res.map_err(|err| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed XML root attribute: {err}"
                        ))
                    })?;
                    let key = local_name_str(attr.key.as_ref())?;
                    let val = attr
                        .unescape_value()
                        .map_err(|err| {
                            XmlXsdError::XmlMalformedOrEncoding(format!(
                                "invalid XML attribute entity: {err}"
                            ))
                        })?
                        .into_owned();
                    if (key == "schemaLocation" || key == "noNamespaceSchemaLocation")
                        && is_forbidden_external_uri(&val)
                    {
                        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                            "external xsi:{key} URI '{val}' is strictly forbidden (P9)"
                        )));
                    }
                    if key == "ИдФайл" {
                        id_file = Some(val);
                    } else if key == "ВерсФорм" {
                        vers_form = Some(val);
                    }
                }
                return Ok((root, id_file, vers_form));
            }
            Ok(Event::DocType(_)) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden (XXE guard)".to_owned(),
                ));
            }
            Ok(Event::Eof) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "XML document contains no root element".to_owned(),
                ));
            }
            Ok(_) => {}
            Err(err) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "malformed XML header: {err}"
                )));
            }
        }
    }
}

fn is_xml_meta_attribute(raw_key: &str) -> bool {
    raw_key == "xmlns"
        || raw_key.starts_with("xmlns:")
        || raw_key.starts_with("xsi:")
        || raw_key.starts_with("xml:")
}

#[allow(clippy::too_many_arguments)]
fn handle_element_open(
    e: &BytesStart<'_>,
    schema: &OfflineXsdSchema,
    extract_cells: bool,
    path_stack: &mut Vec<String>,
    child_counts: &mut Vec<BTreeMap<String, usize>>,
    child_order: &mut Vec<Vec<String>>,
    child_seq_pos: &mut Vec<usize>,
    saw_text_stack: &mut Vec<bool>,
    violations: &mut Vec<XsdViolation>,
    extracted_cells: &mut Vec<ExtractedXmlCell>,
    is_empty: bool,
) -> Result<(), XmlXsdError> {
    if path_stack.len() >= MAX_XML_DEPTH {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "XML nesting depth exceeded ceiling of {MAX_XML_DEPTH}"
        )));
    }

    let tag = local_name_str(e.name().as_ref())?;

    // Check parent allowed children, maxOccurs, and sequence order.
    if !path_stack.is_empty() {
        let parent_path = format!("/{}", path_stack.join("/"));
        let count_after = if let Some(counts) = child_counts.last_mut() {
            let c = counts.entry(tag.clone()).or_insert(0);
            *c = c.saturating_add(1);
            *c
        } else {
            1
        };

        if let Some(parent_spec) = schema.elements.get(&parent_path) {
            if !parent_spec.choice_groups.is_empty()
                && let Some(order) = child_order.last_mut()
            {
                order.push(tag.clone());
            }
            let matching_child_spec = parent_spec.allowed_children.iter().find(|c| c.name == tag);

            if parent_spec.strict_children && matching_child_spec.is_none() {
                violations.push(XsdViolation {
                    xml_path: parent_path.clone(),
                    target: tag.clone(),
                    code: "UNEXPECTED_CHILD".to_owned(),
                    message: format!(
                        "unexpected child element '<{tag}>' is not permitted under '{parent_path}'"
                    ),
                });
            }

            if let Some(cs) = matching_child_spec
                && let Some(max_occ) = cs.max_occurs
                && count_after > max_occ
            {
                violations.push(XsdViolation {
                    xml_path: parent_path.clone(),
                    target: tag.clone(),
                    code: "MAX_OCCURS_EXCEEDED".to_owned(),
                    message: format!(
                        "child element '<{tag}>' occurred {count_after} time(s), exceeding maxOccurs={max_occ}"
                    ),
                });
            }

            let seq_pos = if !parent_spec.sequence_slots.is_empty() {
                parent_spec.sequence_slots.get(&tag).copied()
            } else if !parent_spec.is_choice && !parent_spec.sequence_order.is_empty() {
                parent_spec.sequence_order.iter().position(|n| n == &tag)
            } else {
                None
            };

            if let Some(idx_in_seq) = seq_pos
                && let Some(last_pos) = child_seq_pos.last_mut()
            {
                if idx_in_seq < *last_pos {
                    violations.push(XsdViolation {
                        xml_path: parent_path,
                        target: tag.clone(),
                        code: "SEQUENCE_ORDER".to_owned(),
                        message: format!(
                            "child element '{tag}' appeared out of XSD sequence order"
                        ),
                    });
                } else {
                    *last_pos = idx_in_seq;
                }
            }
        }
    }

    path_stack.push(tag.clone());
    child_counts.push(BTreeMap::new());
    child_order.push(Vec::new());
    child_seq_pos.push(0);
    saw_text_stack.push(false);

    let current_path = format!("/{}", path_stack.join("/"));

    let mut observed_attrs: BTreeMap<String, String> = BTreeMap::new();
    let mut observed_non_meta_attrs: Vec<String> = Vec::new();
    for attr_res in e.attributes() {
        let attr = attr_res.map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("malformed XML attribute: {err}"))
        })?;
        let raw_key = std::str::from_utf8(attr.key.as_ref()).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 XML attribute key: {err}"))
        })?;
        let key = local_name_str(attr.key.as_ref())?;
        let val = attr
            .unescape_value()
            .map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!("invalid XML attribute value: {err}"))
            })?
            .into_owned();

        if (key == "schemaLocation" || key == "noNamespaceSchemaLocation")
            && is_forbidden_external_uri(&val)
        {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "external xsi:{key} URI '{val}' is strictly forbidden (P9)"
            )));
        }

        if !is_xml_meta_attribute(raw_key) {
            observed_non_meta_attrs.push(key.clone());
            if extract_cells {
                extracted_cells.push(ExtractedXmlCell {
                    xml_path: current_path.clone(),
                    target: key.clone(),
                    value: val.clone(),
                });
            }
            observed_attrs.insert(key, val);
        }
    }

    if let Some(spec) = schema.elements.get(&current_path) {
        for attr_spec in &spec.attributes {
            match observed_attrs.get(&attr_spec.name) {
                Some(_) if attr_spec.prohibited => {
                    violations.push(XsdViolation {
                        xml_path: current_path.clone(),
                        target: attr_spec.name.clone(),
                        code: "PROHIBITED_ATTR".to_owned(),
                        message: format!(
                            "prohibited attribute '{}' present on '{current_path}'",
                            attr_spec.name
                        ),
                    });
                }
                Some(actual) => {
                    if let Some(ref gtype) = attr_spec.gnivc_type
                        && let Err(msg) = validate_gnivc_lexical(actual, gtype)
                    {
                        violations.push(XsdViolation {
                            xml_path: current_path.clone(),
                            target: attr_spec.name.clone(),
                            code: "GNIVC_LEXICAL".to_owned(),
                            message: format!(
                                "attribute '{}' failed GNIVC/XSD lexical validation: {msg}",
                                attr_spec.name
                            ),
                        });
                    }
                }
                None if attr_spec.required => {
                    violations.push(XsdViolation {
                        xml_path: current_path.clone(),
                        target: attr_spec.name.clone(),
                        code: "MISSING_REQUIRED_ATTR".to_owned(),
                        message: format!(
                            "required attribute '{}' missing on '{current_path}'",
                            attr_spec.name
                        ),
                    });
                }
                None => {}
            }
        }

        if spec.strict_attributes {
            for attr_name in &observed_non_meta_attrs {
                if !spec.attributes.iter().any(|a| &a.name == attr_name) {
                    violations.push(XsdViolation {
                        xml_path: current_path.clone(),
                        target: attr_name.clone(),
                        code: "UNEXPECTED_ATTR".to_owned(),
                        message: format!(
                            "unexpected attribute '{attr_name}' is not declared on '{current_path}'"
                        ),
                    });
                }
            }
        }
    }

    if is_empty {
        close_element(
            &tag,
            schema,
            path_stack,
            child_counts,
            child_order,
            child_seq_pos,
            saw_text_stack,
            violations,
        )?;
    }

    Ok(())
}

struct PreparedChoiceBranch<'a> {
    elements: &'a [String],
    min_occurs: Vec<usize>,
    max_occurs: Vec<Option<usize>>,
    slots: Vec<Option<usize>>,
    initial_missing_mins: usize,
}

fn prepare_choice_branch(branch: &XsdChoiceBranch) -> PreparedChoiceBranch<'_> {
    let mut min_occurs = Vec::with_capacity(branch.elements.len());
    let mut max_occurs = Vec::with_capacity(branch.elements.len());
    let mut slots = Vec::with_capacity(branch.elements.len());
    let mut initial_missing_mins = 0usize;

    for elem in &branch.elements {
        let mut min_v = branch.element_min_occurs.get(elem).copied().unwrap_or(0);
        if branch.required_when_selected.iter().any(|r| r == elem) {
            min_v = min_v.max(1);
        }
        if min_v > 0 {
            initial_missing_mins += 1;
        }
        let max_v = branch
            .element_max_occurs
            .get(elem)
            .copied()
            .unwrap_or(Some(1));
        let slot_v = if branch.sequence_slots.is_empty() {
            None
        } else {
            branch.sequence_slots.get(elem).copied()
        };
        min_occurs.push(min_v);
        max_occurs.push(max_v);
        slots.push(slot_v);
    }

    if branch
        .required_when_selected
        .iter()
        .any(|req| !branch.elements.iter().any(|e| e == req))
    {
        initial_missing_mins = initial_missing_mins.saturating_add(1);
    }

    PreparedChoiceBranch {
        elements: &branch.elements,
        min_occurs,
        max_occurs,
        slots,
        initial_missing_mins,
    }
}

/// Scans contiguous slices `observed_children[pos..end]` (`end > pos`) that form one valid
/// selection of `branch` (respecting `sequence_slots` order and per-element `minOccurs`/`maxOccurs`),
/// invoking `on_valid_end(end)` for each valid end index until it returns `ControlFlow::Break(())`.
fn visit_valid_branch_ends(
    branch: &PreparedChoiceBranch<'_>,
    observed_children: &[String],
    pos: usize,
    counts: &mut [usize],
    mut on_valid_end: impl FnMut(usize) -> ControlFlow<()>,
) {
    let m = branch.elements.len();
    if m == 0 {
        return;
    }
    counts[..m].fill(0);
    let mut missing_mins = branch.initial_missing_mins;
    let mut prev_slot: Option<usize> = None;

    for (offset, elem_name) in observed_children[pos..].iter().enumerate() {
        let Some(elem_idx) = branch.elements.iter().position(|e| e == elem_name) else {
            break;
        };
        let curr_slot = branch.slots[elem_idx];
        if let (Some(p), Some(c)) = (prev_slot, curr_slot)
            && c < p
        {
            break;
        }
        if curr_slot.is_some() {
            prev_slot = curr_slot;
        }
        counts[elem_idx] = counts[elem_idx].saturating_add(1);
        if let Some(limit) = branch.max_occurs[elem_idx]
            && counts[elem_idx] > limit
        {
            break;
        }
        if branch.min_occurs[elem_idx] > 0 && counts[elem_idx] == branch.min_occurs[elem_idx] {
            missing_mins -= 1;
        }
        if missing_mins == 0 && on_valid_end(pos + offset + 1).is_break() {
            break;
        }
    }
}

fn push_merged_interval(out: &mut Vec<(usize, usize)>, lo: usize, hi: usize) {
    if let Some((_, prev_hi)) = out.last_mut()
        && lo <= prev_hi.saturating_add(1)
    {
        *prev_hi = (*prev_hi).max(hi);
        return;
    }
    out.push((lo, hi));
}

/// Signals that the linear `O(n)` interval budget for `active` in the position-sweep DP has been
/// reached, triggering an exact `O(n)`-memory shared-frontier fallback.
#[derive(Clone, Copy, Debug)]
struct IntervalBudgetExceeded;

/// Minimum total interval elements allowed across all `BelowMinCounts::Intervals` allocations
/// in a single `choice_group_matches` position-sweep before switching to the shared `k`-frontier.
const MIN_CHOICE_INTERVAL_BUDGET: usize = 4096;

#[derive(Clone, PartialEq, Eq)]
enum BelowMinCounts {
    Empty,
    /// Single contiguous inclusive interval `[lo, hi]` with `lo <= hi < min_k_needed`.
    Range(usize, usize),
    /// Sorted, disjoint, non-adjacent inclusive intervals `(lo, hi)` (`prev.1 + 1 < next.0`).
    /// Stored in an exact-sized `Arc<[(usize, usize)]>` (no spare `Vec` capacity) and capped across
    /// the entire position-sweep by an `O(n)` interval budget so `active` cannot accumulate
    /// `Θ(n)` distinct `Θ(n)`-length interval vectors (`Θ(n^2)` memory).
    Intervals(Arc<[(usize, usize)]>),
}

impl BelowMinCounts {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    fn from_normalized(
        intervals: Vec<(usize, usize)>,
        interval_budget: &mut usize,
    ) -> Result<Self, IntervalBudgetExceeded> {
        match intervals.len() {
            0 => Ok(Self::Empty),
            1 => Ok(Self::Range(intervals[0].0, intervals[0].1)),
            len => {
                if len > *interval_budget {
                    return Err(IntervalBudgetExceeded);
                }
                *interval_budget -= len;
                Ok(Self::Intervals(Arc::from(intervals)))
            }
        }
    }

    fn insert_range(
        &mut self,
        lo: usize,
        hi: usize,
        interval_budget: &mut usize,
    ) -> Result<(), IntervalBudgetExceeded> {
        match self {
            Self::Empty => *self = Self::Range(lo, hi),
            Self::Range(a, b) => {
                if lo <= b.saturating_add(1) && *a <= hi.saturating_add(1) {
                    *a = (*a).min(lo);
                    *b = (*b).max(hi);
                } else if hi < *a {
                    *self = Self::from_normalized(vec![(lo, hi), (*a, *b)], interval_budget)?;
                } else {
                    *self = Self::from_normalized(vec![(*a, *b), (lo, hi)], interval_budget)?;
                }
            }
            Self::Intervals(arc) => {
                let idx = arc.partition_point(|&(a, _)| a <= lo);
                if let Some(prev) = idx.checked_sub(1)
                    && arc[prev].0 <= lo
                    && hi <= arc[prev].1
                {
                    return Ok(());
                }
                let mut merged = Vec::with_capacity(arc.len() + 1);
                let mut inserted = false;
                for &(a, b) in arc.iter() {
                    if !inserted && lo <= a {
                        push_merged_interval(&mut merged, lo, hi);
                        inserted = true;
                    }
                    push_merged_interval(&mut merged, a, b);
                }
                if !inserted {
                    push_merged_interval(&mut merged, lo, hi);
                }
                *self = Self::from_normalized(merged, interval_budget)?;
            }
        }
        Ok(())
    }

    fn merge(
        &mut self,
        other: &Self,
        interval_budget: &mut usize,
    ) -> Result<(), IntervalBudgetExceeded> {
        match other {
            Self::Empty => Ok(()),
            Self::Range(lo, hi) => self.insert_range(*lo, *hi, interval_budget),
            Self::Intervals(other_arc) => match self {
                Self::Empty => {
                    *self = Self::Intervals(Arc::clone(other_arc));
                    Ok(())
                }
                Self::Range(a, b) => {
                    let (ra, rb) = (*a, *b);
                    *self = Self::Intervals(Arc::clone(other_arc));
                    self.insert_range(ra, rb, interval_budget)
                }
                Self::Intervals(self_arc) => {
                    if Arc::ptr_eq(self_arc, other_arc) {
                        return Ok(());
                    }
                    let mut merged = Vec::with_capacity(self_arc.len() + other_arc.len());
                    let mut i = 0;
                    let mut j = 0;
                    while i < self_arc.len() && j < other_arc.len() {
                        if self_arc[i].0 <= other_arc[j].0 {
                            push_merged_interval(&mut merged, self_arc[i].0, self_arc[i].1);
                            i += 1;
                        } else {
                            push_merged_interval(&mut merged, other_arc[j].0, other_arc[j].1);
                            j += 1;
                        }
                    }
                    for &(lo, hi) in &self_arc[i..] {
                        push_merged_interval(&mut merged, lo, hi);
                    }
                    for &(lo, hi) in &other_arc[j..] {
                        push_merged_interval(&mut merged, lo, hi);
                    }
                    if merged.as_slice() == self_arc.as_ref() {
                        return Ok(());
                    }
                    if merged.as_slice() == other_arc.as_ref() {
                        *self = Self::Intervals(Arc::clone(other_arc));
                        return Ok(());
                    }
                    *self = Self::from_normalized(merged, interval_budget)?;
                    Ok(())
                }
            },
        }
    }

    fn prune_below(
        &mut self,
        min_viable: usize,
        interval_budget: &mut usize,
    ) -> Result<(), IntervalBudgetExceeded> {
        if min_viable == 0 {
            return Ok(());
        }
        match self {
            Self::Empty => Ok(()),
            Self::Range(lo, hi) => {
                if *hi < min_viable {
                    *self = Self::Empty;
                } else if *lo < min_viable {
                    *lo = min_viable;
                }
                Ok(())
            }
            Self::Intervals(arc) => {
                let idx = arc.partition_point(|&(_, hi)| hi < min_viable);
                if idx == 0 && arc.first().is_some_and(|&(lo, _)| lo >= min_viable) {
                    return Ok(());
                }
                let mut pruned = Vec::with_capacity(arc.len().saturating_sub(idx));
                for &(lo, hi) in &arc[idx..] {
                    pruned.push((lo.max(min_viable), hi));
                }
                *self = Self::from_normalized(pruned, interval_budget)?;
                Ok(())
            }
        }
    }
}

#[derive(Clone)]
struct SparseChoiceCounts {
    /// Reachable selection counts strictly less than `min_k_needed`.
    below_min: BelowMinCounts,
    /// Smallest reachable selection count in `min_k_needed..=effective_max`, if any.
    /// Any larger `k >= min_k_needed` is dominated because it satisfies the lower bound and
    /// can only perform worse against `effective_max`.
    min_valid: Option<usize>,
}

impl SparseChoiceCounts {
    fn empty() -> Self {
        Self {
            below_min: BelowMinCounts::Empty,
            min_valid: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.below_min.is_empty() && self.min_valid.is_none()
    }

    fn cheap_eq(&self, other: &Self) -> bool {
        self.min_valid == other.min_valid
            && match (&self.below_min, &other.below_min) {
                (BelowMinCounts::Empty, BelowMinCounts::Empty) => true,
                (BelowMinCounts::Range(a, b), BelowMinCounts::Range(c, d)) => a == c && b == d,
                (BelowMinCounts::Intervals(a), BelowMinCounts::Intervals(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }

    fn insert_range(
        &mut self,
        lo: usize,
        hi: usize,
        min_k_needed: usize,
        effective_max: usize,
        interval_budget: &mut usize,
    ) -> Result<(), IntervalBudgetExceeded> {
        if lo > hi || lo > effective_max {
            return Ok(());
        }
        let hi = hi.min(effective_max);
        if hi >= min_k_needed {
            let valid_lo = lo.max(min_k_needed);
            self.min_valid = Some(self.min_valid.map_or(valid_lo, |cur| cur.min(valid_lo)));
        }
        if lo < min_k_needed {
            let below_hi = hi.min(min_k_needed - 1);
            self.below_min
                .insert_range(lo, below_hi, interval_budget)?;
        }
        Ok(())
    }

    fn can_advance(&self, effective_max: usize) -> bool {
        !self.below_min.is_empty() || matches!(self.min_valid, Some(k) if k < effective_max)
    }

    fn shifted_by(
        &self,
        delta: usize,
        min_k_needed: usize,
        effective_max: usize,
        interval_budget: &mut usize,
    ) -> Result<Self, IntervalBudgetExceeded> {
        let mut out = Self::empty();
        if let Some(k) = self.min_valid
            && let Some(next_k) = k.checked_add(delta)
        {
            out.insert_range(
                next_k,
                next_k,
                min_k_needed,
                effective_max,
                interval_budget,
            )?;
        }
        match &self.below_min {
            BelowMinCounts::Empty => {}
            BelowMinCounts::Range(lo, hi) => {
                if let Some(next_lo) = lo.checked_add(delta) {
                    let next_hi = hi.saturating_add(delta);
                    out.insert_range(
                        next_lo,
                        next_hi,
                        min_k_needed,
                        effective_max,
                        interval_budget,
                    )?;
                }
            }
            BelowMinCounts::Intervals(arc) => {
                let mut shifted_intervals = Vec::with_capacity(arc.len());
                for &(lo, hi) in arc.iter() {
                    let Some(next_lo) = lo.checked_add(delta) else {
                        continue;
                    };
                    if next_lo > effective_max {
                        break;
                    }
                    let next_hi = hi.saturating_add(delta).min(effective_max);
                    if next_hi >= min_k_needed {
                        let valid_lo = next_lo.max(min_k_needed);
                        out.min_valid =
                            Some(out.min_valid.map_or(valid_lo, |cur| cur.min(valid_lo)));
                    }
                    if next_lo < min_k_needed {
                        let below_hi = next_hi.min(min_k_needed - 1);
                        shifted_intervals.push((next_lo, below_hi));
                    }
                }
                out.below_min =
                    BelowMinCounts::from_normalized(shifted_intervals, interval_budget)?;
            }
        }
        Ok(out)
    }

    fn merge_from(
        &mut self,
        other: &Self,
        interval_budget: &mut usize,
    ) -> Result<(), IntervalBudgetExceeded> {
        if let Some(k) = other.min_valid {
            self.min_valid = Some(self.min_valid.map_or(k, |cur| cur.min(k)));
        }
        self.below_min.merge(&other.below_min, interval_budget)
    }
}

/// Exact `O(n)`-memory shared-frontier DP over selection count `k`.
///
/// Instead of retaining per-position interval vectors in `active`, advances a single shared
/// position frontier layer by layer:
/// - Phase 1 (`k < min_k_needed`): exact reachable positions after `k` selections (`O(n)` memory).
/// - Phase 2 (`min_k_needed <= k <= effective_max`): global-visited BFS shortest path from the
///   `k == min_k_needed` frontier to `n`, visiting each position at most once (`O(n)` memory).
fn choice_group_matches_by_frontier(
    prepared: &[PreparedChoiceBranch<'_>],
    observed_children: &[String],
    rem_in_group: &[usize],
    counts: &mut [usize],
    min_k_needed: usize,
    effective_max: usize,
) -> bool {
    let n = observed_children.len();
    let mut next_group_pos = vec![n; n + 1];
    for i in (0..n).rev() {
        next_group_pos[i] = if rem_in_group[i] > rem_in_group[i + 1] {
            i
        } else {
            next_group_pos[i + 1]
        };
    }

    let start = next_group_pos[0];
    if start == n {
        return min_k_needed == 0;
    }

    let mut frontier = vec![start];
    let mut next_frontier = Vec::new();
    let mut seen_layer = vec![0usize; n + 1];

    // Phase 1: advance exact frontier for k = 0..min_k_needed.
    for k in 0..min_k_needed {
        let next_k = k + 1;
        let remaining_needed_after = min_k_needed - next_k;
        let max_steps_after = effective_max - next_k;
        next_frontier.clear();
        for &pos in &frontier {
            if pos == n || rem_in_group[pos] < min_k_needed - k {
                continue;
            }
            for branch in prepared {
                visit_valid_branch_ends(branch, observed_children, pos, counts, |raw_end| {
                    let end = next_group_pos[raw_end];
                    if end == n {
                        if remaining_needed_after > 0 {
                            return ControlFlow::Continue(());
                        }
                    } else if rem_in_group[end] < remaining_needed_after || max_steps_after == 0 {
                        return ControlFlow::Continue(());
                    }
                    if seen_layer[end] != next_k {
                        seen_layer[end] = next_k;
                        next_frontier.push(end);
                    }
                    ControlFlow::Continue(())
                });
            }
        }
        if next_frontier.is_empty() {
            return false;
        }
        std::mem::swap(&mut frontier, &mut next_frontier);
    }

    if frontier.contains(&n) {
        return true;
    }

    // Phase 2: once k >= min_k_needed, any revisit of `pos` at a larger k is dominated.
    let visited_mark = usize::MAX;
    for &pos in &frontier {
        seen_layer[pos] = visited_mark;
    }
    for step in min_k_needed..effective_max {
        let is_last_step = step + 1 == effective_max;
        next_frontier.clear();
        for &pos in &frontier {
            for branch in prepared {
                let mut reached_end = false;
                visit_valid_branch_ends(branch, observed_children, pos, counts, |raw_end| {
                    let end = next_group_pos[raw_end];
                    if end == n {
                        reached_end = true;
                        return ControlFlow::Break(());
                    }
                    if !is_last_step && seen_layer[end] != visited_mark {
                        seen_layer[end] = visited_mark;
                        next_frontier.push(end);
                    }
                    ControlFlow::Continue(())
                });
                if reached_end {
                    return true;
                }
            }
        }
        if next_frontier.is_empty() {
            return false;
        }
        std::mem::swap(&mut frontier, &mut next_frontier);
    }

    false
}

/// Dynamic-programming check that `observed_children` can be partitioned into a sequence of
/// valid branch selections of `group` whose count satisfies `group.min_occurs..=group.max_occurs`
/// (with sibling elements outside `group` skipped only between selections).
fn choice_group_matches(group: &XsdChoiceGroup, observed_children: &[String]) -> bool {
    let n = observed_children.len();
    let any_emptiable = group.branches.iter().any(|b| b.emptiable);
    let prepared: Vec<PreparedChoiceBranch<'_>> =
        group.branches.iter().map(prepare_choice_branch).collect();
    let in_group: Vec<bool> = observed_children
        .iter()
        .map(|name| {
            prepared
                .iter()
                .any(|b| b.elements.iter().any(|e| e == name))
        })
        .collect();

    let max_branch_elems = prepared.iter().map(|b| b.elements.len()).max().unwrap_or(0);
    let mut counts = vec![0usize; max_branch_elems];
    let total_in_group = in_group.iter().filter(|&&b| b).count();

    let unbounded_or_non_binding_max = match group.max_occurs {
        None => true,
        Some(max_occ) => {
            if group.min_occurs > max_occ {
                return false;
            }
            max_occ >= total_in_group
        }
    };

    if unbounded_or_non_binding_max {
        let required_k = if any_emptiable { 0 } else { group.min_occurs };
        if required_k > total_in_group {
            return false;
        }
        let mut active: BTreeMap<usize, usize> = BTreeMap::from([(0, 0)]);
        while let Some((pos, cur_max)) = active.pop_first() {
            if pos == n {
                return cur_max >= required_k;
            }
            if !in_group[pos] {
                active
                    .entry(pos + 1)
                    .and_modify(|m| *m = (*m).max(cur_max))
                    .or_insert(cur_max);
                continue;
            }
            let next_sel = cur_max.saturating_add(1);
            for branch in &prepared {
                visit_valid_branch_ends(branch, observed_children, pos, &mut counts, |end| {
                    active
                        .entry(end)
                        .and_modify(|m| *m = (*m).max(next_sel))
                        .or_insert(next_sel);
                    ControlFlow::Continue(())
                });
            }
        }
        return false;
    }

    let Some(max_occ) = group.max_occurs else {
        unreachable!();
    };
    let effective_max = max_occ.min(total_in_group);
    let min_k_needed = if any_emptiable { 0 } else { group.min_occurs };
    if min_k_needed > effective_max {
        return false;
    }

    let mut rem_in_group = vec![0usize; n + 1];
    for i in (0..n).rev() {
        rem_in_group[i] = rem_in_group[i + 1] + usize::from(in_group[i]);
    }

    // Cap total interval elements allocated across `active` to `O(n)`. If non-contiguous count
    // gaps would otherwise force `active` to retain many distinct interval slices, drop `active`
    // and finish with the exact `O(n)`-memory shared-frontier DP.
    let mut interval_budget = n.saturating_mul(2).max(MIN_CHOICE_INTERVAL_BUDGET);
    let mut init = SparseChoiceCounts::empty();
    let _ = init.insert_range(0, 0, min_k_needed, effective_max, &mut interval_budget);
    let mut active: BTreeMap<usize, SparseChoiceCounts> = BTreeMap::from([(0, init)]);
    let mut budget_exceeded = false;

    while let Some((pos, mut counts_at_pos)) = active.pop_first() {
        if pos == n {
            return counts_at_pos.min_valid.is_some();
        }
        if min_k_needed > 0 {
            let min_viable = min_k_needed.saturating_sub(rem_in_group[pos]);
            if counts_at_pos
                .below_min
                .prune_below(min_viable, &mut interval_budget)
                .is_err()
            {
                budget_exceeded = true;
                break;
            }
            if counts_at_pos.is_empty() {
                continue;
            }
        }
        if !in_group[pos] {
            match active.entry(pos + 1) {
                Entry::Vacant(v) => {
                    v.insert(counts_at_pos);
                }
                Entry::Occupied(mut occ) => {
                    if occ
                        .get_mut()
                        .merge_from(&counts_at_pos, &mut interval_budget)
                        .is_err()
                    {
                        budget_exceeded = true;
                        break;
                    }
                }
            }
            continue;
        }
        if max_occ == 0 || !counts_at_pos.can_advance(effective_max) {
            continue;
        }
        let Ok(shifted) =
            counts_at_pos.shifted_by(1, min_k_needed, effective_max, &mut interval_budget)
        else {
            budget_exceeded = true;
            break;
        };
        if shifted.is_empty() {
            continue;
        }
        let mut last_merge: Option<(SparseChoiceCounts, SparseChoiceCounts)> = None;
        for branch in &prepared {
            visit_valid_branch_ends(branch, observed_children, pos, &mut counts, |end| {
                if budget_exceeded {
                    return ControlFlow::Break(());
                }
                match active.entry(end) {
                    Entry::Vacant(v) => {
                        v.insert(shifted.clone());
                    }
                    Entry::Occupied(mut occ) => {
                        let target = occ.get_mut();
                        if target.cheap_eq(&shifted) {
                            return ControlFlow::Continue(());
                        }
                        if let Some((cached_prev, cached_next)) = &last_merge
                            && target.cheap_eq(cached_prev)
                        {
                            *target = cached_next.clone();
                            return ControlFlow::Continue(());
                        }
                        let prev = target.clone();
                        if target.merge_from(&shifted, &mut interval_budget).is_err() {
                            budget_exceeded = true;
                            return ControlFlow::Break(());
                        }
                        last_merge = Some((prev, target.clone()));
                    }
                }
                ControlFlow::Continue(())
            });
            if budget_exceeded {
                break;
            }
        }
        if budget_exceeded {
            break;
        }
    }

    if budget_exceeded {
        drop(active);
        return choice_group_matches_by_frontier(
            &prepared,
            observed_children,
            &rem_in_group,
            &mut counts,
            min_k_needed,
            effective_max,
        );
    }

    false
}

#[allow(clippy::too_many_arguments)]
fn close_element(
    end_name: &str,
    schema: &OfflineXsdSchema,
    path_stack: &mut Vec<String>,
    child_counts: &mut Vec<BTreeMap<String, usize>>,
    child_order: &mut Vec<Vec<String>>,
    child_seq_pos: &mut Vec<usize>,
    saw_text_stack: &mut Vec<bool>,
    violations: &mut Vec<XsdViolation>,
) -> Result<(), XmlXsdError> {
    let current_path = format!("/{}", path_stack.join("/"));
    let expected = path_stack.pop().ok_or_else(|| {
        XmlXsdError::XmlMalformedOrEncoding(format!("unexpected closing tag '</{end_name}>'"))
    })?;
    if expected != end_name {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "mismatched closing tag '</{end_name}>', expected '</{expected}>'"
        )));
    }
    let counts = child_counts.pop().unwrap_or_default();
    let observed_children = child_order.pop().unwrap_or_default();
    let _ = child_seq_pos.pop();
    let saw_text = saw_text_stack.pop().unwrap_or(false);

    if let Some(spec) = schema.elements.get(&current_path) {
        if !saw_text
            && let Some(ref gtype) = spec.text_type
            && let Err(msg) = validate_gnivc_lexical("", gtype)
        {
            violations.push(XsdViolation {
                xml_path: current_path.clone(),
                target: "#text".to_owned(),
                code: "GNIVC_LEXICAL".to_owned(),
                message: msg,
            });
        }
        if !spec.choice_groups.is_empty() {
            for group in &spec.choice_groups {
                if !choice_group_matches(group, &observed_children) {
                    let max_desc = group
                        .max_occurs
                        .map_or_else(|| "unbounded".to_owned(), |m| m.to_string());
                    violations.push(XsdViolation {
                        xml_path: current_path.clone(),
                        target: end_name.to_owned(),
                        code: "CHOICE_VIOLATION".to_owned(),
                        message: format!(
                            "children under '{current_path}' do not match any valid partitioning of xs:choice (minOccurs={}, maxOccurs={max_desc})",
                            group.min_occurs
                        ),
                    });
                }
            }
        } else if spec.is_choice && !spec.allowed_children.is_empty() {
            let distinct_chosen = spec
                .allowed_children
                .iter()
                .filter(|c| counts.get(&c.name).copied().unwrap_or(0) > 0)
                .count();
            if distinct_chosen != 1 {
                violations.push(XsdViolation {
                    xml_path: current_path.clone(),
                    target: end_name.to_owned(),
                    code: "CHOICE_VIOLATION".to_owned(),
                    message: format!(
                        "xs:choice under '{current_path}' requires exactly 1 branch, found {distinct_chosen}"
                    ),
                });
            }
        }

        for req_child in &spec.required_children {
            let min_occ = spec
                .allowed_children
                .iter()
                .find(|c| &c.name == req_child)
                .map_or(1, |c| c.min_occurs);
            let actual = counts.get(req_child).copied().unwrap_or(0);
            if actual < min_occ {
                violations.push(XsdViolation {
                    xml_path: current_path.clone(),
                    target: req_child.clone(),
                    code: "MISSING_REQUIRED_CHILD".to_owned(),
                    message: format!(
                        "required child element '<{req_child}>' occurred {actual} time(s), expected >= {min_occ} under '{current_path}'"
                    ),
                });
            }
        }
    }
    Ok(())
}

// ============================================================================
// Built-in FNS / SFR Offline XSD Baseline Definitions (9 Statutory Formats)
// ============================================================================

fn attr_req(name: &str, gnivc_type: Option<GnivcType>) -> XsdAttributeSpec {
    XsdAttributeSpec {
        name: name.to_owned(),
        required: true,
        prohibited: false,
        gnivc_type,
    }
}

fn attr_opt(name: &str, gnivc_type: Option<GnivcType>) -> XsdAttributeSpec {
    XsdAttributeSpec {
        name: name.to_owned(),
        required: false,
        prohibited: false,
        gnivc_type,
    }
}

fn elem(
    path: &str,
    required_children: &[&str],
    sequence_order: &[&str],
    attributes: Vec<XsdAttributeSpec>,
    text_type: Option<GnivcType>,
) -> (String, XsdElementSpec) {
    (
        path.to_owned(),
        XsdElementSpec {
            path: path.to_owned(),
            required_children: required_children.iter().map(|s| (*s).to_owned()).collect(),
            sequence_order: sequence_order.iter().map(|s| (*s).to_owned()).collect(),
            sequence_slots: BTreeMap::new(),
            allowed_children: Vec::new(),
            strict_children: false,
            strict_attributes: false,
            is_choice: false,
            choice_groups: Vec::new(),
            attributes,
            text_type,
        },
    )
}

fn n_19_2() -> GnivcType {
    GnivcType::Numeric {
        total_digits: 19,
        fraction_digits: 2,
        allow_negative: false,
    }
}

fn n_26_11() -> GnivcType {
    GnivcType::Numeric {
        total_digits: 26,
        fraction_digits: 11,
        allow_negative: false,
    }
}

fn n_15_int() -> GnivcType {
    GnivcType::Numeric {
        total_digits: 15,
        fraction_digits: 0,
        allow_negative: false,
    }
}

/// УПД 5.03 (`ON_NSCHFDOPPR`, Order #970, including line 5б `НомСчФПродАв`/`ДатаСчФПродАв`).
fn schema_upd_503() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["СвУчДокОбор", "Документ"],
            vec![
                attr_req("ИдФайл", Some(GnivcType::TextRange { min: 1, max: 255 })),
                attr_req(
                    "ВерсФорм",
                    Some(GnivcType::Enum {
                        values: vec!["5.03".to_owned()],
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["СвСчФакт", "ТаблСчФакт"],
            &["СвСчФакт", "ТаблСчФакт", "СвПродПер", "Подписант"],
            vec![
                attr_req(
                    "КНД",
                    Some(GnivcType::Enum {
                        values: vec!["1115131".to_owned()],
                    }),
                ),
                attr_req(
                    "Функция",
                    Some(GnivcType::Enum {
                        values: vec!["СЧФ".to_owned(), "ДОП".to_owned(), "СЧФДОП".to_owned()],
                    }),
                ),
                attr_req("ДатаИнфПр", Some(GnivcType::DateRu)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/СвСчФакт",
            &["СвПрод", "СвПокуп"],
            &[
                "СвПрод",
                "ГрузОт",
                "ГрузПолуч",
                "СвПРД",
                "ДокПдтвОтгр",
                "СвПокуп",
                "СвПродПер",
                "ДопСвФХЖ1",
            ],
            vec![
                attr_req("НомерДок", Some(GnivcType::TextRange { min: 1, max: 1000 })),
                attr_req("ДатаДок", Some(GnivcType::DateRu)),
                attr_req(
                    "КодОКВ",
                    Some(GnivcType::TextExact {
                        len: 3,
                        digits_only: true,
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/СвСчФакт/СвПрод/ИдСв/СвЮЛУч",
            &[],
            &[],
            vec![
                attr_req("ИННЮЛ", Some(GnivcType::Inn)),
                attr_opt("КПП", Some(GnivcType::Kpp)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/СвСчФакт/СвПокуп/ИдСв/СвЮЛУч",
            &[],
            &[],
            vec![
                attr_req("ИННЮЛ", Some(GnivcType::Inn)),
                attr_opt("КПП", Some(GnivcType::Kpp)),
            ],
            None,
        ),
        // Line 5б advance invoice link inside УПД 5.03.
        elem(
            "/Файл/Документ/СвСчФакт/СвАвСчФ",
            &[],
            &[],
            vec![
                attr_req(
                    "НомСчФПродАв",
                    Some(GnivcType::TextRange { min: 1, max: 1000 }),
                ),
                attr_req("ДатаСчФПродАв", Some(GnivcType::DateRu)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/ТаблСчФакт",
            &["СведТов", "ВсегоОпл"],
            &["СведТов", "ВсегоОпл"],
            vec![],
            None,
        ),
        elem(
            "/Файл/Документ/ТаблСчФакт/СведТов",
            &[],
            &[],
            vec![
                attr_req("НомСтр", Some(n_15_int())),
                attr_req("НаимТов", Some(GnivcType::TextRange { min: 1, max: 1000 })),
                attr_opt("КолТов", Some(n_26_11())),
                attr_opt("ЦенаТов", Some(n_26_11())),
                attr_opt("СтТовБезНДС", Some(n_19_2())),
                attr_req("СтТовУчНал", Some(n_19_2())),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/ТаблСчФакт/ВсегоОпл",
            &[],
            &[],
            vec![
                attr_opt("СтТовБезНДСВсего", Some(n_19_2())),
                attr_req("СтТовУчНалВсего", Some(n_19_2())),
            ],
            None,
        ),
    ]);

    OfflineXsdSchema {
        schema_id: "ON_NSCHFDOPPR".to_owned(),
        format_version: "5.03".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}

/// УКД 5.02 (`ON_NKORSCHFDOPPR`).
fn schema_ukd_502() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["СвУчДокОбор", "Документ"],
            vec![
                attr_req("ИдФайл", Some(GnivcType::TextRange { min: 1, max: 255 })),
                attr_req(
                    "ВерсФорм",
                    Some(GnivcType::Enum {
                        values: vec!["5.02".to_owned()],
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["СвКСчФ", "ТаблКСчФ"],
            &["СвКСчФ", "ТаблКСчФ", "Подписант"],
            vec![attr_req("ДатаИнфПр", Some(GnivcType::DateRu))],
            None,
        ),
        elem(
            "/Файл/Документ/СвКСчФ",
            &[],
            &[],
            vec![
                attr_req(
                    "НомерКСчФ",
                    Some(GnivcType::TextRange { min: 1, max: 1000 }),
                ),
                attr_req("ДатаКСчФ", Some(GnivcType::DateRu)),
            ],
            None,
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "ON_NKORSCHFDOPPR".to_owned(),
        format_version: "5.02".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}

/// Декларация НДС 5.12 (`NO_NDS`, КНД 1151001).
fn schema_nds_512() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["Документ"],
            vec![
                attr_req("ИдФайл", Some(GnivcType::TextRange { min: 1, max: 255 })),
                attr_req(
                    "ВерсФорм",
                    Some(GnivcType::Enum {
                        values: vec!["5.12".to_owned()],
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["СвНП", "НДС"],
            &["СвНП", "Подписант", "НДС"],
            vec![
                attr_req(
                    "КНД",
                    Some(GnivcType::Enum {
                        values: vec!["1151001".to_owned()],
                    }),
                ),
                attr_req("ДатаДок", Some(GnivcType::DateRu)),
                attr_req(
                    "Период",
                    Some(GnivcType::TextExact {
                        len: 2,
                        digits_only: true,
                    }),
                ),
                attr_req(
                    "ОтчетГод",
                    Some(GnivcType::TextExact {
                        len: 4,
                        digits_only: true,
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/СвНП/НПЮЛ",
            &[],
            &[],
            vec![
                attr_req("ИННЮЛ", Some(GnivcType::Inn)),
                attr_req("КПП", Some(GnivcType::Kpp)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/НДС",
            &["СумУпл1П"],
            &["СумУпл1П", "Раздел3", "КнигаПрод"],
            vec![],
            None,
        ),
        elem(
            "/Файл/Документ/НДС/СумУпл1П",
            &[],
            &[],
            vec![
                attr_req("ОКТМО", Some(GnivcType::Oktmo)),
                attr_req("КБК", Some(GnivcType::Kbk)),
                attr_req("СумНалПУпл", Some(n_15_int())),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/НДС/Раздел3",
            &[],
            &[],
            vec![
                attr_opt("НалБаза22", Some(n_15_int())),
                attr_opt("СумНал22", Some(n_15_int())),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/НДС/КнигаПрод/КнПродСтр",
            &[],
            &[],
            vec![
                attr_req("КодВидОпер", Some(GnivcType::Kvo)),
                attr_opt("СтоимПродСФБезНДС22", Some(n_19_2())),
                attr_opt("СумНДССФ22", Some(n_19_2())),
                attr_opt(
                    "НомСчФПродАв",
                    Some(GnivcType::TextRange { min: 1, max: 1000 }),
                ),
                attr_opt("ДатаСчФПродАв", Some(GnivcType::DateRu)),
            ],
            None,
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "NO_NDS".to_owned(),
        format_version: "5.12".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}

/// Уведомление ЕНП КНД 1110355 v5.03 (`UT_UVEDISCHSUM`).
fn schema_uved_1110355_503() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["Документ"],
            vec![
                attr_req("ИдФайл", Some(GnivcType::TextRange { min: 1, max: 255 })),
                attr_req(
                    "ВерсФорм",
                    Some(GnivcType::Enum {
                        values: vec!["5.03".to_owned()],
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["УведИсчСум"],
            &["СвНП", "Подписант", "УведИсчСум"],
            vec![
                attr_req(
                    "КНД",
                    Some(GnivcType::Enum {
                        values: vec!["1110355".to_owned()],
                    }),
                ),
                attr_req("ДатаДок", Some(GnivcType::DateRu)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/УведИсчСум/ДаннУвед",
            &[],
            &[],
            vec![
                attr_req("КПП", Some(GnivcType::Kpp)),
                attr_req("ОКТМО", Some(GnivcType::Oktmo)),
                attr_req("КБК", Some(GnivcType::Kbk)),
                attr_req("СумНалог", Some(n_19_2())),
            ],
            None,
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "UT_UVEDISCHSUM".to_owned(),
        format_version: "5.03".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}

/// 6-НДФЛ (`NO_NDFL6`).
fn schema_ndfl6() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["Документ"],
            vec![attr_req(
                "ИдФайл",
                Some(GnivcType::TextRange { min: 1, max: 255 }),
            )],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["НДФЛ6"],
            &["СвНП", "Подписант", "НДФЛ6"],
            vec![
                attr_req(
                    "КНД",
                    Some(GnivcType::Enum {
                        values: vec!["1151100".to_owned()],
                    }),
                ),
                attr_req("ДатаДок", Some(GnivcType::DateRu)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/НДФЛ6/ОбязНА",
            &[],
            &[],
            vec![
                attr_req("КБК", Some(GnivcType::Kbk)),
                attr_req("СумНалУд", Some(n_15_int())),
            ],
            None,
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "NO_NDFL6".to_owned(),
        format_version: "5.05".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}

/// РСВ (`NO_RASCHSV`).
fn schema_rsv() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["Документ"],
            vec![attr_req(
                "ИдФайл",
                Some(GnivcType::TextRange { min: 1, max: 255 }),
            )],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["РасчетСВ"],
            &["СвНП", "Подписант", "РасчетСВ"],
            vec![
                attr_req(
                    "КНД",
                    Some(GnivcType::Enum {
                        values: vec!["1151111".to_owned()],
                    }),
                ),
                attr_req("ДатаДок", Some(GnivcType::DateRu)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/РасчетСВ/ОбязПлатСВ",
            &[],
            &[],
            vec![
                attr_req("ОКТМО", Some(GnivcType::Oktmo)),
                attr_req("КБК", Some(GnivcType::Kbk)),
                attr_req("СумСВУпл", Some(n_19_2())),
            ],
            None,
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "NO_RASCHSV".to_owned(),
        format_version: "5.06".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}

/// ЕФС-1 (`EFS_1`).
fn schema_efs1() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem("/ЭДПФР", &["ЕФС-1"], &["ЕФС-1"], vec![], None),
        elem(
            "/ЭДПФР/ЕФС-1",
            &["Страхователь"],
            &["Страхователь", "ЗЛ"],
            vec![],
            None,
        ),
        elem(
            "/ЭДПФР/ЕФС-1/Страхователь/ИНН",
            &[],
            &[],
            vec![],
            Some(GnivcType::Inn),
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "EFS_1".to_owned(),
        format_version: "2.0".to_owned(),
        root_element: "ЭДПФР".to_owned(),
        elements,
    }
}

/// Опись по ст. 93 НК РФ 5.03 (`ON_DOCNPNO`, КНД 1165086).
fn schema_docnpno_503() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["Документ"],
            vec![
                attr_req("ИдФайл", Some(GnivcType::TextRange { min: 1, max: 255 })),
                attr_req(
                    "ВерсФорм",
                    Some(GnivcType::Enum {
                        values: vec!["5.03".to_owned()],
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["СвТрДок"],
            &["СвТрДок", "СвДок"],
            vec![
                attr_req(
                    "КНД",
                    Some(GnivcType::Enum {
                        values: vec!["1165086".to_owned()],
                    }),
                ),
                attr_req("ДатаДок", Some(GnivcType::DateRu)),
            ],
            None,
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "ON_DOCNPNO".to_owned(),
        format_version: "5.03".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}

/// БФО 5.11 (`NO_BOUCH`, КНД 0710099).
fn schema_bfo_511() -> OfflineXsdSchema {
    let elements = BTreeMap::from([
        elem(
            "/Файл",
            &["Документ"],
            &["Документ"],
            vec![
                attr_req("ИдФайл", Some(GnivcType::TextRange { min: 1, max: 255 })),
                attr_req(
                    "ВерсФорм",
                    Some(GnivcType::Enum {
                        values: vec!["5.11".to_owned()],
                    }),
                ),
            ],
            None,
        ),
        elem(
            "/Файл/Документ",
            &["Баланс"],
            &["СвНП", "Подписант", "Баланс", "ФинРез"],
            vec![
                attr_req(
                    "КНД",
                    Some(GnivcType::Enum {
                        values: vec!["0710099".to_owned()],
                    }),
                ),
                attr_req("ДатаДок", Some(GnivcType::DateRu)),
            ],
            None,
        ),
        elem(
            "/Файл/Документ/Баланс",
            &[],
            &[],
            vec![
                attr_req("АктивВсего", Some(n_15_int())),
                attr_req("ПассивВсего", Some(n_15_int())),
            ],
            None,
        ),
    ]);
    OfflineXsdSchema {
        schema_id: "NO_BOUCH".to_owned(),
        format_version: "5.11".to_owned(),
        root_element: "Файл".to_owned(),
        elements,
    }
}
