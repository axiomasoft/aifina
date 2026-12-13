use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::*;
use crate::pdfa_compiler::{PdfaProfile, TypstTemplateBundle};
use crate::signature_guard::{DocKind, StampMode};
use crate::typst_world::REQUEST_DATA_VIRTUAL_PATH;

fn make_req(main_typ: &str, inputs_jcs: &[u8]) -> RenderTypstPdfaRequest {
    RenderTypstPdfaRequest {
        doc_id: "doc_01J000000000000000000001".to_owned(),
        revision: 1,
        doc_kind: DocKind::Act,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa2uArchival,
        template_bundle: TypstTemplateBundle {
            main_typ: main_typ.to_owned(),
            virtual_files: BTreeMap::new(),
            custom_fonts: None,
        },
        inputs_jcs: inputs_jcs.to_vec(),
        embedded_xml_win1251: None,
    }
}

#[test]
fn strict_pool_injects_only_request_json_and_blocks_sandbox_escapes() -> Result<(), RenderError> {
    let pool = TypstWorkerPool::new(TypstWorkerPoolConfig {
        max_workers: 2,
        hard_timeout: Duration::from_secs(5),
        max_quarantined_workers: 4,
        data_mode: DataInjectionMode::StrictJsonVirtualFile,
    })?;

    let payload = br#"{"amount_minor":"1250050","currency":"USD","doc_no":"INV-100"}"#;
    let strict_tpl = r#"
#set text(font: "Liberation Sans", size: 10pt)
#let req = json("/__data/request.json")
#assert(sys.inputs.len() == 0)
= Document #req.doc_no
Amount: #req.amount_minor #req.currency
"#;
    let first = pool.compile_pdfa(make_req(strict_tpl, payload))?;
    let second = pool.compile_pdfa(make_req(strict_tpl, payload))?;
    assert_eq!(first.blake3_hex, second.blake3_hex);
    assert_eq!(first.page_count, 1);

    // External packages, host FS, traversal, and overwriting /__data/request.json must fail closed.
    for evil in [
        r#"#import "@preview/example:0.1.0": *"#,
        r#"#read("/etc/passwd")"#,
        r#"#read("../../Cargo.toml")"#,
    ] {
        let err = pool.compile_pdfa(make_req(evil, payload));
        assert!(
            matches!(err, Err(RenderError::SandboxAccessDenied(_))),
            "expected SandboxAccessDenied for `{evil}`, got {err:?}"
        );
    }

    let mut spoof = make_req(strict_tpl, payload);
    spoof
        .template_bundle
        .virtual_files
        .insert(REQUEST_DATA_VIRTUAL_PATH.to_owned(), b"{}".to_vec());
    assert!(matches!(
        pool.compile_pdfa(spoof),
        Err(RenderError::SandboxAccessDenied(_))
    ));

    // Floating-point JSON numbers are rejected in strict mode.
    let float_err = pool.compile_pdfa(make_req(strict_tpl, br#"{"amount": 12.34}"#));
    assert!(matches!(float_err, Err(RenderError::InvalidJcsInput(_))));
    Ok(())
}

#[test]
fn hard_timeout_stops_infinite_loop_and_pool_recovers() -> Result<(), RenderError> {
    let pool = TypstWorkerPool::new(TypstWorkerPoolConfig {
        max_workers: 1,
        hard_timeout: Duration::from_secs(5),
        max_quarantined_workers: 4,
        data_mode: DataInjectionMode::StrictJsonVirtualFile,
    })?;

    // Nested layout/compute loop that runs far longer than the 25ms hard timeout.
    let slow_tpl = r#"
#let acc = 0
#for i in range(5000) {
  for j in range(5000) {
    acc = acc + 1
  }
}
#acc
"#;
    let started = Instant::now();
    let err = pool.compile_pdfa_with_timeout(
        make_req(slow_tpl, br#"{"ok":true}"#),
        Duration::from_millis(25),
    );
    let elapsed = started.elapsed();
    assert!(
        matches!(err, Err(RenderError::TypstTimeout { timeout_ms: 25 })),
        "expected TypstTimeout, got {err:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "hard timeout took too long: {elapsed:?}"
    );

    // A valid render immediately succeeds on a replacement worker slot.
    let ok_tpl = r#"
#set text(font: "Liberation Sans", size: 10pt)
#let req = json("/__data/request.json")
Recovered: #req.tag
"#;
    let artifact = pool.compile_pdfa(make_req(ok_tpl, br#"{"tag":"healthy"}"#))?;
    assert_eq!(artifact.page_count, 1);
    Ok(())
}
