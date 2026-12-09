//! Normalized primary graph on the caller's admitted data-plane transaction.
use crate::{commands::SAVE, invalid, model::*, scaled_qty_price::validate_document};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, RationalRate,
    TenantCtx,
};
use aifina_ledger::{
    domain::{
        balance::{Resource, ScopeKind, aggregate},
        documents::{Draft, revision_conflict},
        posting::{DocumentPostingContributor, PostingLine},
    },
    ports::DocumentRepository,
};
use aifina_ports::QueryPage;
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Create ledger identity and primary graph together.
pub const CREATE: &str = "docs.create_primary";
/// Immutable print view for the HTTP and native renderers.
pub const PRINT: &str = "docs.primary_print";
/// Post the locked graph to the operational register.
pub const POST: &str = "docs.post_primary";
const TYPE: &str = "PRIMARY_DOCUMENT";

/// Required ability for the normalized and printable primary projections.
pub fn query_ability(key: &str) -> Option<&'static str> {
    if key == "studio.posting_preview.rsbu" {
        return Some("report.statutory.read");
    }
    if key == "studio.posting_preview.mgmt" {
        return Some("report.mgmt.read");
    }
    if key == "docs.workbench.dimensions" {
        return Some("inventory.stock.read");
    }
    if key == "docs.workbench.journal" {
        return Some("ledger.entry.read");
    }
    matches!(
        key,
        crate::commands::GET | PRINT | crate::workbench::DRAFTS | crate::workbench::SEARCH
    )
    .then_some("doc.primary.read")
}

/// Registered write capabilities for direct, native and HTTP callers.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        CREATE | SAVE => Some("doc.primary.draft"),
        POST => Some("doc.primary.post"),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    direction_id: PrefixedUlid,
    document: PrimaryDocument,
    #[serde(default)]
    render_data: Value,
}

/// Resolve the ledger draft and validate its visibility before persisting children.
pub(crate) async fn prepare(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    v: &str,
) -> Result<(PrimaryDocument, Option<(Draft, String)>), ProblemDetails> {
    verify_org(db, ctx).await?;
    if key != CREATE {
        return Ok((serde_json::from_str(v).map_err(invalid)?, None));
    }
    let c: Create = serde_json::from_str(v).map_err(invalid)?;
    let dir = c.direction_id.as_str();
    let rows = db
        .rows(
            "SELECT id FROM ref_direction WHERE org_id=$1 AND id=$2 AND is_active=TRUE",
            vec![ctx.org_id.as_str().into(), dir.into()],
        )
        .await?;
    if rows.is_empty() || !visible(ctx, dir) {
        return Err(hidden());
    }
    let header = &c.document.header;
    let draft = Draft {
        doc_id: header.id.clone(),
        doc_type: TYPE.into(),
        economic_date: header.economic_date,
        currency: header.totals.gross.currency,
        direction_id: c.direction_id,
    };
    let snapshot = aifina_core::canonicalize_jcs_string(&c.render_data).map_err(invalid)?;
    Ok((c.document, Some((draft, snapshot))))
}

fn visible(ctx: &TenantCtx, dir: &str) -> bool {
    ctx.visible_direction_ids == "*" || ctx.visible_direction_ids.split(',').any(|d| d == dir)
}
fn hidden() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.resource.not_found",
        "primary document or referenced dimension unavailable",
    )
    .with_status(404)
}
fn tag(v: impl Serialize) -> Result<String, ProblemDetails> {
    serde_json::to_value(v)
        .map_err(invalid)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("invalid discriminator"))
}
fn number(i: usize) -> Result<i64, ProblemDetails> {
    i64::try_from(i + 1).map_err(invalid)
}

/// Insert the validated graph under the already locked ledger identity.
pub(crate) async fn save(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    d: &PrimaryDocument,
    pg: bool,
) -> Result<(), ProblemDetails> {
    validate_document(d)?;
    let h = &d.header;
    let org = ctx.org_id.as_str();
    let id = h.id.as_str();
    let cur = h.totals.gross.currency.as_str();
    let accepted = h
        .buyer_accept_code
        .map(tag)
        .transpose()?
        .unwrap_or_default();
    let inserted=db.execute("INSERT INTO doc_primary_header (org_id,id,primary_kind,economic_date,doc_signed_on,edo_received_on,accepted_on,buyer_accept_code,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) SELECT $1,$2,$3,$4,$5,NULLIF($6,''),NULLIF($7,''),NULLIF($8,''),code,minor_exponent,$11,$12,$13 FROM ref_currency WHERE code=$9 AND minor_exponent=$10",
        vec![org.into(),id.into(),tag(h.kind)?.into(),h.economic_date.to_string().into(),h.doc_signed_on.to_string().into(),h.edo_received_on.map(|x|x.to_string()).unwrap_or_default().into(),h.accepted_on.map(|x|x.to_string()).unwrap_or_default().into(),accepted.into(),cur.into(),i64::from(h.minor_exponent).into(),h.totals.net.minor.into(),h.totals.vat.minor.into(),h.totals.gross.minor.into()]).await?;
    if inserted != 1 {
        return Err(invalid("currency catalog exponent mismatch"));
    }
    let quantities = if pg {
        "CAST(CAST($5 AS TEXT) AS NUMERIC),CAST(CAST($6 AS TEXT) AS NUMERIC),CAST(NULLIF($7,'') AS NUMERIC)"
    } else {
        "$5,$6,NULLIF($7,'')"
    };
    let sql = format!(
        "INSERT INTO doc_primary_line(org_id,document_id,id,line_no,qty_scaled_11,price_scaled_11,accepted_qty_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) VALUES($1,$2,$3,$4,{quantities},$8,$9,$10,$11,$12,$13)"
    );
    for (i, l) in d.lines.iter().enumerate() {
        db.execute(
            &sql,
            vec![
                org.into(),
                id.into(),
                l.id.as_str().into(),
                number(i)?.into(),
                l.qty_scaled_11.raw().to_string().into(),
                l.price_scaled_11.raw().to_string().into(),
                l.accepted_qty_scaled_11
                    .map(|q| q.raw().to_string())
                    .unwrap_or_default()
                    .into(),
                l.vat_rate.num.into(),
                l.vat_rate.den.into(),
                tag(l.rounding)?.into(),
                l.totals.net.minor.into(),
                l.totals.vat.minor.into(),
                l.totals.gross.minor.into(),
            ],
        )
        .await?;
        for (n, t) in l.traces.iter().enumerate() {
            db.execute("INSERT INTO doc_line_marking_trace(org_id,line_id,id,trace_no,code) VALUES($1,$2,$3,$4,$5)",vec![org.into(),l.id.as_str().into(),t.id.as_str().into(),number(n)?.into(),t.code.clone().into()]).await?;
        }
    }
    for (i, a) in d.advance_invoices.iter().enumerate() {
        let rows = db
            .rows(
                "SELECT direction_id FROM doc_header WHERE org_id=$1 AND id=$2 AND currency=$3",
                vec![org.into(), a.advance_invoice_id.as_str().into(), cur.into()],
            )
            .await?;
        if !rows
            .first()
            .is_some_and(|r| visible(ctx, r.get("direction_id").map_or("", String::as_str)))
        {
            return Err(hidden());
        }
        db.execute("INSERT INTO doc_advance_invoice_link(org_id,document_id,id,advance_invoice_id,link_no,invoice_number,invoice_date) VALUES($1,$2,$3,$4,$5,$6,$7)",vec![org.into(),id.into(),a.id.as_str().into(),a.advance_invoice_id.as_str().into(),number(i)?.into(),a.invoice_number.clone().into(),a.invoice_date.to_string().into()]).await?;
    }
    Ok(())
}

type Row = BTreeMap<String, String>;
fn field<'a>(row: &'a Row, k: &str) -> Result<&'a str, ProblemDetails> {
    row.get(k)
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("missing stored {k}")))
}
fn decode<T: DeserializeOwned>(s: &str) -> Result<T, ProblemDetails> {
    serde_json::from_value(json!(s)).map_err(invalid)
}
fn integer(row: &Row, k: &str) -> Result<i64, ProblemDetails> {
    field(row, k)?.parse().map_err(invalid)
}
fn amounts(r: &Row, cur: CurrencyCode) -> Result<Amounts, ProblemDetails> {
    let money = |k| Money::new(integer(r, k)?, cur).map_err(invalid);
    Ok(Amounts {
        net: money("net")?,
        vat: money("vat")?,
        gross: money("gross")?,
    })
}
/// Rehydrate the four normalized tables in one scoped snapshot.
pub(crate) async fn load(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
) -> Result<PrimaryDocument, ProblemDetails> {
    verify_org(db, ctx).await?;
    let args = || vec![Param::from(ctx.org_id.as_str()), Param::from(id.as_str())];
    let rows=db.rows("SELECT d.direction_id,h.primary_kind,h.economic_date,h.doc_signed_on,h.edo_received_on,h.accepted_on,h.buyer_accept_code,h.currency_code,CAST(h.minor_exponent AS TEXT) AS exponent,CAST(h.net_minor AS TEXT) AS net,CAST(h.vat_minor AS TEXT) AS vat,CAST(h.gross_minor AS TEXT) AS gross FROM doc_primary_header h JOIN doc_header d ON d.org_id=h.org_id AND d.id=h.id WHERE h.org_id=$1 AND h.id=$2",args()).await?;
    let h = rows
        .first()
        .filter(|r| visible(ctx, r.get("direction_id").map_or("", String::as_str)))
        .ok_or_else(hidden)?;
    let currency = CurrencyCode::parse(field(h, "currency_code")?).map_err(invalid)?;
    let date = |s: &String| BusinessDate::parse(s).map_err(invalid);
    let header = DocPrimaryHeader {
        id: id.clone(),
        kind: decode(field(h, "primary_kind")?)?,
        economic_date: decode(field(h, "economic_date")?)?,
        doc_signed_on: decode(field(h, "doc_signed_on")?)?,
        edo_received_on: h.get("edo_received_on").map(date).transpose()?,
        accepted_on: h.get("accepted_on").map(date).transpose()?,
        buyer_accept_code: h.get("buyer_accept_code").map(|s| decode(s)).transpose()?,
        minor_exponent: field(h, "exponent")?.parse().map_err(invalid)?,
        totals: amounts(h, currency)?,
    };
    let mut traces = BTreeMap::<String, Vec<LineMarkingTrace>>::new();
    for r in db.rows("SELECT t.id,t.line_id,t.code FROM doc_line_marking_trace t JOIN doc_primary_line l ON l.org_id=t.org_id AND l.id=t.line_id WHERE l.org_id=$1 AND l.document_id=$2 ORDER BY l.line_no,t.trace_no",args()).await?{
        traces.entry(field(&r,"line_id")?.into()).or_default().push(LineMarkingTrace{id:decode(field(&r,"id")?)?,code:field(&r,"code")?.to_owned()});
    }
    let mut lines = Vec::new();
    for r in db.rows("SELECT id,CAST(qty_scaled_11 AS TEXT) AS qty,CAST(price_scaled_11 AS TEXT) AS price,CAST(accepted_qty_scaled_11 AS TEXT) AS accepted,CAST(rate_num AS TEXT) AS num,CAST(rate_den AS TEXT) AS den,rounding_mode,CAST(net_minor AS TEXT) AS net,CAST(vat_minor AS TEXT) AS vat,CAST(gross_minor AS TEXT) AS gross FROM doc_primary_line WHERE org_id=$1 AND document_id=$2 ORDER BY line_no",args()).await?{
        let id=field(&r,"id")?;
        lines.push(DocPrimaryLine{id:decode(id)?,qty_scaled_11:decode(field(&r,"qty")?)?,price_scaled_11:decode(field(&r,"price")?)?,accepted_qty_scaled_11:r.get("accepted").map(|s|decode(s)).transpose()?,vat_rate:RationalRate::new(integer(&r,"num")?,integer(&r,"den")?).map_err(invalid)?,rounding:decode(field(&r,"rounding_mode")?)?,totals:amounts(&r,currency)?,traces:traces.remove(id).unwrap_or_default()});
    }
    let mut advance_invoices = Vec::new();
    for r in db.rows("SELECT id,advance_invoice_id,invoice_number,invoice_date FROM doc_advance_invoice_link WHERE org_id=$1 AND document_id=$2 ORDER BY link_no",args()).await?{
        advance_invoices.push(serde_json::from_value(json!(r)).map_err(invalid)?);
    }
    Ok(PrimaryDocument {
        header,
        lines,
        advance_invoices,
    })
}

/// Single-document query served by both native and server readers.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    filter_id: Option<&str>,
) -> Result<QueryPage, ProblemDetails> {
    if matches!(key, crate::workbench::DRAFTS | crate::workbench::SEARCH) {
        return crate::workbench::page(db, ctx, key, filter_id.unwrap_or_default()).await;
    }
    if key == "docs.workbench.dimensions" {
        return crate::workbench::dimensions(db, ctx).await;
    }
    let id = DocumentId::parse(filter_id.ok_or_else(|| invalid("missing document id"))?)
        .map_err(invalid)?;
    if key == "docs.workbench.journal" {
        return crate::workbench::journal(db, ctx, &id).await;
    }
    if let Some(book) = key.strip_prefix("studio.posting_preview.") {
        return crate::workbench::preview(db, ctx, &id, &book.to_uppercase()).await;
    }
    let doc = load(db, ctx, &id).await?;
    let data = if key == PRINT {
        let rows = db
            .rows(
                "SELECT ext FROM doc_header WHERE org_id=$1 AND id=$2",
                vec![ctx.org_id.as_str().into(), id.as_str().into()],
            )
            .await?;
        let ext: Value = serde_json::from_str(field(rows.first().ok_or_else(hidden)?, "ext")?)
            .map_err(invalid)?;
        json!({"document":doc,"renderData":ext})
    } else {
        serde_json::to_value(doc).map_err(invalid)?
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Requested posting with an explicit document revision and line dimensions.
pub(crate) struct Post {
    /// Ledger identity bound from the HTTP path or native command.
    pub doc_id: DocumentId,
    /// Compare-and-swap revision after the initial save.
    pub expected_draft_revision: i64,
    /// Scoped inventory resource for every source line.
    resources: BTreeMap<PrefixedUlid, Resource>,
}
/// Resolve dimensions against organization-owned inventory and value accepted quantities.
pub(crate) async fn movements(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    post: &Post,
) -> Result<Vec<aifina_ledger::domain::balance::Movement>, ProblemDetails> {
    if post.resources.len() != doc.lines.len() {
        return Err(invalid("resource required for every line"));
    }
    let mut lines = Vec::new();
    for l in &doc.lines {
        let resource = post
            .resources
            .get(&l.id)
            .ok_or_else(|| invalid("missing line dimension"))?;
        if resource.scope_kind != ScopeKind::StockSku {
            return Err(invalid("stock dimension required"));
        }
        let known=db.rows("SELECT warehouse_id FROM inv_availability_slot WHERE org_id=$1 AND scope_kind='STOCK_SKU' AND warehouse_id=$2 AND item_variant_id=$3 LIMIT 1",vec![ctx.org_id.as_str().into(),resource.warehouse_id.as_str().into(),resource.item_variant_id.as_str().into()]).await?;
        if known.is_empty() {
            return Err(hidden());
        }
        let quantity = l.accepted_qty_scaled_11.unwrap_or(l.qty_scaled_11);
        if quantity.raw() != 0 {
            let amount = l
                .amounts_for(
                    quantity,
                    doc.header.totals.net.currency,
                    doc.header.minor_exponent,
                )
                .map_err(invalid)?
                .net
                .minor;
            lines.push(PostingLine {
                resource: resource.clone(),
                quantity,
                amount,
            });
        }
    }
    crate::posting::PrimaryDocRecorder {
        prior_cash: Money::zero(doc.header.totals.net.currency),
    }
    .prepare(lines)
}
/// Lock the ledger header and the open period before loading posting data.
pub(crate) async fn lock(
    repo: &mut impl DocumentRepository,
    id: &DocumentId,
    revision: i64,
) -> Result<(BusinessDate, CurrencyCode), ProblemDetails> {
    let (kind, date, currency) = repo.lock_draft(id, revision).await?;
    if kind != TYPE {
        return Err(revision_conflict());
    }
    repo.check_period(date).await?;
    Ok((date, currency))
}
/// Adjust register balances and seal the ledger header inside the receipt transaction.
pub(crate) async fn post(
    repo: &mut impl DocumentRepository,
    post: &Post,
    date: BusinessDate,
    node: &str,
    key: &str,
    moves: Vec<aifina_ledger::domain::balance::Movement>,
) -> Result<(), ProblemDetails> {
    for (resource, delta) in aggregate(moves.iter().map(|m| (m.resource.clone(), m.delta)))? {
        repo.adjust(&resource, delta, key).await?;
    }
    let n = repo.next_number(TYPE, date.inner().year(), node).await?;
    for m in moves {
        repo.record(&post.doc_id, date, &m).await?;
    }
    repo.seal(&post.doc_id, &n, post.expected_draft_revision)
        .await
}
