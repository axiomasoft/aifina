//! Production [`aifina_ports::DocumentRenderPort`] adapter backed by `Typst 0.15.1`
//! (`compile_pdfa` -> `PDF/A-2u` / `PDF/A-3u`) and `rust_xlsxwriter` (`constant_memory`).

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use aifina_ports::{
    BoxFuture, DocumentRenderPort, StatutoryFormTemplate, StatutoryPdfArtifact,
    StatutoryPdfRenderRequest, TabularExportSpec,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::pdfa_compiler::{
    EmbeddedXmlAttachment, PdfaProfile, RenderTypstPdfaRequest, TypstTemplateBundle, compile_pdfa,
};
use crate::signature_guard::{DocKind, StampMode};
use crate::xlsx_writer::{XlsxCell, write_xlsx_constant_memory};

const RKN179_ACT_TYPST_TEMPLATE: &str = r##"
#set page(paper: "a4", margin: 18mm)
#set text(font: "Liberation Sans", size: 9.5pt, lang: "ru")

#let data = json(bytes(sys.inputs.at("payload_json", default: "{}")))
#let op = data.at("operator", default: (:))
#let proc = data.at("processor", default: none)
#let cats = data.at("destroyedCategories", default: ())
#let signers = data.at("signers", default: ())

#align(center)[
  #text(size: 13pt, weight: "bold")[АКТ ОБ УНИЧТОЖЕНИИ ПЕРСОНАЛЬНЫХ ДАННЫХ]
  #linebreak()
  #text(size: 9pt)[(Приказ Роскомнадзора от 28.10.2022 № 179, ст. 21 Федерального закона № 152-ФЗ)]
]

#v(4mm)
#table(
  columns: (38%, 62%),
  stroke: 0.5pt,
  [*Номер акта*], [#data.at("actNumber", default: "")],
  [*Дата уничтожения (UTC)*], [#data.at("destroyedAtUtc", default: "")],
  [*Срок хранения акта (>= 3 лет)*], [#data.at("retainActUntil", default: "")],
  [*Оператор ПДн*], [#op.at("legalName", default: "") (ИНН #op.at("inn", default: ""), #op.at("address", default: ""))],
  [*Лицо, осуществляющее обработку*], [#if proc != none [#proc.at("legalName", default: "") (ИНН #proc.at("inn", default: ""), #proc.at("address", default: ""))] else [Не привлекалось]],
  [*Идентификатор ИСПДн*], [#data.at("ispdnIdentifier", default: "AiFina-ISPDn-v2")],
  [*Ссылочный идентификатор субъекта*], [#data.at("subjectReference", default: "")],
  [*Уничтоженный слот ключей*], [#data.at("destroyedSlot", default: "")],
  [*SHA-256 уничтоженного ключа*], [#text(size: 8pt)[#data.at("destroyedKeySha256", default: "")]],
  [*Способ уничтожения*], [#data.at("destructionMethod", default: "")],
  [*Причина уничтожения*], [#data.at("destructionReasonCode", default: "")],
  [*Запись журнала ИСПДн*], [#data.at("journalAuditRecordId", default: "")],
  [*Идентификатор операции*], [#data.at("operationId", default: "")],
  [*Политика подписи PDF*], [#data.at("signerEvidenceMode", default: "")],
)

#v(4mm)
*Перечень уничтоженных категорий персональных данных:*
#for c in cats [
  - #c
]

#v(4mm)
*Уполномоченные лица (комиссия / ответственный за уничтожение ПДн):*
#table(
  columns: (30%, 35%, 35%),
  stroke: 0.5pt,
  [*Должность*], [*Идентификатор / ФИО*], [*Отпечаток сертификата / ЭП*],
  ..for s in signers {
    (
      [#s.at("position", default: "")],
      [#s.at("renderedIdentity", default: "")],
      [#text(size: 8pt)[#s.at("signatureRef", default: "")]],
    )
  }
)
"##;

const GENERIC_STATUTORY_TYPST_TEMPLATE: &str = r##"
#set page(paper: "a4", margin: 18mm)
#set text(font: "Liberation Sans", size: 10pt)
#let data = sys.inputs.at("payload_json", default: "{}")
= AiFina Statutory Document
#text(size: 8pt)[#data]
"##;

/// Production [`DocumentRenderPort`] backed by sandboxed `Typst 0.15.1` (`compile_pdfa`)
/// and streaming `rust_xlsxwriter`.
#[derive(Debug, Default, Clone, Copy)]
pub struct TypstDocumentRenderAdapter;

impl TypstDocumentRenderAdapter {
    /// Creates a new [`TypstDocumentRenderAdapter`].
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl DocumentRenderPort for TypstDocumentRenderAdapter {
    fn render_statutory_pdf<'a>(
        &'a self,
        request: &'a StatutoryPdfRenderRequest,
    ) -> BoxFuture<'a, Result<StatutoryPdfArtifact, ProblemDetails>> {
        Box::pin(async move {
            let parsed_payload: Value = serde_json::from_str(&request.canonical_payload_jcs)
                .map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid canonical_payload_jcs: {e}"),
                    )
                })?;

            let doc_id = parsed_payload
                .get("actNumber")
                .or_else(|| parsed_payload.get("operationId"))
                .and_then(Value::as_str)
                .map_or_else(
                    || format!("{}:{:?}", request.org_id.as_str(), request.template),
                    ToOwned::to_owned,
                );

            let main_typ = match request.template {
                StatutoryFormTemplate::DueDiligenceDossier => {
                    include_str!("../../../packs/ru/assets/typst/art54_1_due_diligence_dossier.typ")
                        .to_owned()
                }
                StatutoryFormTemplate::Rkn179DestructionAct => RKN179_ACT_TYPST_TEMPLATE.to_owned(),
                _ => GENERIC_STATUTORY_TYPST_TEMPLATE.to_owned(),
            };

            let profile = if request.pdf_a3u_hybrid {
                PdfaProfile::Pdfa3uHybridXml
            } else {
                PdfaProfile::Pdfa2uArchival
            };

            let embedded_xml_win1251 =
                request
                    .embedded_xml_bytes
                    .as_ref()
                    .map(|bytes| EmbeddedXmlAttachment {
                        filename: "embedded_statutory.xml".to_owned(),
                        bytes: bytes.clone(),
                    });

            let typst_inputs = serde_json::json!({
                "payload_json": request.canonical_payload_jcs,
            });
            let inputs_jcs = aifina_core::canonicalize_jcs_bytes(&typst_inputs).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("failed to canonicalize typst inputs: {e}"),
                )
            })?;

            let doc_kind = match request.template {
                StatutoryFormTemplate::Upd503 => DocKind::Upd,
                StatutoryFormTemplate::Ukd502 => DocKind::Ukd,
                StatutoryFormTemplate::InvoiceQrSt00012 => DocKind::InvoiceToPay,
                StatutoryFormTemplate::Kudir => DocKind::Kudir,
                StatutoryFormTemplate::BfoPdf417 => DocKind::Bfo,
                StatutoryFormTemplate::Rkn179DestructionAct
                | StatutoryFormTemplate::DueDiligenceDossier
                | StatutoryFormTemplate::GenericTable => DocKind::Act,
            };

            let compiled = compile_pdfa(&RenderTypstPdfaRequest {
                doc_id,
                revision: 1,
                doc_kind,
                stamp_mode: StampMode::None,
                profile,
                template_bundle: TypstTemplateBundle {
                    main_typ,
                    virtual_files: BTreeMap::new(),
                    custom_fonts: None,
                },
                inputs_jcs,
                embedded_xml_win1251,
            })
            .map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    format!("Typst 0.15.1 PDF/A compilation failed: {e}"),
                )
            })?;

            let sha256_hex = hex::encode(Sha256::digest(&compiled.pdf_bytes));
            Ok(StatutoryPdfArtifact {
                pdf_bytes: compiled.pdf_bytes,
                sha256_hex,
                profile: compiled.profile.label().to_owned(),
                render_duration_ms: compiled.elapsed_micros / 1_000,
            })
        })
    }

    fn export_tabular_xlsx<'a>(
        &'a self,
        spec: &'a TabularExportSpec,
        rows: &'a [Vec<String>],
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            let typed_rows: Vec<Vec<XlsxCell>> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .cloned()
                        .map(|value| XlsxCell::Text { value })
                        .collect()
                })
                .collect();
            write_xlsx_constant_memory(&spec.sheet_title, &spec.column_headers, &typed_rows, None)
                .map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        format!("xlsx export failed: {e}"),
                    )
                })
        })
    }
}
