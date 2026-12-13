//! Offline document inventory and original attachments for human signing.

use crate::engines::upd_503_ukd_502::{invalid, validate};
use aifina_core::{BusinessDate, ProblemDetails};
use aifina_ports::XsdValidator;
use aifina_render::art93_scan_normalizer::{MAX_VOLUME_BYTES, validate_filename};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Write},
};
use zip::{CompressionMethod, DateTime, ZipWriter, write::SimpleFileOptions};

/// Pack validator registry key for the document inventory.
pub const SCHEMA_ID: &str = "ON_DOCNPNO_5_03";

/// Inventory fields supplied by the statutory form renderer.
pub struct Inventory<'a> {
    /// Complete ON_DOCNPNO file identity without its extension.
    pub file_id: &'a str,
    /// Date on the inventory.
    pub date: BusinessDate,
    /// Statutory child elements of Документ from the pack form. The complete
    /// serialized document is checked against the registered XSD before use.
    pub document_elements: &'a str,
}

/// Detached signature as received, including its original filename.
#[derive(Clone, Copy)]
pub struct DetachedFile<'a> {
    /// Signature basename in the archive.
    pub filename: &'a str,
    /// Original detached CMS bytes.
    pub bytes: &'a [u8],
}

/// Original electronic document or independently readable scan volume.
pub struct Attachment<'a> {
    /// Basename listed by the inventory.
    pub filename: &'a str,
    /// Exact archived original bytes.
    pub original: &'a [u8],
    /// Original detached signature. Mandatory for electronic XML documents.
    pub detached_sig: Option<DetachedFile<'a>>,
}

impl Inventory<'_> {
    /// Encode the envelope exactly once, refusing unrepresentable characters.
    fn encode(&self, xsd: &dyn XsdValidator) -> Result<Vec<u8>, ProblemDetails> {
        let (_, bytes) = aifina_pack_ru_wasm::edo::on_docnpno_503_knd1184076::Inventory {
            file_id: self.file_id,
            date_iso: &self.date.to_string(),
            document_elements: self.document_elements,
        }
        .encode_cp1251()
        .map_err(|e| invalid(e.detail))?;
        validate(xsd, SCHEMA_ID, &bytes)?;
        Ok(bytes)
    }
}

/// Assemble a deterministic ZIP for the calling submission workflow. Prior
/// digests must come from the same organization and receiving tax authority.
pub fn build_container(
    inventory: &Inventory<'_>,
    attachments: &[Attachment<'_>],
    previously_submitted: &BTreeSet<[u8; 32]>,
    xsd: &dyn XsdValidator,
) -> Result<Vec<u8>, ProblemDetails> {
    build_container_with_limit(
        inventory,
        attachments,
        previously_submitted,
        xsd,
        MAX_PACKAGE_BYTES,
    )
}

/// Maximum transport size including both ZIP directories.
pub const MAX_PACKAGE_BYTES: u64 = 10 << 30;

/// Apply the receiving operator's tighter serialized limit, including ZIP overhead.
pub fn build_container_with_limit(
    inventory: &Inventory<'_>,
    attachments: &[Attachment<'_>],
    previously_submitted: &BTreeSet<[u8; 32]>,
    xsd: &dyn XsdValidator,
    limit: u64,
) -> Result<Vec<u8>, ProblemDetails> {
    let limit = limit.min(MAX_PACKAGE_BYTES);
    if attachments.is_empty() {
        return Err(invalid("empty document production"));
    }
    let filename = format!("{}.xml", inventory.file_id);
    validate_filename(&filename)?;
    let mut names = BTreeSet::from([filename.to_lowercase()]);
    let mut files = BTreeMap::new();
    let mut digests = BTreeSet::new();
    let mut remaining = limit;
    for file in attachments {
        let digest: [u8; 32] = Sha256::digest(file.original).into();
        if previously_submitted.contains(&digest) || !digests.insert(digest) {
            return Err(ProblemDetails::from_code(
                "aifina.archive.already_submitted",
                "duplicate artifact_sha256 under article 93(5)",
            )
            .with_status(409));
        }
        if file.original.is_empty() {
            return Err(invalid("missing original document"));
        }
        let is_scan = file.filename.to_ascii_lowercase().ends_with(".pdf")
            && file.original.starts_with(b"%PDF-");
        if is_scan && file.original.len() > MAX_VOLUME_BYTES {
            return Err(invalid("scan volume exceeds the transport limit"));
        }
        if file.detached_sig.is_none() && !is_scan {
            return Err(invalid("electronic original requires a detached signature"));
        }
        let mut add = |name: String, data| {
            let len = u64::try_from(<[u8]>::len(data)).map_err(invalid)?;
            remaining = remaining
                .checked_sub(len)
                .filter(|_| len <= 8 << 30)
                .ok_or_else(|| invalid("attachment exceeds transport limit"))?;
            validate_filename(&name)?;
            if !names.insert(name.to_lowercase()) {
                return Err(invalid("ambiguous archive filename"));
            }
            files.insert(name, data);
            Ok(())
        };
        add(file.filename.to_owned(), file.original)?;
        if let Some(sig) = file.detached_sig {
            let name = sig.filename.to_ascii_lowercase();
            if sig.bytes.is_empty() || !(name.ends_with(".sig") || name.ends_with(".sgn")) {
                return Err(invalid("invalid detached signature file"));
            }
            add(sig.filename.to_owned(), sig.bytes)?;
        }
    }
    let xml = inventory.encode(xsd)?;
    files.insert(filename, &xml);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default());
    for (name, bytes) in files {
        zip.start_file(name, options.large_file(bytes.len() >= u32::MAX as usize))
            .map_err(invalid)?;
        zip.write_all(bytes).map_err(invalid)?;
    }
    let package = zip.finish().map_err(invalid)?.into_inner();
    if u64::try_from(package.len()).map_err(invalid)? > limit {
        return Err(invalid("serialized package exceeds transport limit"));
    }
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{
        tax_demand_93nk_responder::response_deadlines, tks::demand_504_builder::DemandArticle,
    };
    use aifina_render::art93_scan_normalizer::{GrayPage, MAX_VOLUME_BYTES, split_volumes};
    use aifina_xml_xsd::Libxml2XsdValidator;
    use std::io::Read;
    use zip::ZipArchive;

    #[test]
    fn archive_core_smoke_art93_package_and_scan_split() -> Result<(), Box<dyn std::error::Error>> {
        let date = BusinessDate::parse("2026-03-05")?;
        let received = date.checked_add_days(1)?;
        let calendar = [6, 7, 10, 11, 12, 13, 16, 17, 18, 19, 20]
            .into_iter()
            .map(|d| BusinessDate::new(2026, 3, d))
            .collect::<Result<_, _>>()?;
        for (article, day) in [(DemandArticle::Art93, 20), (DemandArticle::Art93_1, 13)] {
            let deadlines = response_deadlines(date, received, article, &calendar)?;
            assert_eq!(
                deadlines.notification_due_on,
                BusinessDate::new(2026, 3, 7)?
            );
            assert_eq!(
                deadlines.demand.receipt_due_on,
                BusinessDate::new(2026, 3, 13)?
            );
            assert_eq!(
                deadlines.demand.answer_due_on,
                BusinessDate::new(2026, 3, day)?
            );
        }
        let source = vec![[255, 0, 0]; 64 * 64];
        let pages = [300, 600]
            .map(|dpi| GrayPage::from_rgb(64, 64, dpi, &source))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(pages[1].geometry(), (32, 32, 300));
        assert_eq!(pages[0].pixels(), vec![76; 4096]);
        assert_eq!(
            GrayPage::from_rgb(1, 1, 75, &[[255; 3]])?.geometry(),
            (2, 2, 150)
        );
        assert!(validate_filename(&"я".repeat(100)).is_ok());
        assert!(validate_filename(&"я".repeat(101)).is_err());
        assert!(validate_filename("../one.xml").is_err());
        let single = split_volumes(&pages[..1], MAX_VOLUME_BYTES)?;
        let cap = single[0].bytes.len();
        let volumes = split_volumes(&pages, cap)?;
        assert_eq!(
            volumes.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
            ["vol_001", "vol_002"]
        );
        assert!(split_volumes(&pages[..1], cap - 1).is_err());
        assert!(split_volumes(&pages, MAX_VOLUME_BYTES + 1).is_err());
        for v in &volumes {
            assert!(v.bytes.starts_with(b"%PDF-") && v.bytes.len() <= cap);
            assert_eq!(v.sha256, <[u8; 32]>::from(Sha256::digest(&v.bytes)));
        }

        // Test the pinned schema dispatch and encoded envelope with a small
        // structural schema. The deployed pack supplies the full inventory XSD.
        let mut xsd = Libxml2XsdValidator::new();
        xsd.register_schema(SCHEMA_ID,r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="Файл"><xs:complexType><xs:sequence><xs:element name="Документ"><xs:complexType>
          <xs:sequence><xs:element name="Опись" type="xs:string"/></xs:sequence>
          <xs:attribute name="КНД" use="required" fixed="1184002"/><xs:attribute name="ДатаДок" use="required"/>
          </xs:complexType></xs:element></xs:sequence><xs:attribute name="ИдФайл" use="required"/>
          <xs:attribute name="ВерсПрог"/><xs:attribute name="ВерсФорм" use="required" fixed="5.03"/>
          </xs:complexType></xs:element></xs:schema>"#.as_bytes().to_vec());
        let mut inventory = Inventory {
            file_id: "ON_DOCNPNO_123",
            date,
            document_elements: "<Опись>акт.xml vol_001.pdf vol_002.pdf</Опись>",
        };
        let original = b"<?xml version='1.0'?>\r\n<doc/>\r\n";
        let sig = &[0x30, 0x04, 0, 255];
        let attachments = [
            Attachment {
                filename: "акт.xml",
                original,
                detached_sig: Some(DetachedFile {
                    filename: "акт.sig",
                    bytes: sig,
                }),
            },
            Attachment {
                filename: "vol_001.pdf",
                original: &volumes[0].bytes,
                detached_sig: None,
            },
            Attachment {
                filename: "vol_002.pdf",
                original: &volumes[1].bytes,
                detached_sig: None,
            },
        ];
        let prior = BTreeSet::new();
        let bytes = build_container(&inventory, &attachments, &prior, &xsd)?;
        let mut archive = ZipArchive::new(Cursor::new(bytes))?;
        let mut read = |name| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let mut out = Vec::new();
            archive.by_name(name)?.read_to_end(&mut out)?;
            Ok(out)
        };
        let form = read("ON_DOCNPNO_123.xml")?;
        assert!(std::str::from_utf8(&form).is_err());
        let (text, _, errors) = encoding_rs::WINDOWS_1251.decode(&form);
        assert!(
            !errors
                && text.contains(r#"encoding="windows-1251""#)
                && text.contains(inventory.document_elements)
        );
        assert_eq!(read("акт.xml")?, original);
        assert_eq!(read("акт.sig")?, sig);
        assert_eq!(read("vol_002.pdf")?, volumes[1].bytes);
        let prior = BTreeSet::from([Sha256::digest(original).into()]);
        assert_eq!(
            build_container(&inventory, &attachments, &prior, &xsd)
                .expect_err("already submitted")
                .status,
            409
        );
        inventory.document_elements = "<Неверно/>";
        assert!(build_container(&inventory, &attachments, &BTreeSet::new(), &xsd).is_err());
        Ok(())
    }
}
