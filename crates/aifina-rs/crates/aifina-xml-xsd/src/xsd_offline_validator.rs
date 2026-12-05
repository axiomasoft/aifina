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

use std::collections::{BTreeMap, BTreeSet};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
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
}

/// Attribute specification inside a compiled offline XSD element rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XsdAttributeSpec {
    /// Attribute local name.
    pub name: String,
    /// Whether this attribute is mandatory (`use="required"`).
    pub required: bool,
    /// Optional GNIVC lexical type constraint.
    pub gnivc_type: Option<GnivcType>,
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
    }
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

/// Compiles a raw offline `.xsd` XML document into `OfflineXsdSchema`, rejecting `DOCTYPE`,
/// `ENTITY`, and external `xs:import` / `xs:include` URIs (`P9`).
pub fn compile_raw_xsd_bytes(xsd_bytes: &[u8]) -> Result<OfflineXsdSchema, XmlXsdError> {
    let decoded = decode_fns_xml(xsd_bytes)?;
    scan_forbidden_xml_constructs(&decoded.decoded_utf8)?;

    let mut reader = Reader::from_str(&decoded.decoded_utf8);
    reader.config_mut().trim_text(true);

    let mut elements: BTreeMap<String, XsdElementSpec> = BTreeMap::new();
    let mut element_stack: Vec<String> = Vec::new();
    let mut root_element: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let tag = local_name_str(e.name().as_ref())?;
                inspect_xsd_start_tag(
                    &tag,
                    e,
                    &mut element_stack,
                    &mut root_element,
                    &mut elements,
                    false,
                )?;
            }
            Ok(Event::Empty(ref e)) => {
                let tag = local_name_str(e.name().as_ref())?;
                inspect_xsd_start_tag(
                    &tag,
                    e,
                    &mut element_stack,
                    &mut root_element,
                    &mut elements,
                    true,
                )?;
            }
            Ok(Event::End(ref e)) => {
                let tag = local_name_str(e.name().as_ref())?;
                if tag == "element" {
                    let _ = element_stack.pop();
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

    Ok(OfflineXsdSchema {
        schema_id: "CUSTOM_XSD".to_owned(),
        format_version: "1.0".to_owned(),
        root_element: root_element.unwrap_or_else(|| "Файл".to_owned()),
        elements,
    })
}

fn inspect_xsd_start_tag(
    tag: &str,
    e: &BytesStart<'_>,
    element_stack: &mut Vec<String>,
    root_element: &mut Option<String>,
    elements: &mut BTreeMap<String, XsdElementSpec>,
    is_empty: bool,
) -> Result<(), XmlXsdError> {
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

    if tag == "import" || tag == "include" || tag == "redefine" {
        if let Some(loc) = attrs.get("schemaLocation")
            && is_forbidden_external_uri(loc)
        {
            return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                "external xs:{tag} schemaLocation '{loc}' is strictly forbidden (P9 offline law)"
            )));
        }
        return Ok(());
    }

    if tag == "element"
        && let Some(name) = attrs.get("name")
    {
        if element_stack.is_empty() && root_element.is_none() {
            *root_element = Some(name.clone());
        }
        let parent_path = if element_stack.is_empty() {
            None
        } else {
            Some(format!("/{}", element_stack.join("/")))
        };
        let min_occurs = attrs.get("minOccurs").map_or("1", String::as_str);
        if let Some(parent) = parent_path {
            let parent_spec = elements
                .entry(parent.clone())
                .or_insert_with(|| XsdElementSpec {
                    path: parent,
                    required_children: Vec::new(),
                    sequence_order: Vec::new(),
                    attributes: Vec::new(),
                    text_type: None,
                });
            if min_occurs != "0" && !parent_spec.required_children.contains(name) {
                parent_spec.required_children.push(name.clone());
            }
            if !parent_spec.sequence_order.contains(name) {
                parent_spec.sequence_order.push(name.clone());
            }
        }

        element_stack.push(name.clone());
        let current_path = format!("/{}", element_stack.join("/"));
        elements
            .entry(current_path.clone())
            .or_insert_with(|| XsdElementSpec {
                path: current_path,
                required_children: Vec::new(),
                sequence_order: Vec::new(),
                attributes: Vec::new(),
                text_type: None,
            });
        if is_empty {
            let _ = element_stack.pop();
        }
        return Ok(());
    }

    if tag == "attribute"
        && let Some(attr_name) = attrs.get("name")
        && !element_stack.is_empty()
    {
        let current_path = format!("/{}", element_stack.join("/"));
        let required = attrs.get("use").is_some_and(|u| u == "required");
        let spec = elements
            .entry(current_path.clone())
            .or_insert_with(|| XsdElementSpec {
                path: current_path,
                required_children: Vec::new(),
                sequence_order: Vec::new(),
                attributes: Vec::new(),
                text_type: None,
            });
        spec.attributes.push(XsdAttributeSpec {
            name: attr_name.clone(),
            required,
            gnivc_type: None,
        });
    }

    Ok(())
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
    let mut child_sets: Vec<BTreeSet<String>> = Vec::new();
    let mut child_seq_pos: Vec<usize> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                handle_element_open(
                    e,
                    schema,
                    options.extract_cells,
                    &mut path_stack,
                    &mut child_sets,
                    &mut child_seq_pos,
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
                    &mut child_sets,
                    &mut child_seq_pos,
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
                    &mut child_sets,
                    &mut child_seq_pos,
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

#[allow(clippy::too_many_arguments)]
fn handle_element_open(
    e: &BytesStart<'_>,
    schema: &OfflineXsdSchema,
    extract_cells: bool,
    path_stack: &mut Vec<String>,
    child_sets: &mut Vec<BTreeSet<String>>,
    child_seq_pos: &mut Vec<usize>,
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

    // Check parent sequence & record observed child.
    if !path_stack.is_empty() {
        let parent_path = format!("/{}", path_stack.join("/"));
        if let Some(seen) = child_sets.last_mut() {
            seen.insert(tag.clone());
        }
        if let Some(parent_spec) = schema.elements.get(&parent_path)
            && !parent_spec.sequence_order.is_empty()
            && let Some(idx_in_seq) = parent_spec.sequence_order.iter().position(|n| n == &tag)
            && let Some(last_pos) = child_seq_pos.last_mut()
        {
            if idx_in_seq < *last_pos {
                violations.push(XsdViolation {
                    xml_path: parent_path,
                    target: tag.clone(),
                    code: "SEQUENCE_ORDER".to_owned(),
                    message: format!("child element '{tag}' appeared out of XSD sequence order"),
                });
            } else {
                *last_pos = idx_in_seq;
            }
        }
    }

    path_stack.push(tag.clone());
    child_sets.push(BTreeSet::new());
    child_seq_pos.push(0);

    let current_path = format!("/{}", path_stack.join("/"));

    let mut observed_attrs: BTreeMap<String, String> = BTreeMap::new();
    for attr_res in e.attributes() {
        let attr = attr_res.map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("malformed XML attribute: {err}"))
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

        if extract_cells {
            extracted_cells.push(ExtractedXmlCell {
                xml_path: current_path.clone(),
                target: key.clone(),
                value: val.clone(),
            });
        }
        observed_attrs.insert(key, val);
    }

    if let Some(spec) = schema.elements.get(&current_path) {
        for attr_spec in &spec.attributes {
            match observed_attrs.get(&attr_spec.name) {
                Some(actual) => {
                    if let Some(ref gtype) = attr_spec.gnivc_type
                        && let Err(msg) = validate_gnivc_lexical(actual, gtype)
                    {
                        violations.push(XsdViolation {
                            xml_path: current_path.clone(),
                            target: attr_spec.name.clone(),
                            code: "GNIVC_LEXICAL".to_owned(),
                            message: format!(
                                "attribute '{}' failed GNIVC validation: {msg}",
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
    }

    if is_empty {
        close_element(
            &tag,
            schema,
            path_stack,
            child_sets,
            child_seq_pos,
            violations,
        )?;
    }

    Ok(())
}

fn close_element(
    end_name: &str,
    schema: &OfflineXsdSchema,
    path_stack: &mut Vec<String>,
    child_sets: &mut Vec<BTreeSet<String>>,
    child_seq_pos: &mut Vec<usize>,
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
    let seen = child_sets.pop().unwrap_or_default();
    let _ = child_seq_pos.pop();

    if let Some(spec) = schema.elements.get(&current_path) {
        for req_child in &spec.required_children {
            if !seen.contains(req_child) {
                violations.push(XsdViolation {
                    xml_path: current_path.clone(),
                    target: req_child.clone(),
                    code: "MISSING_REQUIRED_CHILD".to_owned(),
                    message: format!(
                        "required child element '<{req_child}>' missing under '{current_path}'"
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
        gnivc_type,
    }
}

fn attr_opt(name: &str, gnivc_type: Option<GnivcType>) -> XsdAttributeSpec {
    XsdAttributeSpec {
        name: name.to_owned(),
        required: false,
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
