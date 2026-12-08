//! Render the immutable print projection through one path on both transports.
use super::upd_503_ukd_502::{self as codec, SellerTitle, Title, invalid as bad};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_docs::model::{PrimaryDocument, PrimaryKind};
use aifina_render::{
    EmbeddedXmlAttachment, GostSt00012Payload, RenderSignaturePolicyGuard, StampMode,
    primary_forms_pdfa::{self, Form, PrintInput},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrintData {
    form: Option<Form>,
    seller_title: Option<SellerTitle>,
    original: Option<Original>,
    signature: Option<String>,
    payment: Option<GostSt00012Payload>,
    sbp: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Original {
    file_id: String,
    title: Title,
    xml_base64: Option<String>,
    document_xml: Option<String>,
}
fn print(
    doc: PrimaryDocument,
    data: PrintData,
    stamp: StampMode,
) -> Result<aifina_render::RenderedPdfaArtifact, ProblemDetails> {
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
    let source = if form.hybrid() || matches!(form, Form::Transport) || data.original.is_some() {
        let (host, _schemas) = codec::offline_validator()?;
        let xml = if let Some(original) = data.original {
            if !original.title.matches(&doc)
                || matches!(original.title, Title::Invoice) != matches!(form, Form::Invoice)
            {
                return Err(bad("source title does not match document"));
            }
            match (original.xml_base64, original.document_xml) {
                (Some(bytes), None) => codec::original(
                    &original.file_id,
                    STANDARD.decode(bytes).map_err(bad)?,
                    original.title,
                    &host,
                )?,
                (None, Some(body)) => {
                    codec::exchange(&doc, &original.file_id, original.title, &body, &host)?
                }
                _ => return Err(bad("supply one signed original or one outbound title body")),
            }
        } else {
            codec::upd(
                &doc,
                data.seller_title
                    .as_ref()
                    .ok_or_else(|| bad("source title required"))?,
                &host,
            )?
        };
        form.hybrid().then_some(EmbeddedXmlAttachment {
            filename: xml.filename,
            bytes: xml.bytes,
        })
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
    let page = aifina_docs::storage::query(db, ctx, key, id).await?;
    if let Some(url) = page
        .data
        .pointer("/renderData/sbp")
        .and_then(serde_json::Value::as_str)
    {
        let amount: aifina_core::Money =
            serde_json::from_value(page.data["document"]["header"]["totals"]["gross"].clone())
                .map_err(bad)?;
        let rows = db.rows("SELECT id FROM bnk_sbp_qr WHERE org_id=$1 AND payload_url=$2 AND amount_minor=$3 AND currency_code=$4 AND expires_at_ms>$5",
            vec![ctx.org_id.as_str().into(),url.into(),amount.minor.into(),amount.currency.as_str().into(),now.into()]).await?;
        if rows.is_empty() {
            return Err(bad("no active payment QR for this organization and total"));
        }
    }
    Ok(page)
}
/// Compile the snapshot obtained from the tenant-scoped print view.
pub async fn render_saved(
    raw: &str,
    stamp: StampMode,
) -> Result<aifina_render::RenderedPdfaArtifact, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Snapshot {
        document: PrimaryDocument,
        render_data: Option<PrintData>,
    }
    let s: Snapshot = serde_json::from_str(raw).map_err(bad)?;
    tokio::task::spawn_blocking(move || print(s.document, s.render_data.unwrap_or_default(), stamp))
        .await
        .map_err(bad)?
}
