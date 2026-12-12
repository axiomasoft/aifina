//! Agent transfer supplement to the production 5.03 seller title.
use super::*;
use crate::engines::{primary_print, trade_traceability::identity};
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_tax::ports::TaxStorePort;
use std::collections::BTreeSet;

fn digits(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit())
}
fn is_rnpt(code: &str) -> bool {
    let mut g = code.split('/');
    [8, 6, 7]
        .into_iter()
        .all(|w| g.next().is_some_and(|s| digits(s, w)))
        && g.next().is_some_and(|s| digits(s, 3) || digits(s, 4))
        && g.next().is_none()
}
fn qty_11(raw: i128) -> String {
    let (w, f) = (
        raw / aifina_core::QtyScaled11::SCALE,
        (raw % aifina_core::QtyScaled11::SCALE).unsigned_abs(),
    );
    if f == 0 {
        w.to_string()
    } else {
        format!("{w}.{}", format!("{f:011}").trim_end_matches('0'))
    }
}

impl Xml {
    pub(super) fn marks(
        &mut self,
        line: &aifina_docs::model::DocPrimaryLine,
    ) -> Result<(), ProblemDetails> {
        self.element("ДопСведТов", &[], false)?;
        self.element("НомСредИдентТов", &[], false)?;
        for trace in &line.traces {
            self.element("КИЗ", &[], false)?;
            self.0
                .write_event(Event::Text(BytesText::new(&identity(&trace.code)?)))
                .map_err(invalid)?;
            self.close("КИЗ")?;
        }
        self.close("НомСредИдентТов")?;
        self.close("ДопСведТов")
    }
    pub(super) fn rnpt_traces(
        &mut self,
        line: &aifina_docs::model::DocPrimaryLine,
    ) -> Result<(), ProblemDetails> {
        let rnpts: Vec<&str> = line
            .traces
            .iter()
            .map(|t| t.code.as_str())
            .filter(|c| is_rnpt(c))
            .collect();
        if rnpts.is_empty() {
            return Ok(());
        }
        let (qty, mut net) = (qty_11(line.qty_scaled_11.raw()), String::new());
        let cost = decimal(&mut net, line.totals.net.minor);
        self.element("ДопСведТов", &[], false)?;
        for code in rnpts {
            let attrs = [
                ("НомТовПрослеж", code),
                ("ЕдИзмПрослеж", "796"),
                ("НаимЕдИзмПрослеж", "шт"),
                ("КолВЕдПрослеж", &qty),
                ("СтТовБезНДСПрослеж", cost),
            ];
            self.element("СведПрослеж", &attrs, true)?;
        }
        self.close("ДопСведТов")
    }
}
/// Generate validated original bytes from the same immutable primary print projection as the UI.
pub async fn agent_title(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    (doc_id, line_id): (&str, &PrefixedUlid),
    units: &BTreeSet<String>,
    now: i64,
) -> Result<Option<SourceXml>, ProblemDetails> {
    let page =
        primary_print::query(db, ctx, aifina_docs::storage::PRINT, Some(doc_id), now).await?;
    let doc: PrimaryDocument =
        serde_json::from_value(page.data["document"].clone()).map_err(invalid)?;
    let title: SellerTitle =
        serde_json::from_value(page.data["renderData"]["sellerTitle"].clone()).map_err(invalid)?;
    if !title.agent_transfer || !title.transfer_only || doc.header.totals.vat.minor != 0 {
        return Err(invalid("agent title required"));
    }
    let mut confirmed = BTreeSet::new();
    for line in &doc.lines {
        let marks = line
            .traces
            .iter()
            .map(|t| identity(&t.code))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if marks.len() != line.traces.len()
            || marks.len() as i128 * aifina_core::QtyScaled11::SCALE != line.qty_scaled_11.raw()
            || !confirmed.is_disjoint(&marks)
        {
            return Err(invalid("agent title unit count or identity mismatch"));
        }
        if &line.id == line_id && &marks != units {
            return Err(invalid("title differs from selected units"));
        }
        confirmed.extend(marks);
    }
    if !doc.lines.iter().any(|l| &l.id == line_id) {
        return Err(invalid("shipment line missing"));
    }
    let held=db.rows("SELECT u.kiz_sgtin FROM inv_marking_unit u JOIN inv_cost_lot_state l ON l.org_id=u.org_id AND l.id=u.cost_lot_id JOIN inv_stock_movement m ON m.org_id=l.org_id AND m.id=l.movement_id WHERE u.org_id=$1 AND m.basis_id=$2 AND l.custody='IN_TRANSIT_AGENT'",vec![ctx.org_id.as_str().into(),doc_id.into()]).await?;
    if held.len() != confirmed.len() || !held.iter().all(|r| confirmed.contains(&r["kiz_sgtin"])) {
        return Ok(None);
    }
    let (host, _schemas) = offline_validator()?;
    upd(&doc, &title, &host).map(Some)
}
