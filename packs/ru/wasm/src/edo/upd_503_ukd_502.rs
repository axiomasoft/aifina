//! Pure formal XML emitter for UPD v5.03, UKD v5.02, and transport exchange titles.

#![forbid(unsafe_code)]

use super::{
    basename_for_prefix, encode_cp1251, format_dd_mm_yyyy, format_minor_2, push_close, push_elem,
};
use crate::escape_xml;
use crate::math::PackErr;
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

/// Offline XSD schema identifier for UPD seller title v5.03.
pub const SELLER_SCHEMA: &str = "ON_NSCHFDOPPR_1_997_01_05_03_05";

/// Original external file identity and CP1251 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceXml {
    /// Safe archive basename (`<id>.xml`).
    pub filename: String,
    /// Original CP1251 bytes, including the encoding declaration.
    pub bytes: Vec<u8>,
}

/// Corporate participant in a seller title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Party {
    /// Organization name.
    pub name: String,
    /// Taxpayer INN.
    pub inn: String,
}

/// Payment document reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentRef {
    /// Payment order number.
    pub number: String,
    /// Payment date (`YYYY-MM-DD`).
    pub date_iso: String,
}

/// Advance invoice link on line 5b.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvanceLink {
    /// Advance invoice number.
    pub invoice_number: String,
    /// Advance invoice date (`YYYY-MM-DD`).
    pub invoice_date_iso: String,
}

/// Single UPD line item with exact minor-unit totals and rational VAT rate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdLine {
    /// Rational VAT numerator.
    pub vat_num: i64,
    /// Rational VAT denominator (`> 0`).
    pub vat_den: i64,
    /// Net amount in RUB minor units.
    pub net_minor: i64,
    /// Gross amount in RUB minor units.
    pub gross_minor: i64,
    /// VAT amount in RUB minor units.
    pub vat_minor: i64,
    /// Traceability KIZ/SGTIN codes for agent transfer titles.
    pub trace_codes: Vec<String>,
}

/// Document kind for primary exchange titles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryKind {
    /// Goods/services transfer (`СЧФДОП` / `ДОП`).
    Transfer,
    /// Correction / adjustment (`КСЧФДИС`).
    Adjustment,
    /// Transport consignment note.
    Transport,
}

/// Normalized primary document header and lines for UPD emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdDocument {
    /// Document kind (must be `Transfer` for `emit_upd_seller`).
    pub kind: PrimaryKind,
    /// Minor-unit exponent (must be `2`).
    pub minor_exponent: u8,
    /// ISO 4217 currency code (must be `"RUB"`).
    pub currency: String,
    /// Document signing date (`YYYY-MM-DD`).
    pub doc_signed_on: String,
    /// Header net total minor units.
    pub total_net_minor: i64,
    /// Header gross total minor units.
    pub total_gross_minor: i64,
    /// Header VAT total minor units.
    pub total_vat_minor: i64,
    /// Ordered line items.
    pub lines: Vec<UpdLine>,
    /// Linked advance invoices.
    pub advance_invoices: Vec<AdvanceLink>,
}

/// Supplemental seller-title metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SellerTitle {
    /// Government contract identifier (IGK).
    pub igk: Option<String>,
    /// `ON_NSCHFDOPPR_...` file identity.
    pub file_id: String,
    /// Invoice/transfer number.
    pub number: String,
    /// Time string `HH.MM.SS`.
    pub time: String,
    /// Seller party.
    pub seller: Party,
    /// Buyer party.
    pub buyer: Party,
    /// Signer surname.
    pub signer_surname: String,
    /// Signer given name.
    pub signer_name: String,
    /// `ДОП` transfer-only flag.
    pub transfer_only: bool,
    /// Agent transfer flag (requires `transfer_only` and zero VAT).
    pub agent_transfer: bool,
    /// Optional payment document reference.
    pub payment: Option<PaymentRef>,
}

/// Statutory exchange title and its offline schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Title {
    /// UPD seller title (`ON_NSCHFDOPPR`, 5.03).
    UpdSeller,
    /// UPD buyer title (`ON_NSCHFDOPPOK`, 5.03).
    UpdBuyer,
    /// UKD seller title (`ON_NKORSCHFDOPPR`, 5.02).
    UkdSeller,
    /// UKD buyer title (`ON_NKORSCHFDOPPOK`, 5.02).
    UkdBuyer,
    /// Legacy UKD buyer title (`ON_NKORSCHFDOPPOK`, 5.01).
    UkdLegacyBuyer,
    /// Invoice (`ON_CHETOP`, 5.01).
    Invoice,
    /// Transport title 1 (`ON_TRNACLGROT`).
    Transport1,
    /// Transport title 2 (`ON_TRNACLPPRIN`).
    Transport2,
    /// Transport title 3 (`ON_TRNACLGRPO`).
    Transport3,
    /// Transport title 4 (`ON_TRNACLPVYN`).
    Transport4,
    /// Transport title 5 (`ON_TRNPUDPER`).
    Transport5,
    /// Transport title 6 (`ON_TRNPUDGO`).
    Transport6,
}

impl Title {
    /// Filename prefix and offline XSD schema ID.
    #[must_use]
    pub const fn profile(self) -> (&'static str, &'static str) {
        match self {
            Self::UpdSeller => ("ON_NSCHFDOPPR", SELLER_SCHEMA),
            Self::UpdBuyer => ("ON_NSCHFDOPPOK", "ON_NSCHFDOPPOK_1_997_02_05_03_01"),
            Self::UkdSeller => ("ON_NKORSCHFDOPPR", "ON_NKORSCHFDOPPR_1_996_03_05_02_01"),
            Self::UkdBuyer => ("ON_NKORSCHFDOPPOK", "ON_NKORSCHFDOPPOK_1_996_04_05_02_01"),
            Self::UkdLegacyBuyer => ("ON_NKORSCHFDOPPOK", "ON_NKORSCHFDOPPOK_1_996_04_05_01_03"),
            Self::Invoice => ("ON_CHETOP", "ON_CHETOP_1_998_01_05_01_04"),
            Self::Transport1 => ("ON_TRNACLGROT", "ON_TRNACLGROT_1_973_01_05_01_01_v1"),
            Self::Transport2 => ("ON_TRNACLPPRIN", "ON_TRNACLPPRIN_1_973_02_05_01_01_v1"),
            Self::Transport3 => ("ON_TRNACLGRPO", "ON_TRNACLGRPO_1_973_05_05_01_01_v1"),
            Self::Transport4 => ("ON_TRNACLPVYN", "ON_TRNACLPVYN_1_973_06_05_01_01_v1"),
            Self::Transport5 => ("ON_TRNPUDPER", "ON_TRNPUDPER_1_973_07_05_01_02"),
            Self::Transport6 => ("ON_TRNPUDGO", "ON_TRNPUDGO_1_973_08_05_01_01"),
        }
    }

    /// Format version for the outer `Файл/@ВерсФорм` attribute.
    #[must_use]
    pub const fn format_version(self) -> &'static str {
        match self {
            Self::UpdSeller | Self::UpdBuyer => "5.03",
            Self::UkdSeller | Self::UkdBuyer => "5.02",
            _ => "5.01",
        }
    }

    /// Enforce source kind and the symmetrical legacy buyer-title window.
    #[must_use]
    pub fn matches(self, kind: PrimaryKind, doc_signed_on: &str) -> bool {
        match self {
            Self::UpdSeller | Self::UpdBuyer => kind == PrimaryKind::Transfer,
            Self::UkdLegacyBuyer => {
                kind == PrimaryKind::Adjustment && doc_signed_on <= "2027-03-31"
            }
            Self::UkdSeller | Self::UkdBuyer => kind == PrimaryKind::Adjustment,
            Self::Invoice => true,
            _ => kind == PrimaryKind::Transport,
        }
    }
}

fn push_party(xml: &mut String, tag: &str, p: &Party) {
    push_elem(xml, tag, &[], false);
    push_elem(xml, "ИдСв", &[], false);
    push_elem(
        xml,
        "СвЮЛУч",
        &[("НаимОрг", &p.name), ("ИННЮЛ", &p.inn)],
        true,
    );
    push_close(xml, "ИдСв");
    push_close(xml, tag);
}

fn push_vat(xml: &mut String, tag: &str, amount: &str) {
    push_elem(xml, tag, &[], false);
    push_elem(xml, "СумНал", &[], false);
    xml.push_str(&escape_xml(amount));
    push_close(xml, "СумНал");
    push_close(xml, tag);
}

/// Generate one seller UPD v5.03 in Windows-1251 with payment evidence and line 5b references.
pub fn emit_upd_seller(doc: &UpdDocument, t: &SellerTitle) -> Result<SourceXml, PackErr> {
    if doc.kind != PrimaryKind::Transfer || doc.minor_exponent != 2 || doc.currency != "RUB" {
        return Err(PackErr::invalid(
            "UPD seller title requires a ruble transfer document",
        ));
    }
    let filename = basename_for_prefix(&t.file_id, Title::UpdSeller.profile().0)?;
    let issued = format_dd_mm_yyyy(&doc.doc_signed_on)?;
    let mut xml = String::from(r#"<?xml version="1.0" encoding="windows-1251"?>"#);
    push_elem(
        &mut xml,
        "Файл",
        &[
            ("ИдФайл", &t.file_id),
            ("ВерсФорм", "5.03"),
            ("ВерсПрог", "AiFina"),
        ],
        false,
    );
    let func = if t.transfer_only {
        "ДОП"
    } else {
        "СЧФДОП"
    };
    push_elem(
        &mut xml,
        "Документ",
        &[
            ("КНД", "1115131"),
            ("Функция", func),
            ("ДатаИнфПр", &issued),
            ("ВремИнфПр", &t.time),
        ],
        false,
    );
    push_elem(
        &mut xml,
        "СвСчФакт",
        &[("НомерДок", &t.number), ("ДатаДок", &issued)],
        false,
    );
    push_party(&mut xml, "СвПрод", &t.seller);
    if let Some(p) = &t.payment {
        let p_date = format_dd_mm_yyyy(&p.date_iso)?;
        push_elem(
            &mut xml,
            "СвПРД",
            &[("НомерПРД", &p.number), ("ДатаПРД", &p_date)],
            true,
        );
    }
    push_party(&mut xml, "СвПокуп", &t.buyer);
    push_elem(
        &mut xml,
        "ДенИзм",
        &[("КодОКВ", "643"), ("НаимОКВ", "Российский рубль")],
        true,
    );
    if t.agent_transfer {
        if !t.transfer_only {
            return Err(PackErr::invalid(
                "agent transfer requires transfer-only title",
            ));
        }
        push_elem(&mut xml, "ДопСвФХЖ1", &[("СпОбстФДОП", "00005")], true);
    } else if !t.transfer_only && (!doc.advance_invoices.is_empty() || t.igk.is_some()) {
        if let Some(igk) = t.igk.as_deref() {
            push_elem(&mut xml, "ДопСвФХЖ1", &[("ИдГосКон", igk)], false);
        } else {
            push_elem(&mut xml, "ДопСвФХЖ1", &[], false);
        }
        for a in &doc.advance_invoices {
            let a_date = format_dd_mm_yyyy(&a.invoice_date_iso)?;
            push_elem(
                &mut xml,
                "СопрДокФХЖ",
                &[
                    ("РеквНаимДок", "АСЧФ"),
                    ("РеквНомерДок", &a.invoice_number),
                    ("РеквДатаДок", &a_date),
                ],
                true,
            );
        }
        push_close(&mut xml, "ДопСвФХЖ1");
    }
    push_close(&mut xml, "СвСчФакт");
    push_elem(&mut xml, "ТаблСчФакт", &[], false);
    for (i, l) in doc.lines.iter().enumerate() {
        let rate = if t.agent_transfer {
            "без НДС".to_string()
        } else if l.vat_den == 100 {
            format!("{}%", l.vat_num)
        } else if l.vat_num.checked_add(100) == Some(l.vat_den) {
            format!("{}/{}", l.vat_num, l.vat_den)
        } else {
            return Err(PackErr::invalid("unsupported UPD VAT fraction"));
        };
        let row_num = (i + 1).to_string();
        let net_s = format_minor_2(l.net_minor);
        let gross_s = format_minor_2(l.gross_minor);
        push_elem(
            &mut xml,
            "СведТов",
            &[
                ("НомСтр", &row_num),
                ("НалСт", &rate),
                ("СтТовБезНДС", &net_s),
                ("СтТовУчНал", &gross_s),
            ],
            false,
        );
        if t.agent_transfer {
            push_elem(&mut xml, "ДопСведТов", &[], false);
            push_elem(&mut xml, "НомСредИдентТов", &[], false);
            for code in &l.trace_codes {
                xml.push_str("<КИЗ>");
                xml.push_str(&escape_xml(code));
                xml.push_str("</КИЗ>");
            }
            push_close(&mut xml, "НомСредИдентТов");
            push_close(&mut xml, "ДопСведТов");
        }
        push_vat(&mut xml, "СумНал", &format_minor_2(l.vat_minor));
        push_close(&mut xml, "СведТов");
    }
    let tot_net = format_minor_2(doc.total_net_minor);
    let tot_gross = format_minor_2(doc.total_gross_minor);
    push_elem(
        &mut xml,
        "ВсегоОпл",
        &[
            ("СтТовБезНДСВсего", &tot_net),
            ("СтТовУчНалВсего", &tot_gross),
        ],
        false,
    );
    push_vat(
        &mut xml,
        "СумНалВсего",
        &format_minor_2(doc.total_vat_minor),
    );
    push_close(&mut xml, "ВсегоОпл");
    push_close(&mut xml, "ТаблСчФакт");
    push_elem(&mut xml, "Подписант", &[("СпосПодтПолном", "1")], false);
    push_elem(
        &mut xml,
        "ФИО",
        &[("Фамилия", &t.signer_surname), ("Имя", &t.signer_name)],
        true,
    );
    push_close(&mut xml, "Подписант");
    push_close(&mut xml, "Документ");
    push_close(&mut xml, "Файл");
    Ok(SourceXml {
        filename,
        bytes: encode_cp1251(&xml)?,
    })
}

/// Assemble ordered title-specific document records inside the versioned exchange envelope.
pub fn emit_exchange(
    kind: PrimaryKind,
    doc_signed_on: &str,
    id: &str,
    title: Title,
    document_xml: &str,
) -> Result<SourceXml, PackErr> {
    if !title.matches(kind, doc_signed_on) {
        return Err(PackErr::invalid("title is unavailable for this document"));
    }
    let (prefix, _schema) = title.profile();
    let filename = basename_for_prefix(id, prefix)?;
    let version = title.format_version();
    let bytes = encode_cp1251(&format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="{id}" ВерсФорм="{version}" ВерсПрог="AiFina">{document_xml}</Файл>"#
    ))?;
    Ok(SourceXml { filename, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_ports::XsdValidator;
    use aifina_xml_xsd::Libxml2XsdValidator;
    use std::io::Read;

    #[test]
    fn upd_503_seller_xml_validates_against_bundled_xsd() {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(include_bytes!(
            "../../../atcp/schemas/primary-titles.zip"
        )))
        .expect("open primary-titles.zip");
        let mut validator = Libxml2XsdValidator::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).expect("zip entry");
            let name = file.name().expect("zip entry name").to_string();
            if let Some(stem) = name.strip_suffix(".xsd") {
                let mut xsd = Vec::new();
                file.read_to_end(&mut xsd).expect("read xsd");
                validator.register_schema(stem, xsd);
            }
        }
        let doc = UpdDocument {
            kind: PrimaryKind::Transfer,
            minor_exponent: 2,
            currency: "RUB".into(),
            doc_signed_on: "2026-12-08".into(),
            total_net_minor: 10_000,
            total_gross_minor: 12_200,
            total_vat_minor: 2_200,
            lines: vec![UpdLine {
                vat_num: 22,
                vat_den: 100,
                net_minor: 10_000,
                gross_minor: 12_200,
                vat_minor: 2_200,
                trace_codes: Vec::new(),
            }],
            advance_invoices: vec![AdvanceLink {
                invoice_number: "AV-1".into(),
                invoice_date_iso: "2026-11-30".into(),
            }],
        };
        let title = SellerTitle {
            igk: None,
            file_id: "ON_NSCHFDOPPR_7707083893_7708004723_20261208_001".into(),
            number: "UPD-42".into(),
            time: "12.00.00".into(),
            seller: Party {
                name: "ООО Поставщик".into(),
                inn: "7707083893".into(),
            },
            buyer: Party {
                name: "ООО Покупатель".into(),
                inn: "7708004723".into(),
            },
            signer_surname: "Иванов".into(),
            signer_name: "Иван".into(),
            transfer_only: false,
            agent_transfer: false,
            payment: Some(PaymentRef {
                number: "101".into(),
                date_iso: "2026-12-01".into(),
            }),
        };
        let out = emit_upd_seller(&doc, &title).expect("emit UPD 5.03");
        assert_eq!(
            out.filename,
            "ON_NSCHFDOPPR_7707083893_7708004723_20261208_001.xml"
        );
        let report = validator
            .validate(&out.bytes, SELLER_SCHEMA)
            .expect("XSD validate");
        assert!(
            report.valid,
            "UPD 5.03 XSD violations: {:?}",
            report.violations
        );
    }
}
