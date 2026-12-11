//! Render the immutable print projection through one path on both transports.
use crate::model::{PrimaryDocument, PrimaryKind};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_render::{
    EmbeddedXmlAttachment, GostSt00012Payload, RenderSignaturePolicyGuard, RenderedPdfaArtifact,
    StampMode,
    primary_forms_pdfa::{self, Form, PrintInput},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

fn bad(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

/// Optional country-pack XML attachment builder for hybrid statutory forms.
pub trait PrimaryXmlProvider: Send + Sync {
    /// Build or validate an embedded XML attachment for the document and form.
    fn build_attachment(
        &self,
        doc: &PrimaryDocument,
        form: Form,
        render_data: &Value,
    ) -> Result<Option<EmbeddedXmlAttachment>, ProblemDetails>;
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PrintData {
    form: Option<Form>,
    seller_title: Option<SellerTitleFlag>,
    signature: Option<String>,
    payment: Option<GostSt00012Payload>,
    sbp: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SellerTitleFlag {
    #[serde(default)]
    transfer_only: bool,
}

fn print(
    doc: PrimaryDocument,
    raw_render_data: Value,
    stamp: StampMode,
    xml_provider: Option<&dyn PrimaryXmlProvider>,
) -> Result<RenderedPdfaArtifact, ProblemDetails> {
    let data: PrintData = serde_json::from_value(raw_render_data.clone()).map_err(bad)?;
    let form = data.form.unwrap_or(match doc.header.kind {
        PrimaryKind::Transfer => Form::Upd,
        PrimaryKind::Adjustment => Form::Ukd,
        PrimaryKind::Transport => Form::Transport,
    });
    if matches!(form, Form::Upd) && doc.header.kind != PrimaryKind::Transfer
        || matches!(form, Form::Ukd) && doc.header.kind != PrimaryKind::Adjustment
    {
        return Err(bad("form and primary kind disagree"));
    }
    RenderSignaturePolicyGuard::validate(form.profile().0, &stamp).map_err(|e| {
        if !matches!(
            e,
            aifina_render::RenderError::FacsimileForbiddenOnStatutoryDoc { .. }
        ) {
            return bad(e);
        }
        ProblemDetails::from_code(
            "aifina.render.facsimile_forbidden_on_statutory_doc",
            e.to_string(),
        )
        .with_status(422)
    })?;
    let source = if let Some(provider) = xml_provider {
        provider.build_attachment(&doc, form, &raw_render_data)?
    } else if form.hybrid()
        || matches!(form, Form::Transport)
        || raw_render_data.get("original").is_some()
    {
        return Err(bad(
            "country XML attachment provider required for hybrid form",
        ));
    } else {
        None
    };
    let mut payment = data.payment;
    if let Some(p) = &mut payment {
        if doc.header.totals.gross.currency.as_str() != "RUB" {
            return Err(bad("payment QR requires RUB"));
        }
        p.sum_minor = Some(doc.header.totals.gross.minor);
    }
    let form_title = match form {
        Form::Ko1 => "Приходный кассовый ордер (КО-1)",
        Form::Ko2 => "Расходный кассовый ордер (КО-2)",
        Form::Ko4 => "Кассовая книга (КО-4)",
        _ => "",
    };
    let show_advances = !doc.advance_invoices.is_empty()
        && data
            .seller_title
            .as_ref()
            .is_some_and(|seller| !seller.transfer_only);
    let fields = json!({"document":doc, "form_title":form_title, "show_advances":show_advances});
    let input = PrintInput {
        id: doc.header.id.as_str(),
        jcs: canonicalize_jcs_bytes(&fields).map_err(bad)?,
        xml: source,
        signature: data
            .signature
            .map(|s| STANDARD.decode(s))
            .transpose()
            .map_err(bad)?,
        payment,
        sbp: data.sbp,
    };
    primary_forms_pdfa::render(form, stamp, input).map_err(bad)
}

/// Check a dynamic payment QR against the bank registration in the same read snapshot.
pub async fn query(
    db: &mut impl aifina_tax::ports::TaxStorePort,
    ctx: &aifina_core::TenantCtx,
    key: &str,
    id: Option<&str>,
    now: i64,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    let page = crate::storage::query(db, ctx, key, id).await?;
    if let Some(url) = page.data.pointer("/renderData/sbp").and_then(Value::as_str) {
        let amount: aifina_core::Money =
            serde_json::from_value(page.data["document"]["header"]["totals"]["gross"].clone())
                .map_err(bad)?;
        let rows = db
            .rows(
                "SELECT id FROM bnk_sbp_qr WHERE org_id=$1 AND payload_url=$2 AND amount_minor=$3 AND currency_code=$4 AND expires_at_ms>$5",
                vec![
                    ctx.org_id.as_str().into(),
                    url.into(),
                    amount.minor.into(),
                    amount.currency.as_str().into(),
                    now.into(),
                ],
            )
            .await?;
        if rows.is_empty() {
            return Err(bad("no active payment QR for this organization and total"));
        }
    }
    Ok(page)
}

/// Compile the snapshot obtained from the tenant-scoped print view using an optional XML provider.
pub async fn render_saved_with(
    raw: &str,
    stamp: StampMode,
    xml_provider: Option<&'static dyn PrimaryXmlProvider>,
) -> Result<RenderedPdfaArtifact, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Snapshot {
        document: PrimaryDocument,
        render_data: Option<Value>,
    }
    let s: Snapshot = serde_json::from_str(raw).map_err(bad)?;
    tokio::task::spawn_blocking(move || {
        print(
            s.document,
            s.render_data.unwrap_or_else(|| json!({})),
            stamp,
            xml_provider,
        )
    })
    .await
    .map_err(bad)?
}

/// Compile the snapshot obtained from the tenant-scoped print view without country XML attachments.
pub async fn render_saved(
    raw: &str,
    stamp: StampMode,
) -> Result<RenderedPdfaArtifact, ProblemDetails> {
    render_saved_with(raw, stamp, None).await
}
