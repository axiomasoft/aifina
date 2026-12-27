//! Normalized primary graph on the caller's admitted data-plane transaction.
mod cash;
mod revisions;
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
pub use aifina_ports::sql_batch as batch;
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use batch::value_batches;
pub(crate) use revisions::{draft_conflict, save_posted_resources};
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
    if key == "docs.workbench.journal" || key == crate::workbench::JOURNAL_GROUP {
        return Some("ledger.entry.read");
    }
    matches!(
        key,
        crate::commands::GET
            | PRINT
            | crate::workbench::DRAFTS
            | crate::workbench::SEARCH
            | crate::workbench::TARGETS
            | crate::workbench::POSTED_SNAPSHOT
            | compensation::COMPENSATION_PREFLIGHT
            | compensation::COMPENSATION_RECOVER
            | replacement::REPLACEMENT_RESUME
    )
    .then_some("doc.primary.read")
}

/// Registered write capabilities for direct, native and HTTP callers.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        CREATE | SAVE => Some("doc.primary.draft"),
        POST | compensation::COMPENSATE_STOCK | replacement::COMPLETE_REPLACEMENT => {
            Some("doc.primary.post")
        }
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    direction_id: PrefixedUlid,
    agreement_id: Option<PrefixedUlid>,
    document: PrimaryDocument,
    #[serde(default)]
    render_data: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveDraft {
    expected_draft_revision: i64,
    document: PrimaryDocument,
    #[serde(default)]
    resources: Option<BTreeMap<PrefixedUlid, Resource>>,
}

pub(crate) struct NewDraft {
    pub ledger: Draft,
    pub snapshot: String,
    pub agreement: Option<PrefixedUlid>,
}

pub(crate) enum SaveMode {
    Create(NewDraft),
    LegacyInsert,
    Update {
        expected_revision: i64,
        resources: Option<BTreeMap<PrefixedUlid, Resource>>,
    },
}

/// Resolve the ledger draft and validate its visibility before persisting children.
pub(crate) async fn prepare(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    v: &str,
) -> Result<(PrimaryDocument, SaveMode), ProblemDetails> {
    verify_org(db, ctx).await?;
    if key != CREATE {
        let raw: Value = serde_json::from_str(v).map_err(invalid)?;
        if raw.get("expectedDraftRevision").is_some() {
            let patch: SaveDraft = serde_json::from_value(raw).map_err(invalid)?;
            if patch.expected_draft_revision <= 0 {
                return Err(invalid("expectedDraftRevision must be positive"));
            }
            return Ok((
                patch.document,
                SaveMode::Update {
                    expected_revision: patch.expected_draft_revision,
                    resources: patch.resources,
                },
            ));
        }
        return Ok((
            serde_json::from_value(raw).map_err(invalid)?,
            SaveMode::LegacyInsert,
        ));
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
    Ok((
        c.document,
        SaveMode::Create(NewDraft {
            ledger: draft,
            snapshot,
            agreement: c.agreement_id,
        }),
    ))
}

pub(crate) fn visible(ctx: &TenantCtx, dir: &str) -> bool {
    ctx.visible_direction_ids == "*" || ctx.visible_direction_ids.split(',').any(|d| d == dir)
}
pub(crate) fn hidden() -> ProblemDetails {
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
    agreement: Option<PrefixedUlid>,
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
    save_children(db, ctx, d, pg, agreement).await
}

/// Replace an existing locked draft graph atomically, keeping `doc_header.ext.resources` consistent.
pub(crate) async fn replace(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    d: &PrimaryDocument,
    pg: bool,
    resources: Option<&BTreeMap<PrefixedUlid, Resource>>,
) -> Result<(), ProblemDetails> {
    validate_document(d)?;
    let h = &d.header;
    let org = ctx.org_id.as_str();
    let id = h.id.as_str();
    let cur = h.totals.gross.currency.as_str();
    let currency_ok = db
        .rows(
            "SELECT code FROM ref_currency WHERE code=$1 AND minor_exponent=$2",
            vec![cur.into(), i64::from(h.minor_exponent).into()],
        )
        .await?;
    if currency_ok.is_empty() {
        return Err(invalid("currency catalog exponent mismatch"));
    }
    revisions::sync_resources_for_replace(db, ctx, d, resources).await?;
    let accepted = h
        .buyer_accept_code
        .map(tag)
        .transpose()?
        .unwrap_or_default();
    let updated = db
        .execute(
            "UPDATE doc_primary_header SET primary_kind=$3,economic_date=$4,doc_signed_on=$5,edo_received_on=NULLIF($6,''),accepted_on=NULLIF($7,''),buyer_accept_code=NULLIF($8,''),currency_code=$9,minor_exponent=$10,net_minor=$11,vat_minor=$12,gross_minor=$13 WHERE org_id=$1 AND id=$2",
            vec![
                org.into(),
                id.into(),
                tag(h.kind)?.into(),
                h.economic_date.to_string().into(),
                h.doc_signed_on.to_string().into(),
                h.edo_received_on
                    .map(|x| x.to_string())
                    .unwrap_or_default()
                    .into(),
                h.accepted_on
                    .map(|x| x.to_string())
                    .unwrap_or_default()
                    .into(),
                accepted.into(),
                cur.into(),
                i64::from(h.minor_exponent).into(),
                h.totals.net.minor.into(),
                h.totals.vat.minor.into(),
                h.totals.gross.minor.into(),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(revision_conflict());
    }
    db.execute(
        "DELETE FROM doc_line_marking_trace WHERE org_id=$1 AND line_id IN (SELECT id FROM doc_primary_line WHERE org_id=$1 AND document_id=$2)",
        vec![org.into(), id.into()],
    )
    .await?;
    db.execute(
        "DELETE FROM doc_primary_line WHERE org_id=$1 AND document_id=$2",
        vec![org.into(), id.into()],
    )
    .await?;
    db.execute(
        "DELETE FROM doc_advance_invoice_link WHERE org_id=$1 AND document_id=$2",
        vec![org.into(), id.into()],
    )
    .await?;
    save_children(db, ctx, d, pg, None).await
}

async fn save_children(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    d: &PrimaryDocument,
    pg: bool,
    agreement: Option<PrefixedUlid>,
) -> Result<(), ProblemDetails> {
    let h = &d.header;
    let org = ctx.org_id.as_str();
    let id = h.id.as_str();
    let cur = h.totals.gross.currency.as_str();
    if let Some(agreement) = agreement {
        cash::bind(db, org, id, agreement.as_str(), cur).await?;
    }
    let lines = d.lines.iter().enumerate().map(|(i, l)| {
        Ok([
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
            l.vat_rate.num().into(),
            l.vat_rate.den().into(),
            tag(l.rounding)?.into(),
            l.totals.net.minor.into(),
            l.totals.vat.minor.into(),
            l.totals.gross.minor.into(),
        ])
    });
    let quantities = if pg {
        "CAST(qty AS NUMERIC),CAST(price AS NUMERIC),CAST(NULLIF(accepted,'') AS NUMERIC)"
    } else {
        "qty,price,NULLIF(accepted,'')"
    };
    for batch in value_batches(lines) {
        let (values, args) = batch?;
        let sql = format!("WITH batch(org,doc,id,n,qty,price,accepted,num,den,mode,net,vat,gross) AS (VALUES {values})
            INSERT INTO doc_primary_line(org_id,document_id,id,line_no,qty_scaled_11,price_scaled_11,accepted_qty_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor)
            SELECT org,doc,id,n,{quantities},num,den,mode,net,vat,gross FROM batch");
        db.execute(&sql, args).await?;
    }
    let traces = d.lines.iter().flat_map(|l: &DocPrimaryLine| {
        (0..l.traces.len()).map(move |n| {
            let t = &l.traces[n];
            Ok([
                org.into(),
                l.id.as_str().into(),
                t.id.as_str().into(),
                number(n)?.into(),
                t.code.clone().into(),
            ])
        })
    });
    for batch in value_batches(traces) {
        let (values, args) = batch?;
        db.execute(&format!("INSERT INTO doc_line_marking_trace(org_id,line_id,id,trace_no,code) VALUES {values}"), args).await?;
    }
    let advances = d
        .advance_invoices
        .iter()
        .map(|a| Ok([org.into(), a.advance_invoice_id.as_str().into(), cur.into()]));
    for batch in value_batches(advances) {
        let (values, args) = batch?;
        let expected = args.len() / 3;
        let sql = format!(
            "WITH wanted(org,id,currency) AS (VALUES {values})
            SELECT d.direction_id FROM wanted w JOIN doc_header d
            ON d.org_id=w.org AND d.id=w.id AND d.currency=w.currency"
        );
        let rows = db.rows(&sql, args).await?;
        if rows.len() != expected
            || rows
                .iter()
                .any(|r| !visible(ctx, r.get("direction_id").map_or("", String::as_str)))
        {
            return Err(hidden());
        }
    }
    let invoices = d.advance_invoices.iter().enumerate().map(|(i, a)| {
        Ok([
            org.into(),
            id.into(),
            a.id.as_str().into(),
            a.advance_invoice_id.as_str().into(),
            number(i)?.into(),
            a.invoice_number.clone().into(),
            a.invoice_date.to_string().into(),
        ])
    });
    for batch in value_batches(invoices) {
        let (values, args) = batch?;
        db.execute(&format!("INSERT INTO doc_advance_invoice_link(org_id,document_id,id,advance_invoice_id,link_no,invoice_number,invoice_date)
            VALUES {values}"), args).await?;
    }
    Ok(())
}

type Row = BTreeMap<String, String>;
pub(crate) fn field<'a>(row: &'a Row, k: &str) -> Result<&'a str, ProblemDetails> {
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
    if key == crate::workbench::TARGETS {
        return crate::workbench::target_search::targets_page(
            db,
            ctx,
            filter_id.unwrap_or_default(),
        )
        .await;
    }
    if matches!(key, crate::workbench::DRAFTS | crate::workbench::SEARCH) {
        return crate::workbench::page(db, ctx, key, filter_id.unwrap_or_default()).await;
    }
    if key == "docs.workbench.dimensions" {
        return crate::workbench::dimensions(db, ctx).await;
    }
    if key == compensation::COMPENSATION_RECOVER {
        let idem = filter_id.ok_or_else(|| invalid("missing compensation idempotency key"))?;
        return compensation::recover(db, ctx, idem).await;
    }
    if key == replacement::REPLACEMENT_RESUME {
        let idem =
            filter_id.ok_or_else(|| invalid("missing storno or replacement idempotency key"))?;
        return replacement::resume(db, ctx, idem).await;
    }
    let id = DocumentId::parse(filter_id.ok_or_else(|| invalid("missing document id"))?)
        .map_err(invalid)?;
    if key == compensation::COMPENSATION_PREFLIGHT {
        return compensation::preflight(db, ctx, &id).await;
    }
    if key == "docs.workbench.journal" {
        return crate::workbench::journal(db, ctx, &id).await;
    }
    if key == crate::workbench::JOURNAL_GROUP {
        return crate::workbench::journal_group(db, ctx, &id).await;
    }
    if key == crate::workbench::POSTED_SNAPSHOT {
        return crate::workbench::posted_snapshot(db, ctx, &id).await;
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

pub mod compensation;
mod posting;
pub mod posting_batch;
pub mod posting_group_guard;
mod preview;
pub mod replacement;
pub use compensation::{
    APPROVED_COMPENSATION_METHOD, COMPENSATE_STOCK, COMPENSATION_PREFLIGHT, COMPENSATION_RECOVER,
    CompensateStockRequest, CompensatedLineResult, LedgerStornoLink, PreflightPosition,
    StockCompensationPreflight, StockCompensationReceipt, StockCompensationRecovery,
};
pub(crate) use posting::{Post, lock, movements, post, preview_movements};
pub use posting::{SealedPostTarget, post_requiring_sealed_group, require_sealed_group};
pub use posting_group_guard::{
    AcceptedControlTotals, PostingPolicyMode, PrimaryPostingPolicy, PrimaryPostingRule,
    build_base_posting_group, compute_accepted_control_totals, load_posting_policy,
    verify_mandatory_sealed_group,
};
pub(crate) use preview::{posting_preview, verify_preview_token};
pub use replacement::{
    COMPLETE_REPLACEMENT, CompleteReplacementRequest, REPLACEMENT_RESUME,
    ReceiptReplacementReceipt, RecoveredStornoGroup, ReplacementLineResult, ReplacementResumeState,
};
