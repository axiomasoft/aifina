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

#[cfg(not(feature = "legacy-typst-world"))]
#[test]
fn h10_two_page_cyrillic_matches_legacy_world_and_cancels_queued_task() -> Result<(), RenderError> {
    let two_page_tpl = r#"
#set page(paper: "a4", margin: 18mm)
#set text(font: "Liberation Sans", size: 10pt, lang: "ru")
#let req = json("/__data/request.json")
= Акт выполненных работ № #req.doc_no
Поставщик: ООО «Пример» — Строка с длинным переносом текста для проверки разбиения строк и кириллических шрифтов Liberation Sans.
#table(
  columns: (1fr, auto),
  [Позиция 1: Услуги по настройке учёта], [#req.line1_rub],
  [Итого к оплате], [#req.total_rub],
)
#pagebreak()
== Страница 2 — Продолжение акта № #req.doc_no
Основание: договор поставки, итоговая сумма прописью и реквизиты сторон сохранены на второй странице.
Контрольная сумма: #req.total_rub
"#;
    let prev_tpl = r#"
#set page(paper: "a4", margin: 18mm)
#set text(font: "Liberation Serif", size: 10pt, lang: "ru")
#let req = json("/__data/request.json")
= Предыдущий шаблон № #req.doc_no
Итого: #req.total_rub
"#;
    let payload = br#"{"doc_no":"ACT-42","line1_rub":"100,00 RUB","total_rub":"100,00 RUB"}"#;
    let det_date = typst::foundations::Datetime::from_ymd(2026, 12, 25)
        .ok_or_else(|| RenderError::TypstCompileFailed("invalid deterministic date".to_owned()))?;

    // Compare compiled 2-page Cyrillic PagedDocument directly between SDK and legacy worlds.
    let sdk_doc = crate::pdfa_compiler::compile_world_sdk(
        two_page_tpl,
        &BTreeMap::new(),
        payload,
        None,
        det_date,
        DataInjectionMode::StrictJsonVirtualFile,
    )?;
    let leg_doc = crate::pdfa_compiler::compile_world_legacy(
        two_page_tpl,
        &BTreeMap::new(),
        payload,
        None,
        det_date,
        DataInjectionMode::StrictJsonVirtualFile,
    )?;
    assert_eq!(sdk_doc.pages().len(), 2);
    assert_eq!(sdk_doc.pages().len(), leg_doc.pages().len());

    let pool = TypstWorkerPool::new(TypstWorkerPoolConfig {
        max_workers: 1,
        hard_timeout: Duration::from_secs(5),
        max_quarantined_workers: 4,
        data_mode: DataInjectionMode::StrictJsonVirtualFile,
    })?;
    let sdk_artifact = pool.compile_pdfa(make_req(two_page_tpl, payload))?;
    assert_eq!(sdk_artifact.page_count, 2);

    // Inspect PDF structure and embedded fonts with lopdf.
    let parsed_pdf = lopdf::Document::load_mem(&sdk_artifact.pdf_bytes)
        .map_err(|e| RenderError::PdfaConformanceFailed(format!("lopdf load failed: {e}")))?;
    assert_eq!(parsed_pdf.get_pages().len(), 2);
    let pdf_raw = String::from_utf8_lossy(&sdk_artifact.pdf_bytes);
    assert!(
        pdf_raw.contains("LiberationSans") || pdf_raw.contains("Liberation Sans"),
        "expected Liberation Sans font metadata in PDF"
    );

    // Compare deterministic PDF output of SDK world vs legacy world.
    let pdf_opts = typst_pdf::PdfOptions {
        timestamp: Some(typst_pdf::Timestamp::new_utc(det_date)),
        ..typst_pdf::PdfOptions::default()
    };
    let sdk_pdf = typst_pdf::pdf(&sdk_doc, &pdf_opts)
        .map_err(|e| RenderError::PdfaConformanceFailed(format!("sdk pdf export: {e:?}")))?;
    let leg_pdf = typst_pdf::pdf(&leg_doc, &pdf_opts)
        .map_err(|e| RenderError::PdfaConformanceFailed(format!("legacy pdf export: {e:?}")))?;
    assert_eq!(
        blake3::hash(&sdk_pdf).to_hex().as_str(),
        blake3::hash(&leg_pdf).to_hex().as_str(),
        "SDK and legacy TypstWorld must produce identical 2-page Cyrillic PDF bytes"
    );

    // Queue a slow task on worker 1, cancel/time out queued task 2, then run task 3 once.
    let slow_tpl = r#"
#let acc = 0
#for i in range(4000) {
  for j in range(4000) {
    acc = acc + 1
  }
}
#acc
"#;
    let pool_shared = std::sync::Arc::new(pool);
    let p1 = std::sync::Arc::clone(&pool_shared);
    let t1 = std::thread::spawn(move || {
        p1.compile_pdfa_with_timeout(make_req(slow_tpl, payload), Duration::from_millis(200))
    });
    // Wait until task 1 actually occupies the single worker slot.
    let wait_start = Instant::now();
    while pool_shared.stats().active_workers == 0 && wait_start.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let queued_err = pool_shared
        .compile_pdfa_with_timeout(make_req(two_page_tpl, payload), Duration::from_millis(20));
    assert!(
        matches!(
            queued_err,
            Err(RenderError::TypstTimeout { timeout_ms: 20 })
        ),
        "expected queued second task to fail with TypstTimeout(20), got {queued_err:?}"
    );
    let t1_res = t1
        .join()
        .map_err(|_| RenderError::TypstCompileFailed("t1 panicked".to_owned()))?;
    assert!(
        matches!(t1_res, Err(RenderError::TypstTimeout { timeout_ms: 200 })),
        "expected task 1 timeout, got {t1_res:?}"
    );

    // Re-open the previous template once after cancellation and verify determinism + zero active leaks.
    let prev_first = pool_shared.compile_pdfa(make_req(prev_tpl, payload))?;
    let prev_second = pool_shared.compile_pdfa(make_req(prev_tpl, payload))?;
    assert_eq!(prev_first.page_count, 1);
    assert_eq!(prev_first.blake3_hex, prev_second.blake3_hex);
    assert_eq!(pool_shared.stats().active_workers, 0);
    Ok(())
}
