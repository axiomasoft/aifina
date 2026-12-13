//! Seven-column provider register and bounded ZIP fixtures.
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
pub(super) type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const HEADER: &str =
    "settlement_date,slip_id,network_id,gross_minor,fee_minor,currency,is_sbp";
pub(super) const ROW: &str = "2026-04-13,S1,0001,40000,1000,RUB,true";

pub(super) fn book(sheets: usize, omit: &str, gross: &str, dimension: &str) -> Test<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opt = SimpleFileOptions::default();
    let mut workbook = String::from("<workbook><sheets>");
    for n in 1..=sheets {
        workbook.push_str(&format!(r#"<sheet name="Register{n}" sheetId="{n}"/>"#));
        zip.start_file(format!("xl/worksheets/sheet{n}.xml"), opt)?;
        write!(
            zip,
            r#"<worksheet><dimension ref="{dimension}"/><sheetData>"#
        )?;
        for (i, row) in [(1, HEADER), (2, ROW)] {
            write!(zip, r#"<row r="{i}">"#)?;
            for (col, value) in ('A'..='G').zip(row.split(',')) {
                let pos = format!("{col}{i}");
                if pos == omit {
                    continue;
                }
                if pos == "D2" {
                    write!(zip, r#"<c r="D2"><v>{gross}</v></c>"#)?;
                } else {
                    write!(
                        zip,
                        r#"<c r="{pos}" t="inlineStr"><is><t>{value}</t></is></c>"#
                    )?;
                }
            }
            write!(zip, "</row>")?;
        }
        write!(zip, "</sheetData></worksheet>")?;
    }
    zip.start_file("xl/workbook.xml", opt)?;
    write!(zip, "{workbook}</sheets></workbook>")?;
    Ok(zip.finish()?.into_inner())
}

// Copy one compressed MiB, keeping every entry comfortably below 50:1.
// The last member brings the measured unpacked size to exactly the requested total.
pub(super) fn padded(total: u64) -> Test<Vec<u8>> {
    let bytes = book(1, "", "40000", "A1:G2")?;
    let mut archive = zip::ZipArchive::new(Cursor::new(&bytes))?;
    let mut remaining = total;
    for i in 0..archive.len() {
        remaining -= archive.by_index(i)?.size();
    }
    let mut zip = ZipWriter::new_append(Cursor::new(bytes))?;
    let mut block = Vec::new();
    for i in 0..32768 {
        write!(block, "{i:032}")?;
    }
    let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("padding", opt)?;
    zip.write_all(&block)?;
    let len = u64::try_from(block.len())?;
    for n in 1..remaining / len {
        zip.deep_copy_file("padding", &format!("copy{n}"))?;
    }
    zip.start_file("tail", opt)?;
    zip.write_all(&block[..usize::try_from(remaining % len)?])?;
    Ok(zip.finish()?.into_inner())
}
