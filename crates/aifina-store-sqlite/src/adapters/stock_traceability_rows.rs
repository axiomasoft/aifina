//! Tenant-scoped facts for marked stock on the current warehouse transaction.
use super::{
    hitl::invalid,
    stock::Execution,
    stock_reconciliation::conflict,
    stock_reconciliation_rows::Result,
    stock_storage::{field, new_id, one},
};
use aifina_config_trade::marking::DayKind;
use aifina_core::*;
use aifina_pack_ru_connector::trade_traceability::{
    self as trade, Evidence, Profile, WithdrawalTask,
};
use aifina_stock::{Pool, PostingPlan};
use aifina_tax::ports::TaxStorePort;
use serde::Serialize;
use std::collections::BTreeMap;

pub(super) async fn profile(db: &mut impl TaxStorePort, org: &OrgId) -> Result<Profile> {
    let sql = "SELECT settings FROM core_organization WHERE id=$1";
    let row = one(db, sql, vec![org.as_str().into()]).await?;
    Profile::from_settings(&row["settings"])
}
pub(super) async fn event(
    db: &mut impl TaxStorePort,
    run: &Execution<'_>,
    id: &PrefixedUlid,
    topic: &str,
    data: &impl Serialize,
) -> Result<()> {
    db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)",
        vec![id.as_str().into(),run.ctx.org_id.as_str().into(),topic.into(),canonicalize_jcs_string(data).map_err(invalid)?.into(),run.now.into()]).await?;
    Ok(())
}
pub(super) const TASK: &str = "SellerWithdrawalTask";
pub(super) async fn task(
    db: &mut impl TaxStorePort,
    org: &OrgId,
    id: &PrefixedUlid,
) -> Result<WithdrawalTask> {
    let sql = "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND event_id=$2 AND topic=$3";
    let args = vec![org.as_str().into(), id.as_str().into(), TASK.into()];
    let r = one(db, sql, args).await?;
    serde_json::from_str(&r["payload_jcs"]).map_err(invalid)
}
pub(super) async fn calendar(
    db: &mut impl TaxStorePort,
    id: Option<&PrefixedUlid>,
    date: BusinessDate,
    now: i64,
) -> Result<BTreeMap<BusinessDate, DayKind>> {
    let id = id.ok_or_else(|| invalid("organization calendar required"))?;
    db.rows("SELECT cal_date,day_kind FROM ref_production_calendar WHERE jurisdiction_id=$1 AND cal_date>$2 AND valid_from<=cal_date AND (valid_to IS NULL OR valid_to>cal_date) AND recorded_at<=$3 AND (superseded_at IS NULL OR superseded_at>$3) ORDER BY cal_date",
        vec![id.as_str().into(),date.to_string().into(),now.into()]).await?.iter().map(|r|Ok((field(r,"cal_date")?,match r["day_kind"].as_str(){
            "WORKING"=>DayKind::Working,"SHORTENED"=>DayKind::Shortened,"HOLIDAY"|"WEEKEND"|"NON_WORKING"=>DayKind::NonWorking,_=>return Err(invalid("unknown calendar day"))
        }))).collect()
}
pub(super) async fn agent_account(
    db: &mut impl TaxStorePort,
    p: &Pool,
    profile: &Profile,
) -> Result<AccountId> {
    let [dr, cr] = profile.transfer_roles()?;
    let org = p.position.org.as_str();
    let r=one(db,"SELECT d.id FROM fin_account d JOIN fin_account c ON c.org_id=d.org_id AND c.currency=d.currency WHERE d.org_id=$1 AND c.id=$2 AND c.code=$3 AND d.code=$4 AND d.id<>c.id AND d.book_scope='RSBU' AND c.book_scope='RSBU'",
        vec![org.into(),p.account.as_str().into(),cr[0].as_str().into(),dr[0].as_str().into()]).await?;
    field(&r, "id")
}
pub(super) struct Source {
    pub doc: DocumentId,
    pub line: PrefixedUlid,
    pub date: BusinessDate,
    pub net: Money,
}
impl Source {
    pub(super) async fn load(
        db: &mut impl TaxStorePort,
        plan: &PostingPlan,
        e: &Evidence,
        writeoff: bool,
    ) -> Result<Self> {
        let m = &plan.movements[0];
        let doc = if writeoff {
            e.document_id
                .clone()
                .ok_or_else(|| invalid("stocktake fiscal document required"))?
        } else {
            DocumentId::parse(m.basis.as_str()).map_err(invalid)?
        };
        let line = e
            .line_id
            .clone()
            .ok_or_else(|| invalid("traceable source line required"))?;
        let r=one(db,"SELECT d.economic_date,d.currency,CAST(l.amount_minor AS TEXT) AS net FROM doc_header d JOIN doc_line l ON l.org_id=d.org_id AND l.document_id=d.id WHERE d.org_id=$1 AND d.id=$2 AND l.id=$3 AND l.product_ref=$4 AND CAST(l.qty_scaled11 AS TEXT)=$5 AND d.status='POSTED'",
            vec![m.position.org.as_str().into(),doc.as_str().into(),line.as_str().into(),m.position.variant.as_str().into(),(i128::from(m.qty.0).abs()*(QtyScaled11::SCALE/i128::from(QtyMicro::SCALE))).to_string().into()]).await?;
        Ok(Self {
            doc,
            line,
            date: field(&r, "economic_date")?,
            net: Money::new(field(&r, "net")?, field(&r, "currency")?).map_err(invalid)?,
        })
    }
    pub(super) async fn fiscal(
        &self,
        db: &mut impl TaxStorePort,
        key: &str,
        profile: &Profile,
        e: &Evidence,
        plan: &PostingPlan,
    ) -> Result<()> {
        let m = &plan.movements[0];
        let org = m.position.org.as_str();
        let mut shares = BTreeMap::new();
        if key == "inventory.receive" {
            let b = e
                .batch
                .as_ref()
                .ok_or_else(|| invalid("customs batch required"))?;
            let lot = &plan.created[0];
            let id = new_id("bat")?;
            db.execute("INSERT INTO inv_customs_batch(org_id,id,root_lot_id,rnpt,commodity_code,origin,ex_vat_minor,currency) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
                vec![org.into(),id.as_str().into(),lot.origin.root.as_str().into(),b.rnpt.as_str().into(),b.commodity_code.as_str().into(),b.origin.as_str().into(),self.net.minor.into(),self.net.currency.as_str().into()]).await?;
            shares.insert(lot.origin.root.clone(), m.qty.0);
        } else {
            for c in &plan.consumptions {
                let lot = plan
                    .updated
                    .iter()
                    .find(|l| l.id == c.lot)
                    .ok_or_else(|| invalid("missing consumed lot"))?;
                let q = shares.entry(lot.origin.root.clone()).or_insert(0i64);
                *q = q
                    .checked_add(c.released.qty.0)
                    .ok_or_else(|| invalid("share quantity overflow"))?;
            }
        }
        for (root, qty) in shares {
            let r=one(db,"SELECT b.id,b.rnpt,b.origin,b.commodity_code,b.currency,CAST(b.ex_vat_minor-COALESCE(SUM(e.ex_vat_minor),0) AS TEXT) AS remaining,CAST(l.orig_qty_micro-COALESCE(SUM(e.qty_micro),0) AS TEXT) AS qty
                FROM inv_customs_batch b JOIN inv_cost_lot_state l ON l.org_id=b.org_id AND l.id=b.root_lot_id AND l.trace_ref=b.rnpt LEFT JOIN inv_rnpt_report_entry e ON e.org_id=b.org_id AND e.batch_id=b.id AND e.operation_kind IN ('TAXABLE_SALE','WRITE_OFF')
                WHERE b.org_id=$1 AND b.root_lot_id=$2 GROUP BY b.id,b.rnpt,b.origin,b.commodity_code,b.currency,b.ex_vat_minor,l.orig_qty_micro",vec![org.into(),root.as_str().into()]).await?;
            let batch=serde_json::from_value(serde_json::json!({"rnpt":r["rnpt"],"origin":r["origin"],"commodity_code":r["commodity_code"]})).map_err(invalid)?;
            let qty_left = field(&r, "qty")?;
            let minor = trade::ex_vat_share(field(&r, "remaining")?, qty_left, qty)?;
            let cost = Money::new(minor, field(&r, "currency")?).map_err(invalid)?;
            let (operation, dest) =
                trade::destination(profile, self.date, key, e.import, &batch, cost)?;
            let n=db.execute("INSERT INTO inv_rnpt_report_entry(org_id,id,basis_operation_id,document_id,line_id,batch_id,operation_kind,destination,qty_micro,ex_vat_minor) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT(org_id,basis_operation_id,line_id,batch_id) DO NOTHING",
                vec![org.into(),new_id("rpt")?.as_str().into(),m.basis.as_str().into(),self.doc.as_str().into(),self.line.as_str().into(),r["id"].as_str().into(),operation.into(),dest.into(),qty.into(),minor.into()]).await?;
            if n != 1 {
                return Err(conflict("fiscal source already posted"));
            }
        }
        Ok(())
    }
}
