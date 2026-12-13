//! Decoded limits independent of the worker IPC frame.
#![forbid(unsafe_code)]
#[path = "support/register.rs"]
mod register;
use aifina_ports::{SandboxQuota, tabular::AcquiringFormat};
use aifina_xml_xsd::{
    CalamineParseOptions, XmlXsdError, ZipGuardPolicy, acquiring_registry_parser::parse,
    inspect_zip_archive, parse_calamine_bytes,
};
use register::*;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn exact_decoded_cells_and_bytes() -> Test {
    for (bytes, cells) in [(134217727, 499999), (134217728, 500000)] {
        SandboxQuota::check_document_size(bytes, cells)?;
    }
    for (bytes, cells) in [(134217729, 1), (1, 500001)] {
        let e = SandboxQuota::check_document_size(bytes, cells)
            .err()
            .ok_or("accepted oversized document")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (413, "axioma.validation.invalid_payload")
        );
    }
    let opts = CalamineParseOptions {
        max_cells: 500000,
        ..Default::default()
    };
    // Exact rectangular spans with both heights below the independent row ceiling.
    let parsed = parse_calamine_bytes(&book(1, "", "40000", "A1:H62500")?, &opts)?;
    assert_eq!(parsed.total_cells, 14);
    let e = parse_calamine_bytes(&book(1, "", "40000", "A1:C166667")?, &opts)
        .err()
        .ok_or("accepted oversized cell span")?;
    assert!(
        matches!(e,XmlXsdError::ZipBombOrPathTraversal(ref s) if s.contains("500001 exceeds max_cells (500000)")),
        "{e}"
    );
    Ok(())
}

#[test]
fn cumulative_unpacked_bytes_at_production_limit() -> Test {
    let policy = ZipGuardPolicy::spreadsheet_strict();
    assert_eq!(
        (policy.max_unpacked_bytes, policy.max_compression_ratio),
        (134217728, 50)
    );
    for n in [134217727, 134217728, 134217729] {
        let bytes = padded(n)?;
        assert!(bytes.len() < 67108864);
        if n <= 134217728 {
            let summary = inspect_zip_archive(&bytes, &policy)?;
            assert_eq!(summary.total_unpacked_bytes, n);
            assert!(
                summary
                    .entries
                    .iter()
                    .all(|e| e.actual_unpacked_bytes < 50 * e.compressed_size)
            );
            let parsed = parse(
                AcquiringFormat::Xlsx,
                &bytes,
                &SandboxQuota::default_spreadsheet(),
            )?;
            assert_eq!(parsed.registry.slips[0].gross_amount.minor, 40000);
        } else {
            let e = inspect_zip_archive(&bytes, &policy)
                .err()
                .ok_or("accepted oversized archive")?;
            assert!(
                matches!(e,XmlXsdError::ZipBombOrPathTraversal(ref s) if s.contains("total unpacked limit of 134217728") && s.contains("134217729")),
                "{e}"
            );
        }
    }
    Ok(())
}

#[test]
fn ratio_fifty_is_inclusive() -> Test {
    let policy = ZipGuardPolicy::spreadsheet_strict();
    // With the pinned deflater the two members each occupy ten compressed bytes.
    for n in [500, 501] {
        let mut z = ZipWriter::new(Cursor::new(Vec::new()));
        z.start_file(
            "ratio",
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )?;
        z.write_all(&[0, 1])?;
        z.write_all(&vec![0; n - 2])?;
        let bytes = z.finish()?.into_inner();
        assert_eq!(
            zip::ZipArchive::new(Cursor::new(&bytes))?
                .by_index(0)?
                .compressed_size(),
            10
        );
        let result = inspect_zip_archive(&bytes, &policy);
        if n == 500 {
            assert_eq!(result?.total_unpacked_bytes, 500);
        } else {
            assert!(
                matches!(result,Err(XmlXsdError::ZipBombOrPathTraversal(ref s)) if s.contains("compression ratio 50:1"))
            );
        }
    }
    Ok(())
}
