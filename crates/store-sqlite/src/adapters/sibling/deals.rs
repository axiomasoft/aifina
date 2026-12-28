//! Shared SQL and primary-document operations on the host's receipt transaction.
use aifina_bridges::sibling::{
    deal::{self, DealInvoices, InvoiceRow, hidden, invalid},
    uuid_v7,
};
use aifina_docs::{storage, transaction::PrimaryTransaction};
use aifina_core::{
    DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney, canonicalize_jcs_string,
};
use aifina_org::{
    ExternalSystemCode,
    application::identity::{ExtIdentityLinkService, Registration},
    ports::IdentityRepository,
};
use aifina_ports::QueryPage;
use serde_json::{Value, json};
use aifina_tax::{
    adapters::{dispatch::verify_org, storage::failure},
    ports::TaxStorePort,
};

pub(super) fn uuid(v: &Value) -> Result<String, ProblemDetails> {
    uuid_v7(v["dealUuid"].as_str().unwrap_or_default())
        .map(|u| u.to_string())
        .map_err(|_| hidden())
}

pub(super) async fn require_deal(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    verify_org(db, ctx).await?;
    let links = db.rows("SELECT internal_id FROM ext_identity_link WHERE org_id=$1 AND external_system=$4
        AND entity_kind='deal' AND external_id=$2 AND COALESCE(valid_from,created_at)<=$3 AND (valid_to IS NULL OR valid_to>$3) LIMIT 2",
        vec![ctx.org_id.as_str().into(),id.into(),now.into(),super::external_system().into()]).await?;
    if links.len() != 1 {
        return Err(hidden());
    }
    Ok(())
}

/// Create a draft using the existing graph writer, then register its external identity.
pub async fn create<T: PrimaryTransaction + IdentityRepository>(
    repo: &mut T,
    ctx: &TenantCtx,
    body: &Value,
    key: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let deal = uuid(body)?;
    require_deal(&mut repo.data(), ctx, &deal, now).await?;
    let mut fields = body
        .as_object()
        .cloned()
        .ok_or_else(|| invalid("expected document form"))?;
    fields.remove("dealUuid");
    if body
        .pointer("/document/header/kind")
        .and_then(Value::as_str)
        != Some("UPD_503")
        || body
            .pointer("/renderData/form")
            .is_some_and(|v| !matches!(v.as_str(), Some("invoice" | "upd")))
    {
        return Err(invalid("expected an invoice or UPD 5.03"));
    }
    let raw = canonicalize_jcs_string(&fields).map_err(invalid)?;
    let result = aifina_docs::transaction::command(repo, ctx, storage::CREATE, &raw, key).await?;
    let saved: Value = serde_json::from_str(&result).map_err(failure)?;
    let doc: DocumentId = serde_json::from_value(saved["aggregateId"].clone()).map_err(failure)?;
    let registration = Registration {
        id: PrefixedUlid::generate("ext").map_err(failure)?,
        external_system: ExternalSystemCode::parse(&super::external_system()).map_err(invalid)?,
        entity_kind: "deal_document".into(),
        external_id: format!("{deal}/{doc}"),
        external_bigint_id: None,
        internal_id: doc.clone().into(),
        valid_from: now,
        valid_to: None,
    };
    ExtIdentityLinkService(repo)
        .register(ctx, registration, now)
        .await?;
    canonicalize_jcs_string(&json!({"invoiceId":doc,"aggregateId":doc})).map_err(failure)
}

const ROWS: &str = "SELECT d.id,d.number,d.status,d.doc_type,d.currency,CAST(d.total_minor AS TEXT) AS total_minor,CAST(d.total_tax_minor AS TEXT) AS total_tax_minor,
 (SELECT CAST(COALESCE(-SUM(l.delta_amount_minor),0) AS TEXT)
 FROM fin_open_item i JOIN fin_settlement_leg l ON l.org_id=i.org_id AND l.open_item_id=i.id
 JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id
 LEFT JOIN fin_settlement_batch original ON original.org_id=b.org_id AND original.id=b.reversal_of_batch_id
 WHERE i.org_id=d.org_id AND i.source_document_id=d.id AND i.currency=d.currency
 AND i.book_code='RSBU' AND i.item_kind='AR_INVOICE' AND COALESCE(original.batch_kind,b.batch_kind)='CLEARING') AS paid,
 (SELECT a.blob_ref FROM doc_archive_artifact a JOIN doc_archive_manifest m ON m.id=a.manifest_id AND m.org_id=a.org_id
 WHERE m.org_id=d.org_id AND m.document_id=d.id AND lower(a.filename) LIKE '%.pdf' ORDER BY a.id DESC LIMIT 1) AS pdf
 FROM doc_header d WHERE d.org_id=$1 AND d.id>$4
 AND ($5='*' OR replace(',' || $5 || ',', ',' || d.direction_id || ',', '') <> ',' || $5 || ',')
 AND EXISTS (SELECT 1 FROM ext_identity_link l WHERE l.org_id=d.org_id AND l.internal_id=d.id
 AND l.entity_kind='deal_document' AND l.external_system=$6 AND l.external_id=$2 || '/' || d.id
 AND COALESCE(l.valid_from,l.created_at)<=$3 AND (l.valid_to IS NULL OR l.valid_to>$3))
 ORDER BY d.id LIMIT 51";

/// Keyset page of visible register rows, with the same totals and form as the immutable print view.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    if key == deal::LIST_V1 {
        return super::deals_v1::list_v1(db, ctx, filters, now).await;
    }
    if key == deal::GET {
        return super::deals_v1::get_v1(db, ctx, filters, now).await;
    }
    if key == deal::GRID_WINDOW_VIEW {
        return super::deals_window::grid_window_v1(db, ctx, filters, now).await;
    }
    if key == deal::FORM_PREVIEW_VIEW {
        return super::deals_window::form_preview_v1(db, ctx, filters, now).await;
    }
    let deal = uuid(filters)?;
    require_deal(db, ctx, &deal, now).await?;
    if key == deal::BIND || key == deal::LINK_STATUS {
        return Ok(QueryPage {
            data: Value::Null,
            next_cursor: None,
        });
    }
    let cursor = filters["cursor"]
        .as_str()
        .map(DocumentId::parse)
        .transpose()
        .map_err(invalid)?;
    let mut rows = db
        .rows(
            ROWS,
            vec![
                ctx.org_id.as_str().into(),
                deal.as_str().into(),
                now.into(),
                cursor.as_ref().map_or("", DocumentId::as_str).into(),
                ctx.visible_direction_ids.as_str().into(),
                super::external_system().into(),
            ],
        )
        .await?;
    let more = rows.len() > 50;
    rows.truncate(50);
    let mut invoices = Vec::with_capacity(rows.len());
    for r in rows {
        let field = |k: &str| r.get(k).ok_or_else(|| failure(format!("missing {k}")));
        let id = field("id")?;
        let paid: i64 = field("paid")?.parse().map_err(failure)?;
        let (kind, gross, vat, sbp_qr_payload) =
            if r.get("doc_type").map(String::as_str) == Some("commercial_invoice_draft") {
                let currency = aifina_core::CurrencyCode::parse(field("currency")?).map_err(failure)?;
                let gross_minor: i64 = field("total_minor")?.parse().map_err(failure)?;
                let tax_minor: i64 = field("total_tax_minor")?.parse().map_err(failure)?;
                (
                    "commercial_invoice_draft".to_owned(),
                    WireMoney::new(gross_minor, currency),
                    WireMoney::new(tax_minor, currency),
                    None,
                )
            } else {
                let print =
                    crate::engines::primary_print::query(db, ctx, storage::PRINT, Some(id), now)
                        .await?
                        .data;
                let header = &print["document"]["header"];
                let gross: WireMoney =
                    serde_json::from_value(header["totals"]["gross"].clone()).map_err(failure)?;
                let vat: WireMoney =
                    serde_json::from_value(header["totals"]["vat"].clone()).map_err(failure)?;
                let kind = if print["renderData"]["form"] == "invoice" {
                    "INVOICE".into()
                } else {
                    serde_json::from_value(header["kind"].clone()).map_err(failure)?
                };
                let sbp = print
                    .pointer("/renderData/sbp")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                (kind, gross, vat, sbp)
            };
        let status = field("status")?.as_str();
        let status = match status {
            "POSTED" if paid > 0 && paid >= gross.minor => "PAID",
            "POSTED" if paid > 0 => "PARTIAL",
            s => s,
        };
        invoices.push(InvoiceRow {
            invoice_id: DocumentId::parse(id).map_err(failure)?,
            number: r.get("number").cloned().unwrap_or_default(),
            kind,
            status: status.into(),
            total_gross: gross,
            vat,
            paid: WireMoney::new(paid, gross.currency),
            vaulter_ref: r.get("pdf").cloned(),
            sbp_qr_payload,
        });
    }
    let next_cursor = invoices
        .last()
        .filter(|_| more)
        .map(|r| r.invoice_id.to_string());
    let data = DealInvoices {
        deal_uuid: uuid_v7(&deal)?,
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        invoices,
        next_cursor: next_cursor.clone(),
    };
    Ok(QueryPage {
        data: serde_json::to_value(data).map_err(failure)?,
        next_cursor,
    })
}

use crate::standalone_db_opener::SqliteLifecycleHost;
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use rusqlite::{OptionalExtension, params};

/// Standalone sibling CQRS on the same writer that admitted the token.
pub struct LocalDeals<'a>(pub &'a SqliteLifecycleHost, pub i64);

impl SemanticQuery for LocalDeals<'_> {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            if !matches!(
                q.view_key.as_str(),
                deal::BIND
                    | deal::LINK_STATUS
                    | deal::LIST
                    | deal::LIST_V1
                    | deal::GET
                    | deal::GRID_WINDOW_VIEW
                    | deal::FORM_PREVIEW_VIEW
                    | crate::adapters::catering::DELTA
                    | crate::adapters::catering::STATUS
            ) {
                return Err(hidden());
            }
            let tx = self.0.begin_immediate_write().await.map_err(failure)?;
            let page = crate::adapters::tax::query(
                tx.conn().map_err(failure)?,
                ctx,
                &q.view_key,
                &q.filters,
                self.1,
            )?;
            tx.commit().map_err(failure)?;
            Ok(page)
        })
    }
}
fn receipt(
    db: &rusqlite::Connection,
    org: &str,
    key: &str,
    hash: &str,
) -> Result<Option<CommandReceipt>, ProblemDetails> {
    let stored=db.query_row("SELECT command_type,payload_sha256,result_json FROM cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
                params![org,key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).optional().map_err(failure)?;
    if let Some((kind, previous, raw)) = stored {
        if kind != deal::CREATE || hash != previous {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.fingerprint_mismatch",
                "key already bound to another command",
            )
            .with_status(409));
        }
        let mut receipt: CommandReceipt =
            serde_json::from_str(&raw.ok_or_else(|| failure("missing committed receipt"))?)
                .map_err(failure)?;
        receipt.idempotency_replayed = true;
        return Ok(Some(receipt));
    }
    Ok(None)
}
impl LocalDeals<'_> {
    /// Probe before the licensing barrier. The write repeats the lookup under BEGIN IMMEDIATE.
    pub async fn replay(
        &self,
        ctx: &TenantCtx,
        key: &str,
        hash: &str,
    ) -> Result<Option<CommandReceipt>, ProblemDetails> {
        let tx = self.0.begin_immediate_write().await.map_err(failure)?;
        receipt(tx.conn().map_err(failure)?, ctx.org_id.as_str(), key, hash)
    }
}
/// A standalone write uses the same canonical HTTP fingerprint as the PG receipt.
pub struct LocalCommand<'a>(pub LocalDeals<'a>, pub &'a str);

use crate::standalone_db_opener::LocalImmediateTx;
use aifina_ports::{OutboxEvent, OutboxPort};
use std::sync::Mutex;

struct BoundOutbox(Mutex<LocalImmediateTx>);
impl OutboxPort for BoundOutbox {
    fn enqueue_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: OutboxEvent,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            if ctx.org_id != event.org_id {
                return Err(hidden());
            }
            self.0.lock().map_err(failure)?.conn().map_err(failure)?.execute(
                "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES(?1,?2,?3,?4,'PENDING',?5,?5)",
                params![event.event_id.as_str(),event.org_id.as_str(),event.topic,event.payload_jcs,event.occurred_at_utc_ms]).map_err(failure)?;
            Ok(())
        })
    }
}
impl CommandBus for LocalCommand<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if cmd.command_key != deal::CREATE {
                return Err(hidden());
            }
            let Self(LocalDeals(host, now), hash) = self;
            let tx = host.begin_immediate_write().await.map_err(failure)?;
            let db = tx.conn().map_err(failure)?;
            let org = ctx.org_id.as_str();
            let key = &cmd.idempotency_key;
            if let Some(receipt) = receipt(db, org, key, hash)? {
                return Ok(receipt);
            }
            let raw =
                crate::adapters::tax::command(db, ctx, deal::CREATE, &cmd.payload, key, *now)?;
            let receipt = CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                idempotency_replayed: false,
                status_code: 201,
                data: serde_json::from_str(&raw).map_err(failure)?,
            };
            db.execute("INSERT INTO cmd_receipt(org_id,id,created_at,updated_at,command_type,idempotency_key,payload_sha256,status,status_code,result_json) VALUES(?1,?2,?3,?3,?4,?5,?6,'COMPLETED',201,?7)",
                params![org,receipt.cmd_receipt_id.as_str(),now,deal::CREATE,key,hash,canonicalize_jcs_string(&receipt).map_err(failure)?]).map_err(failure)?;
            let outbox = BoundOutbox(Mutex::new(tx));
            outbox
                .enqueue_event(
                    ctx,
                    OutboxEvent {
                        event_id: receipt.cmd_receipt_id.clone().into(),
                        org_id: ctx.org_id.clone(),
                        topic: deal::CREATE.into(),
                        payload_jcs: raw,
                        occurred_at_utc_ms: *now,
                    },
                )
                .await?;
            outbox
                .0
                .into_inner()
                .map_err(failure)?
                .commit()
                .map_err(failure)?;
            Ok(receipt)
        })
    }
}
