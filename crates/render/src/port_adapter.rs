//! Thin AiFina wrapper around [`erp_sdk_render::port_adapter::TypstDocumentRenderAdapter`]
//! registering only Russian statutory default templates (`Rkn179DestructionAct`).

use aifina_core::ProblemDetails;
use aifina_ports::{
    BoxFuture, DocumentRenderPort, StatutoryFormTemplate, StatutoryPdfArtifact,
    StatutoryPdfRenderRequest, TabularExportSpec,
};
use erp_sdk_ports::DocumentRenderPort as SdkDocumentRenderPort;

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

/// AiFina [`DocumentRenderPort`] adapter delegating PDF/A and XLSX rendering to
/// [`erp_sdk_render::port_adapter::TypstDocumentRenderAdapter`].
#[derive(Debug, Clone)]
pub struct TypstDocumentRenderAdapter {
    inner: erp_sdk_render::port_adapter::TypstDocumentRenderAdapter,
}

impl Default for TypstDocumentRenderAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl TypstDocumentRenderAdapter {
    /// Creates a new adapter pre-registered with the RKN-179 destruction act template.
    #[must_use]
    pub fn new() -> Self {
        let inner = erp_sdk_render::port_adapter::TypstDocumentRenderAdapter::new();
        inner.register_template_shared(
            format!("{:?}", StatutoryFormTemplate::Rkn179DestructionAct),
            RKN179_ACT_TYPST_TEMPLATE,
        );
        Self { inner }
    }

    /// Registers a custom Typst template source for `template` and returns `self`.
    #[must_use]
    pub fn with_template_source(
        self,
        template: StatutoryFormTemplate,
        source: impl Into<String>,
    ) -> Self {
        self.register_template_source(template, source);
        self
    }

    /// Registers or replaces the Typst template source for `template`.
    pub fn register_template_source(
        &self,
        template: StatutoryFormTemplate,
        source: impl Into<String>,
    ) {
        self.inner
            .register_template_shared(format!("{template:?}"), source);
    }
}

impl DocumentRenderPort for TypstDocumentRenderAdapter {
    fn render_statutory_pdf<'a>(
        &'a self,
        request: &'a StatutoryPdfRenderRequest,
    ) -> BoxFuture<'a, Result<StatutoryPdfArtifact, ProblemDetails>> {
        Box::pin(async move {
            let sdk_req = erp_sdk_ports::PdfRenderRequest {
                org_id: request.org_id.clone(),
                template: format!("{:?}", request.template),
                canonical_payload_jcs: request.canonical_payload_jcs.clone(),
                pdf_a3u_hybrid: request.pdf_a3u_hybrid,
                embedded_xml_bytes: request.embedded_xml_bytes.clone(),
            };
            SdkDocumentRenderPort::render_pdf(&self.inner, &sdk_req).await
        })
    }

    fn export_tabular_xlsx<'a>(
        &'a self,
        spec: &'a TabularExportSpec,
        rows: &'a [Vec<String>],
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        SdkDocumentRenderPort::export_tabular_xlsx(&self.inner, spec, rows)
    }
}
