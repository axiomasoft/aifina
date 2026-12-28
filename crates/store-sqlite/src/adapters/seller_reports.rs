//! Seller report commands shared by the standalone and routed tenant transactions.
mod eaeu;
mod eaeu_submit;
#[cfg(test)]
mod eaeu_tests;
#[cfg(any(test, feature = "posting-test-fixtures"))]
#[path = "../../tests/seller_reports/gateway.rs"]
pub mod gateway;
mod list;
pub(super) use list::{LIST, list};
mod payout;
mod reward_period;
mod rows;
pub use rows::{SourcePage, SourcePageBus};
#[cfg(test)]
#[path = "../../tests/seller_reports/signed_deltas.rs"]
mod signed_deltas;
mod stock_posting;
mod tax_posting;
#[cfg(test)]
mod tax_tests;
#[cfg(test)]
mod tests;

use super::stock_storage::{field, one};
use crate::engines::bank::statement::StatementStore;
use aifina_config_marketplaces::{
    invalid,
    reconciliation::reconcile_report,
    report::{Controls, ReportLine},
    require,
};
use futures_util::FutureExt;
use aifina_core::{
    BusinessDate, DateRange, DocumentId, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx,
    WireMoney, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ledger::{
    application::red_storno_service::{RedStornoService, ReverseCommand},
    domain::journal::PostingGroup,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use aifina_tax::{
    adapters::{dispatch::verify_org, storage::failure},
    ports::{Param, TaxStorePort},
};

/// Transaction-bound seller writer shared by SQLite and PostgreSQL dispatchers.
#[expect(async_fn_in_trait, reason = "transaction-local seller writer")]
pub trait SellerWriter: StatementStore + super::stock::StockWriter {
    /// Read immutable signed archive bytes for an active installed tax pack.
    async fn pack_bytes(&mut self, org: &str, pack: &str) -> Result<Vec<u8>>;
    /// Seal a balanced posting group in the current transaction and return its statutory entry ID.
    async fn seal_journal(
        &mut self,
        ctx: &TenantCtx,
        group: PostingGroup,
        key: &str,
        now: i64,
    ) -> Result<JournalEntryId>;
    /// Commit a red reversal of an existing sealed journal in the current transaction.
    async fn reverse_journal(
        &mut self,
        ctx: &TenantCtx,
        cmd: ReverseCommand,
        key: &str,
        now: i64,
    ) -> Result<JournalEntryId>;
}

impl SellerWriter for super::tax::transaction::Transaction<'_> {
    async fn pack_bytes(&mut self, org: &str, pack: &str) -> Result<Vec<u8>> {
        self.0
            .query_row(
                "SELECT pack_bytes FROM tax_pack_install WHERE org_id=?1 AND id=?2",
                [org, pack],
                |r| r.get(0),
            )
            .map_err(failure)
    }
    async fn seal_journal(
        &mut self,
        ctx: &TenantCtx,
        group: PostingGroup,
        key: &str,
        now: i64,
    ) -> Result<JournalEntryId> {
        let sealed = super::journal::commit_document(self.0, ctx, group, key, now)
            .now_or_never()
            .ok_or_else(|| failure("SQLite journal commit yielded"))??;
        sealed
            .identities
            .into_iter()
            .next()
            .map(|i| i.id)
            .ok_or_else(|| failure("missing statutory journal"))
    }
    async fn reverse_journal(
        &mut self,
        ctx: &TenantCtx,
        cmd: ReverseCommand,
        key: &str,
        now: i64,
    ) -> Result<JournalEntryId> {
        let mut repo = super::journal::Repository {
            conn: self.0,
            ctx,
            now,
            soft_override: false,
            request_hash: jcs_sha256_hex(&cmd).map_err(failure)?,
            key,
        };
        let sealed = RedStornoService::reverse(&mut repo, cmd, now)
            .now_or_never()
            .ok_or_else(|| failure("SQLite journal reversal yielded"))??;
        sealed
            .identities
            .into_iter()
            .next()
            .map(|i| i.id)
            .ok_or_else(|| failure("missing reversal journal"))
    }
}

type Row = BTreeMap<String, String>;
type Result<T> = std::result::Result<T, ProblemDetails>;
macro_rules! bind {
    ($($v:expr),* $(,)?) => { vec![$(Param::from($v)),*] };
}
use bind;
const STAGE: &str = "sellers.report.stage";
const POST: &str = "sellers.report.post";
const PAYOUT: &str = "sellers.payout.reconcile";
pub(super) const GET: &str = "sellers.report.get";

/// Capability required by the seller writer, shared by both dispatchers.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        STAGE => Some("sellers.report.ingest_stage"),
        POST | PAYOUT => Some("sellers.report.post"),
        _ => eaeu::ability(key),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Selection {
    cabinet_id: PrefixedUlid,
    external_report_id: String,
}
impl Selection {
    fn args(&self, ctx: &TenantCtx) -> Vec<Param> {
        vec![
            ctx.org_id.as_str().into(),
            self.cabinet_id.as_str().into(),
            self.external_report_id.as_str().into(),
        ]
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Batch {
    controls: Controls,
    custody_ref: String,
    custody_sha256: String,
    cursor: String,
    batch_index: i64,
    page_acknowledged: bool,
    next_cursor: Option<String>,
    complete: bool,
    #[serde(default)]
    lines: Vec<ReportLine>,
}

const HEADER:&str="SELECT r.id,r.posting_status,r.currency,r.document_id,r.journal_entry_id,r.custody_ref,
    r.page_cursor,r.next_cursor,CAST(r.batch_index AS TEXT) AS batch_index,
    CASE WHEN r.complete THEN 'yes' ELSE 'no' END AS complete,
    CASE WHEN r.page_acknowledged THEN 'yes' ELSE 'no' END AS acknowledged,
    r.period_start,r.period_end,r.payout_due_on,r.diagnostic_jcs,
    CAST(r.control_for_pay_minor AS TEXT) AS control,CAST(r.bank_payout_minor AS TEXT) AS expected,
    CAST(r.calculated_lines_net_minor AS TEXT) AS calculated,CAST(r.reconciliation_delta_minor AS TEXT) AS delta,
    c.profile,c.contract_id,c.payer_identifier,c.calendar_jcs,c.fbo_warehouse_id,c.fbs_warehouse_id
    FROM mkt_seller_report r JOIN mkt_seller_account c ON c.org_id=r.org_id AND c.id=r.seller_cabinet_id
    WHERE r.org_id=$1 AND c.id=$2 AND r.external_report_id=$3";

/// Execute on the already admitted writer's transaction. The caller owns its receipt and commit.
pub async fn command(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    receipt: &str,
    now: i64,
) -> Result<String> {
    verify_org(db, ctx).await?;
    if eaeu::ability(key).is_some() {
        return eaeu::dispatch(db, ctx, key, payload, now).await;
    }
    let sel: Selection = serde_json::from_value(payload.clone()).map_err(invalid)?;
    let lock = jcs_sha256_hex(&(&sel.cabinet_id, &sel.external_report_id)).map_err(invalid)?;
    db.lock(ctx.org_id.as_str(), &lock).await?;
    if key == STAGE {
        stage(db, ctx, &sel, payload, receipt).await?;
    }
    let h = one(db, HEADER, sel.args(ctx)).await?;
    match key {
        POST => {
            rows::post(db, ctx, &sel, &h, payload, receipt, now).await?;
            let after = one(db, HEADER, sel.args(ctx)).await?;
            if h["posting_status"] != "POSTED"
                && after["posting_status"] == "POSTED"
                && payload.get("filingUnitId").is_some()
            {
                stock_posting::recognize_lots(db, ctx, &after, now).await?;
            }
            if after["complete"] == "yes" && after["posting_status"] != "BLOCKED_DELTA_MISMATCH" {
                eaeu::route_report_lines(db, ctx, &after, payload, now).await?;
            }
        }
        PAYOUT => payout::link(db, ctx, &sel, &h, payload).await?,
        STAGE => (),
        _ => return Err(invalid("unknown seller command")),
    }
    let saved = one(db, HEADER, sel.args(ctx)).await?;
    let mut result = summary(&saved)?;
    if key == PAYOUT {
        let balance = payout::balance(db, ctx, &saved, now).await?;
        payout::notify(db, ctx, &sel, &saved, &balance, now).await?;
        result["payout"] = balance;
    }
    canonicalize_jcs_string(&result).map_err(invalid)
}

async fn stage(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sel: &Selection,
    payload: &Value,
    receipt: &str,
) -> Result<()> {
    let b: Batch = serde_json::from_value(payload.clone()).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let cab = sel.cabinet_id.as_str();
    let source_key = (
        &ctx.org_id,
        &sel.cabinet_id,
        &sel.external_report_id,
        &b.cursor,
        &b.custody_sha256,
    );
    require(
        b.batch_index >= 0
            && receipt == jcs_sha256_hex(&(source_key, b.batch_index)).map_err(invalid)?,
        "incorrect batch receipt key",
    )?;
    let blob = aifina_ports::CustodyBlobRef(b.custody_ref.clone());
    require(
        crate::local_vault_cas_adapter::parse_vault_sha256_uri(&blob)? == b.custody_sha256,
        "invalid custody digest",
    )?;
    require(
        b.complete == (b.page_acknowledged && b.next_cursor.is_none())
            && payload.get("nextCursor").is_some() == b.page_acknowledged
            && (b.complete || !b.lines.is_empty())
            && b.lines.len() <= 500
            && (b.page_acknowledged || b.lines.len() == 500),
        "invalid page checkpoint",
    )?;
    let mut unsigned = payload.clone();
    let sig = unsigned
        .as_object_mut()
        .and_then(|o| o.remove("sourceSignature"))
        .ok_or_else(|| invalid("missing source signature"))?;
    let proof: SourcePage =
        serde_json::from_value(unsigned["verifiedSource"].clone()).map_err(invalid)?;
    let doc = &proof.document_id;
    let r = one(
        db,
        "SELECT c.source_verifying_key FROM mkt_seller_account c
        JOIN doc_header d ON d.org_id=c.org_id AND d.contract_id=c.contract_id
        WHERE c.org_id=$1 AND c.id=$2 AND d.id=$3 AND d.currency=$4",
        vec![
            org.into(),
            cab.into(),
            doc.as_str().into(),
            b.controls.for_pay.currency.as_str().into(),
        ],
    )
    .await?;
    let key = aifina_licensing::decode_ed25519_verifying_key_b64(&r["source_verifying_key"])?;
    let sig = hex::decode(sig.as_str().unwrap_or_default()).map_err(invalid)?;
    key.verify_strict(
        &rows::signed_bytes(ctx, receipt, &unsigned)?,
        &ed25519_dalek::Signature::from_slice(&sig).map_err(invalid)?,
    )
    .map_err(|_| invalid("unverified cabinet source").with_status(403))?;
    require(
        proof.custody_sha256 == b.custody_sha256 && proof.identities.len() == b.lines.len(),
        "source digest or identity count differs",
    )?;
    let control = b.controls.for_pay;
    let expected = b
        .controls
        .bank_payout
        .minor_in(control.currency)
        .map_err(invalid)?;
    db.execute("INSERT INTO mkt_seller_report(org_id,id,seller_cabinet_id,external_report_id,document_id,
        period_start,period_end,payout_due_on,currency,control_for_pay_minor,bank_payout_minor,calculated_lines_net_minor,
        reconciliation_delta_minor,posting_status,custody_ref,page_cursor,batch_index,page_acknowledged,complete)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,0,$10,'INGESTED',$12,$13,-1,FALSE,FALSE)
        ON CONFLICT(org_id,seller_cabinet_id,external_report_id) DO NOTHING",
        vec![org.into(),PrefixedUlid::generate("rpt").map_err(invalid)?.to_string().into(),cab.into(),sel.external_report_id.as_str().into(),doc.as_str().into(),
        proof.period.start().to_string().into(),proof.period.end().to_string().into(),proof.payout_due_on.to_string().into(),control.currency.as_str().into(),
        control.minor.into(),expected.into(),b.custody_ref.as_str().into(),b.cursor.as_str().into()]).await?;
    let h = one(db, HEADER, sel.args(ctx)).await?;
    let consistent = h["document_id"] == doc.as_str()
        && h["period_start"] == proof.period.start().to_string()
        && h["period_end"] == proof.period.end().to_string()
        && h["payout_due_on"] == proof.payout_due_on.to_string()
        && h["currency"] == control.currency.as_str()
        && field::<i64>(&h, "control")? == control.minor
        && field::<i64>(&h, "expected")? == expected;
    if !consistent {
        return Err(invalid("report economics changed").with_status(409));
    }
    let finished = h["complete"] == "yes";
    let advance = if finished {
        false
    } else {
        let index: i64 = field(&h, "batch_index")?;
        if index == -1 {
            b.batch_index == 0 && proof.previous_next_cursor.is_none()
        } else if h["acknowledged"] == "yes" {
            b.batch_index == 0
                && proof.previous_next_cursor.as_ref() == h.get("next_cursor")
                && h["page_cursor"] != b.cursor
        } else {
            h["page_cursor"] == b.cursor
                && h["custody_ref"] == b.custody_ref
                && index.checked_add(1) == Some(b.batch_index)
        }
    };
    require(
        advance || finished || !b.lines.is_empty(),
        "empty page out of order",
    )?;
    for (line, parts) in b.lines.iter().zip(&proof.identities) {
        rows::save(db, ctx, sel, &h, line, parts, advance).await?;
    }
    if !advance {
        return Ok(());
    }
    let decision = rows::totals(db, org, &h).await?;
    let blocked = b.complete && !decision.allows_posting();
    let status = if blocked {
        "BLOCKED_DELTA_MISMATCH"
    } else {
        "INGESTED"
    };
    let diag = if blocked {
        let problem = invalid("Report control differs from the persisted net.")
            .with_status(409)
            .with_hint("Review the retained source and its deduction codes before posting.");
        canonicalize_jcs_string(&json!({"problem":problem,"retentionCode":proof.retention_code.unwrap_or_else(||"UNCLASSIFIED_DEDUCTION".into())})).map_err(invalid)?
    } else {
        String::new()
    };
    db.execute("UPDATE mkt_seller_report SET calculated_lines_net_minor=$3,reconciliation_delta_minor=$4,posting_status=$5,
        diagnostic_jcs=NULLIF($6,''),custody_ref=$7,page_cursor=$8,batch_index=$9,page_acknowledged=$10,
        next_cursor=CASE WHEN $10 THEN NULLIF($11,'') ELSE next_cursor END,complete=$12 WHERE org_id=$1 AND id=$2",
        vec![org.into(),h["id"].as_str().into(),decision.calculated.minor.into(),decision.delta.minor.into(),status.into(),diag.into(),
        b.custody_ref.into(),b.cursor.into(),b.batch_index.into(),Param::Bool(b.page_acknowledged),b.next_cursor.unwrap_or_default().into(),Param::Bool(b.complete)]).await?;
    Ok(())
}

fn amount(h: &Row, key: &str) -> Result<WireMoney> {
    Ok(WireMoney::new(field(h, key)?, field(h, "currency")?))
}
fn summary(h: &Row) -> Result<Value> {
    let diagnostic: Option<Value> = h
        .get("diagnostic_jcs")
        .map(|s| serde_json::from_str(s))
        .transpose()
        .map_err(invalid)?;
    Ok(
        json!({"aggregateId":h["id"],"postingStatus":h["posting_status"],"controlForPay":amount(h,"control")?,
        "calculatedLinesNet":amount(h,"calculated")?,"reconciliationDelta":amount(h,"delta")?,"diagnostic":diagnostic,
        "documentId":h["document_id"],"journalEntryId":h.get("journal_entry_id"),"period":{"start":h["period_start"],"end":h["period_end"]},
        "pageAcknowledged":h["acknowledged"]=="yes","nextCursor":h.get("next_cursor"),"complete":h["complete"]=="yes"}),
    )
}
pub(super) async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<aifina_ports::QueryPage> {
    verify_org(db, ctx).await?;
    let sel: Selection = serde_json::from_value(filters.clone()).map_err(invalid)?;
    let h = one(db, HEADER, sel.args(ctx)).await?;
    let mut data = summary(&h)?;
    data["lines"] = rows::lines(db, ctx.org_id.as_str(), &h["id"]).await?;
    data["payout"] = payout::balance(db, ctx, &h, now).await?;
    data["notifications"]=json!(db.rows("SELECT id,reason,status,CAST(payload AS TEXT) AS payload FROM sync_inbox
      WHERE org_id=$1 AND item_type='DISCREPANCY_ALERT' AND json(payload) ->> 'reportId'=$2 AND json(payload) ->> 'cabinetId'=$3 ORDER BY reason",
      bind![ctx.org_id.as_str(),h["id"].as_str(),sel.cabinet_id.as_str()]).await?.into_iter().map(|r| -> Result<_> {
        let mut alert:Value=serde_json::from_str(&r["payload"]).map_err(invalid)?;
        alert["receiptId"]=json!(r["id"]);
        alert["status"]=json!(r["status"]);
        Ok(alert)
      }).collect::<Result<Vec<_>>>()?);
    data["rewardPeriods"] =
        reward_period::list(db, ctx.org_id.as_str(), sel.cabinet_id.as_str()).await?;
    let (eaeu_queue, vat_zero_tracker) =
        eaeu::report_projection(db, ctx.org_id.as_str(), &h["id"]).await?;
    data["eaeuQueue"] = eaeu_queue;
    data["vatZeroTracker"] = vat_zero_tracker;
    Ok(aifina_ports::QueryPage {
        data,
        next_cursor: None,
    })
}
