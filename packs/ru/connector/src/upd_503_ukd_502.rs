//! Offline primary-title encoding. Schema IDs and the electronic-title version belong to the pack.
use aifina_core::{BusinessDate, ProblemDetails};
use aifina_docs::model::{AdvanceInvoiceLink as Advance, PrimaryDocument, PrimaryKind};
use aifina_parser_sandbox::SandboxedParserHost;
use aifina_ports::XsdValidator;
use encoding_rs::WINDOWS_1251;
use quick_xml::{
    Writer,
    events::{BytesEnd, BytesStart, BytesText, Event},
};
use serde::Deserialize;
use std::fmt::Write;

mod traceability;
pub use traceability::agent_title;

const SELLER_SCHEMA: &str = "ON_NSCHFDOPPR_1_997_01_05_03_05";
pub(super) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()).with_status(422)
}
fn date(d: BusinessDate) -> String {
    let d = d.inner();
    format!("{:02}.{:02}.{:04}", d.day(), d.month(), d.year())
}
fn decimal(buffer: &mut String, n: i64) -> &str {
    let u = n.unsigned_abs();
    buffer.clear();
    let _ = write!(
        buffer,
        "{}{}.{:02}",
        if n < 0 { "-" } else { "" },
        u / 100,
        u % 100
    );
    buffer
}
/// Original external file identity and bytes, after offline validation.
pub struct SourceXml {
    /// Safe archive basename.
    pub filename: String,
    /// Original CP1251 bytes, including the encoding declaration.
    pub bytes: Vec<u8>,
}
/// Corporate participant in a seller title.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Party {
    name: String,
    inn: String,
}
/// Supplemental seller-title facts absent from the jurisdiction-neutral graph.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SellerTitle {
    #[serde(skip)]
    pub(crate) igk: Option<String>,
    file_id: String,
    pub(crate) number: String,
    time: String,
    seller: Party,
    buyer: Party,
    signer_surname: String,
    signer_name: String,
    #[serde(default)]
    pub(super) transfer_only: bool,
    #[serde(default)]
    agent_transfer: bool,
    payment: Option<Payment>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payment {
    number: String,
    date: BusinessDate,
}

struct Xml(Writer<Vec<u8>>);
impl Xml {
    fn element(
        &mut self,
        name: &str,
        attrs: &[(&str, &str)],
        empty: bool,
    ) -> Result<(), ProblemDetails> {
        let mut elem = BytesStart::new(name);
        for &(k, v) in attrs {
            elem.push_attribute((k, v));
        }
        self.0
            .write_event(if empty {
                Event::Empty(elem)
            } else {
                Event::Start(elem)
            })
            .map_err(invalid)
    }
    fn close(&mut self, name: &str) -> Result<(), ProblemDetails> {
        self.0
            .write_event(Event::End(BytesEnd::new(name)))
            .map_err(invalid)
    }
    fn party(&mut self, name: &str, p: &Party) -> Result<(), ProblemDetails> {
        self.element(name, &[], false)?;
        self.element("ИдСв", &[], false)?;
        self.element("СвЮЛУч", &[("НаимОрг", &p.name), ("ИННЮЛ", &p.inn)], true)?;
        self.close("ИдСв")?;
        self.close(name)
    }
    fn vat(&mut self, tag: &str, amount: &str) -> Result<(), ProblemDetails> {
        self.element(tag, &[], false)?;
        self.element("СумНал", &[], false)?;
        self.0
            .write_event(Event::Text(BytesText::new(amount)))
            .map_err(invalid)?;
        self.close("СумНал")?;
        self.close(tag)
    }
    fn advances(&mut self, links: &[Advance], igk: Option<&str>) -> Result<(), ProblemDetails> {
        if !links.is_empty() || igk.is_some() {
            let attrs = igk.map(|code| [("ИдГосКон", code)]);
            self.element("ДопСвФХЖ1", attrs.as_ref().map_or(&[], |a| &a[..]), false)?;
            for a in links {
                self.element(
                    "СопрДокФХЖ",
                    &[
                        ("РеквНаимДок", "АСЧФ"),
                        ("РеквНомерДок", &a.invoice_number),
                        ("РеквДатаДок", &date(a.invoice_date)),
                    ],
                    true,
                )?;
            }
            self.close("ДопСвФХЖ1")?;
        }
        Ok(())
    }
}
pub(super) fn validate(
    validator: &dyn XsdValidator,
    schema: &str,
    bytes: &[u8],
) -> Result<(), ProblemDetails> {
    let report = validator.validate(bytes, schema)?;
    if !report.valid {
        return Err(invalid(
            report
                .violations
                .first()
                .map_or("XML rejected by schema", |v| v.message.as_str()),
        ));
    }
    Ok(())
}
fn basename(id: &str, prefix: &str) -> Result<String, ProblemDetails> {
    if !id
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('_'))
        || id.len() > 255
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid("invalid statutory file identity"));
    }
    Ok(format!("{id}.xml"))
}
/// Generate one seller UPD with booked amounts, payment evidence and ordered line 5b references.
pub(super) fn upd(
    doc: &PrimaryDocument,
    t: &SellerTitle,
    validator: &dyn XsdValidator,
) -> Result<SourceXml, ProblemDetails> {
    let h = &doc.header;
    if h.kind != PrimaryKind::Transfer
        || h.minor_exponent != 2
        || h.totals.net.currency.as_str() != "RUB"
    {
        return Err(invalid(
            "UPD seller title requires a ruble transfer document",
        ));
    }
    let mut x = Xml(Writer::new(
        br#"<?xml version="1.0" encoding="windows-1251"?>"#.to_vec(),
    ));
    x.element(
        "Файл",
        &[
            ("ИдФайл", &t.file_id),
            ("ВерсФорм", "5.03"),
            ("ВерсПрог", "AiFina"),
        ],
        false,
    )?;
    let issued = date(h.doc_signed_on);
    x.element(
        "Документ",
        &[
            ("КНД", "1115131"),
            (
                "Функция",
                if t.transfer_only {
                    "ДОП"
                } else {
                    "СЧФДОП"
                },
            ),
            ("ДатаИнфПр", &issued),
            ("ВремИнфПр", &t.time),
        ],
        false,
    )?;
    x.element(
        "СвСчФакт",
        &[("НомерДок", &t.number), ("ДатаДок", &issued)],
        false,
    )?;
    x.party("СвПрод", &t.seller)?;
    if let Some(p) = &t.payment {
        x.element(
            "СвПРД",
            &[("НомерПРД", &p.number), ("ДатаПРД", &date(p.date))],
            true,
        )?;
    }
    x.party("СвПокуп", &t.buyer)?;
    x.element(
        "ДенИзм",
        &[("КодОКВ", "643"), ("НаимОКВ", "Российский рубль")],
        true,
    )?;
    if t.agent_transfer {
        if !t.transfer_only {
            return Err(invalid("agent transfer requires transfer-only title"));
        }
        x.element("ДопСвФХЖ1", &[("СпОбстФДОП", "00005")], true)?;
    } else if !t.transfer_only {
        x.advances(&doc.advance_invoices, t.igk.as_deref())?;
    }
    x.close("СвСчФакт")?;
    x.element("ТаблСчФакт", &[], false)?;
    let (mut net, mut gross, mut vat) = (String::new(), String::new(), String::new());
    for (i, l) in doc.lines.iter().enumerate() {
        let rate = match (l.vat_rate.num(), l.vat_rate.den()) {
            _ if t.agent_transfer => "без НДС".into(),
            (n, 100) => format!("{n}%"),
            (n, d) if n.checked_add(100) == Some(d) => format!("{n}/{d}"),
            _ => return Err(invalid("unsupported UPD VAT fraction")),
        };
        x.element(
            "СведТов",
            &[
                ("НомСтр", &(i + 1).to_string()),
                ("НалСт", &rate),
                ("СтТовБезНДС", decimal(&mut net, l.totals.net.minor)),
                ("СтТовУчНал", decimal(&mut gross, l.totals.gross.minor)),
            ],
            false,
        )?;
        if t.agent_transfer {
            x.marks(l)?;
        }
        x.vat("СумНал", decimal(&mut vat, l.totals.vat.minor))?;
        x.close("СведТов")?;
    }
    x.element(
        "ВсегоОпл",
        &[
            ("СтТовБезНДСВсего", decimal(&mut net, h.totals.net.minor)),
            ("СтТовУчНалВсего", decimal(&mut gross, h.totals.gross.minor)),
        ],
        false,
    )?;
    x.vat("СумНалВсего", decimal(&mut vat, h.totals.vat.minor))?;
    x.close("ВсегоОпл")?;
    x.close("ТаблСчФакт")?;
    x.element("Подписант", &[("СпосПодтПолном", "1")], false)?;
    x.element(
        "ФИО",
        &[("Фамилия", &t.signer_surname), ("Имя", &t.signer_name)],
        true,
    )?;
    x.close("Подписант")?;
    x.close("Документ")?;
    x.close("Файл")?;
    let utf8 = String::from_utf8(x.0.into_inner()).map_err(invalid)?;
    original(&t.file_id, encode(&utf8)?, Title::UpdSeller, validator)
}
pub(super) fn encode(text: &str) -> Result<Vec<u8>, ProblemDetails> {
    let (encoded, _, errors) = WINDOWS_1251.encode(text);
    if errors {
        return Err(invalid("XML contains characters outside Windows-1251"));
    }
    Ok(encoded.into_owned())
}
/// Assemble ordered title-specific document records inside the versioned exchange envelope.
pub fn exchange(
    doc: &PrimaryDocument,
    id: &str,
    title: Title,
    document: &str,
    validator: &dyn XsdValidator,
) -> Result<SourceXml, ProblemDetails> {
    if !title.matches(doc) {
        return Err(invalid("title is unavailable for this document"));
    }
    let (prefix, schema) = title.profile();
    let filename = basename(id, prefix)?;
    let version = match title {
        Title::UpdSeller | Title::UpdBuyer => "5.03",
        Title::UkdSeller | Title::UkdBuyer => "5.02",
        _ => "5.01",
    };
    let bytes = encode(&format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="{id}" ВерсФорм="{version}" ВерсПрог="AiFina">{document}</Файл>"#
    ))?;
    validate(validator, schema, &bytes)?;
    Ok(SourceXml { filename, bytes })
}
/// Validate existing signed title bytes without decoding or serializing them again.
pub(super) fn original(
    id: &str,
    bytes: Vec<u8>,
    title: Title,
    validator: &dyn XsdValidator,
) -> Result<SourceXml, ProblemDetails> {
    let (prefix, schema) = title.profile();
    let filename = basename(id, prefix)?;
    validate(validator, schema, &bytes)?;
    Ok(SourceXml { filename, bytes })
}
// Keep filename families and offline schema IDs paired with their wire titles.
macro_rules! title_profiles {
    ($( $title:ident => ($prefix:literal, $schema:expr) ),+ $(,)?) => {
        #[derive(Clone, Copy, Deserialize)]
        #[serde(rename_all = "snake_case")]
        /// Statutory exchange title and its offline schema.
        pub enum Title { $( #[doc = $prefix] $title ),+ }
        impl Title {
            fn profile(self) -> (&'static str, &'static str) {
                match self { $(Self::$title => ($prefix, $schema)),+ }
            }
        }
    };
}
title_profiles! {
    UpdSeller => ("ON_NSCHFDOPPR", SELLER_SCHEMA),
    UpdBuyer => ("ON_NSCHFDOPPOK", "ON_NSCHFDOPPOK_1_997_02_05_03_01"),
    UkdSeller => ("ON_NKORSCHFDOPPR", "ON_NKORSCHFDOPPR_1_996_03_05_02_01"),
    UkdBuyer => ("ON_NKORSCHFDOPPOK", "ON_NKORSCHFDOPPOK_1_996_04_05_02_01"),
    UkdLegacyBuyer => ("ON_NKORSCHFDOPPOK", "ON_NKORSCHFDOPPOK_1_996_04_05_01_03"),
    Invoice => ("ON_CHETOP", "ON_CHETOP_1_998_01_05_01_04"),
    Transport1 => ("ON_TRNACLGROT", "ON_TRNACLGROT_1_973_01_05_01_01_v1"),
    Transport2 => ("ON_TRNACLPPRIN", "ON_TRNACLPPRIN_1_973_02_05_01_01_v1"),
    Transport3 => ("ON_TRNACLGRPO", "ON_TRNACLGRPO_1_973_05_05_01_01_v1"),
    Transport4 => ("ON_TRNACLPVYN", "ON_TRNACLPVYN_1_973_06_05_01_01_v1"),
    Transport5 => ("ON_TRNPUDPER", "ON_TRNPUDPER_1_973_07_05_01_02"),
    Transport6 => ("ON_TRNPUDGO", "ON_TRNPUDGO_1_973_08_05_01_01"),
}
impl Title {
    /// Enforce source kind and the symmetrical legacy buyer-title window.
    pub(super) fn matches(self, doc: &PrimaryDocument) -> bool {
        match self {
            Self::UpdSeller | Self::UpdBuyer => doc.header.kind == PrimaryKind::Transfer,
            Self::UkdLegacyBuyer => {
                doc.header.kind == PrimaryKind::Adjustment
                    && doc.header.doc_signed_on.to_string().as_str() <= "2027-03-31"
            }
            Self::UkdSeller | Self::UkdBuyer => doc.header.kind == PrimaryKind::Adjustment,
            Self::Invoice => true,
            _ => doc.header.kind == PrimaryKind::Transport,
        }
    }
}
/// Keep the worker's read-only schema mount alive for the validation call.
pub(super) fn offline_validator()
-> Result<(SandboxedParserHost, Option<tempfile::TempDir>), ProblemDetails> {
    let worker = aifina_parser_sandbox::resolve_parser_worker_binary().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "parser worker unavailable",
        )
    })?;
    let (path, directory) = if let Some(installed) = std::env::var_os("AIFINA_PRIMARY_XSD_DIR") {
        (std::path::PathBuf::from(installed), None)
    } else {
        let temp = tempfile::tempdir().map_err(invalid)?;
        let bundle = std::io::Cursor::new(include_bytes!("../schemas/primary-titles.zip"));
        zip::ZipArchive::new(bundle)
            .map_err(invalid)?
            .extract(temp.path())
            .map_err(invalid)?;
        (temp.path().to_owned(), Some(temp))
    };
    let host = SandboxedParserHost::new(worker, Some(path.canonicalize().map_err(invalid)?));
    Ok((host, directory))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn primary_doc_advance_validates_inside_sandbox() -> Result<(), Box<dyn std::error::Error>> {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../crates/aifina-rs/crates/aifina-testkit/fixtures/primary_document/create.json"
        ))?;
        let (host, _schemas) = offline_validator()?;
        let xml = upd(
            &serde_json::from_value(fixture["document"].clone())?,
            &serde_json::from_value(fixture["renderData"]["sellerTitle"].clone())?,
            &host,
        )?;
        let (text, errors) = WINDOWS_1251.decode_without_bom_handling(&xml.bytes);
        assert!(!errors);
        assert!(text.contains(
            r#"<СопрДокФХЖ РеквНаимДок="АСЧФ" РеквНомерДок="А-7" РеквДатаДок="13.02.2026"/>"#
        ));
        Ok(())
    }
}
