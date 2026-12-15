use super::*;
use aifina_core::{
    CurrencyCode, DocumentId, ExtensionId, OrgId, WireMoney, canonicalize_jcs_bytes,
};
use aifina_docs::posting_sandbox::{PostingEvent, PostingSandbox};
use aifina_render::{
    pdfa_compiler::*,
    signature_guard::{DocKind, StampMode},
};
use std::{path::PathBuf, sync::atomic::AtomicU8};

#[test]
fn optional_slots_and_print_form() -> Test {
    for (available, visible) in [
        (vec![], vec![]),
        (
            vec!["ent:reserve@2.0", "ent:project@1.0"],
            vec!["ent:project@1.0"],
        ),
        (
            vec!["ent:project@1.0", "ent:reserve@1.0", "ent:contract@1.0"],
            vec!["ent:project@1.0", "ent:reserve@1.0"],
        ),
    ] {
        assert_eq!(
            aifina_config_payroll::optional_capabilities(&available).collect::<Vec<_>>(),
            visible
        );
        assert_eq!(
            aifina_config_trade::optional_capabilities(&available).collect::<Vec<_>>(),
            visible
        );
    }
    let pdf = compile_pdfa_strict(&RenderTypstPdfaRequest {
        doc_id: "ord_01J00000000000000000000001".into(),
        revision: 1,
        doc_kind: DocKind::InvoiceToPay,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa2uArchival,
        template_bundle: TypstTemplateBundle {
            main_typ: Package::ORDER_TEMPLATE.into(),
            virtual_files: Default::default(),
            custom_fonts: None,
        },
        inputs_jcs: canonicalize_jcs_bytes(&order(1, 1, "900719925474099300000", false, 0))?,
        embedded_xml_win1251: None,
    })?;
    assert_eq!(pdf.page_count, 1);
    assert_eq!(&pdf.pdf_bytes[..5], b"%PDF-");
    Ok(())
}

pub(super) fn release_component() -> Test<Vec<u8>> {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    Ok(std::fs::read(
        target.join("wasm32-wasip2/release/enterprise_invoice.wasm"),
    )?)
}

#[test]
fn linked_invoice_component() -> Test {
    let component = release_component()?;
    let host = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    let package = Package::compile(&host, &component, "2026-12-01T00:00:00Z")?;
    assert_eq!(
        package.bundle.pro_code_hook_worlds(),
        ["aifina:docs/doc-posting-hook@1.0.0"]
    );
    let mut event = PostingEvent {
        extension: &ExtensionId::generate(),
        org: &OrgId::generate(),
        document: &DocumentId::parse(DOC)?,
        total: WireMoney::new(9_007_199_254_740_993, CurrencyCode::parse("USD")?),
        kill_state: Arc::new(AtomicU8::new(0)),
    };
    let snapshot = aifina_core::canonicalize_jcs_string(
        &json!({"links":{"ent_project":{"targetId":PROJECT,"ext":{}}}}),
    )?;
    let hook = PostingSandbox::prepare_checked(&host, &component, snapshot)?;
    hook.before_post(&event).map_err(|e| e.problem())?;
    assert_eq!(
        hook.on_post(&event).map_err(|e| e.problem())?.lines.len(),
        0
    );
    event.total = WireMoney::new(-1, CurrencyCode::parse("USD")?);
    error(
        hook.before_post(&event).unwrap_err().problem(),
        422,
        "posting-error",
    );
    let ordinary = PostingSandbox::prepare_checked(&host, &component, "{}".into())?;
    ordinary.before_post(&event).map_err(|e| e.problem())?;
    Ok(())
}
