//! Apply physical marking and customs facts from the valued posting plan.
use super::{
    hitl::invalid,
    stock::{Execution, Posted, StockWriter},
    stock_reconciliation::conflict,
    stock_reconciliation_rows::Result,
    stock_storage::{field, new_id, one},
    stock_traceability_rows::{self as rows, Source},
};
use aifina_config_trade::{gs1::valid_sscc, marking::*, stocktake};
use aifina_core::*;
use aifina_pack_ru_connector::{
    trade_traceability::{Evidence, Profile, WithdrawalTask, scan_required, scans},
    upd_503_ukd_502::agent_title,
};
use aifina_stock::{Custody, PostingPlan};
use aifina_tax::ports::TaxStorePort;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const PREPARE: &str = "inventory.shipment.prepare";
pub(super) const GET: &str = "inventory.traceability.get";
pub(super) const RECEIPT: &str = "inventory.withdrawal.receipt";

pub(super) fn split(raw: &str) -> Result<(Value, Evidence)> {
    let mut body: serde_json::Map<String, Value> = serde_json::from_str(raw).map_err(invalid)?;
    let evidence = body
        .remove("traceability")
        .map(serde_json::from_value)
        .transpose()
        .map_err(invalid)?
        .unwrap_or_default();
    Ok((Value::Object(body), evidence))
}
async fn receive(db: &mut impl TaxStorePort, e: &Evidence, plan: &PostingPlan) -> Result<()> {
    let lot = &plan.created[0];
    let pos = &lot.pool.position;
    let org = pos.org.as_str();
    let container = e.sscc.as_deref().unwrap_or_default();
    if let Some(sscc) = &e.sscc {
        if !valid_sscc(sscc) {
            return Err(invalid("invalid SSCC"));
        }
        db.execute("INSERT INTO inv_sscc_container(org_id,id,sscc) VALUES($1,$2,$3) ON CONFLICT(org_id,sscc) DO NOTHING",vec![org.into(),new_id("box")?.as_str().into(),sscc.as_str().into()]).await?;
    }
    for (id, scan) in scans(e, lot.origin.initial.qty.0)? {
        let n=db.execute("INSERT INTO inv_marking_unit(org_id,id,kiz_sgtin,kiz_full_gs1,container_id,warehouse_id,item_variant_id,cost_lot_id,kiz_state) VALUES($1,$2,$3,$4,(SELECT id FROM inv_sscc_container WHERE org_id=$1 AND sscc=$5),$6,$7,$8,'IN_STOCK') ON CONFLICT(org_id,kiz_sgtin) DO NOTHING",
            vec![org.into(),new_id("kiz")?.as_str().into(),id.into(),scan.into(),container.into(),pos.warehouse.as_str().into(),pos.variant.as_str().into(),lot.id.as_str().into()]).await?;
        if n != 1 {
            return Err(conflict("unit already accepted"));
        }
    }
    Ok(())
}
pub(super) async fn confirm_receipt(
    db: &mut impl StockWriter,
    run: &Execution<'_>,
    raw: &str,
) -> Result<Posted> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Receipt {
        task_id: PrefixedUlid,
        signature: String,
    }
    let r: Receipt = serde_json::from_str(raw).map_err(invalid)?;
    let org = &run.ctx.org_id;
    let task = rows::task(db, org, &r.task_id).await?;
    rows::profile(db, org)
        .await?
        .confirm(org, RECEIPT, &task, Some(&r.signature))?;
    for unit in &task.units {
        let n=db.execute("UPDATE inv_marking_unit SET kiz_state='WITHDRAWN_SOLD' WHERE org_id=$1 AND kiz_sgtin=$2 AND kiz_state='FBS_WITHDRAWAL_PENDING'",vec![org.as_str().into(),unit.as_str().into()]).await?;
        if n != 1 {
            return Err(conflict("unit no longer pending"));
        }
    }
    let data = json!({"taskId":task.id,"signature":r.signature});
    rows::event(db, run, &new_id("evt")?, "WithdrawalConfirmed", &data).await?;
    Posted::receipt(task.id)
}

pub(super) async fn apply(
    db: &mut impl StockWriter,
    run: &Execution<'_>,
    key: &str,
    profile: &Profile,
    e: &Evidence,
    plan: &PostingPlan,
) -> Result<Option<PrefixedUlid>> {
    let m = &plan.movements[0];
    let pos = &m.position;
    let org = &pos.org;
    let default = Default::default();
    let sku = profile.skus.get(&pos.variant).unwrap_or(&default);
    let (marked, customs) = (sku.marked, sku.customs);
    // Historical tracked layers must fail closed if configuration was removed.
    for lot in &plan.updated {
        let flags=one(db,"SELECT CASE WHEN EXISTS(SELECT 1 FROM inv_marking_unit WHERE org_id=$1 AND cost_lot_id=$2) THEN 'yes' END AS marked,CASE WHEN EXISTS(SELECT 1 FROM inv_customs_batch WHERE org_id=$1 AND root_lot_id=$3) THEN 'yes' END AS customs",
            vec![org.as_str().into(),lot.id.as_str().into(),lot.origin.root.as_str().into()]).await?;
        if (!marked && flags.contains_key("marked")) || (!customs && flags.contains_key("customs"))
        {
            return Err(conflict("tracking policy differs from stored inventory"));
        }
    }
    if !(marked || customs) {
        if key == PREPARE || e.line_id.is_some() || !e.scans.is_empty() || e.batch.is_some() {
            return Err(invalid("item has no traceability profile"));
        }
        return Ok(None);
    }
    if !marked && (!e.scans.is_empty() || e.sscc.is_some())
        || e.batch.is_some() && (!customs || key != "inventory.receive")
    {
        return Err(invalid("unexpected receipt evidence"));
    }

    if marked
        && e.scans.is_empty()
        && (key == PREPARE || (key == "inventory.issue" && sku.channel()? != Channel::Fbo))
    {
        return Err(scan_required());
    }
    let source = Source::load(db, plan, e, key == stocktake::APPROVE).await?;
    if let Some(root) = plan.created.first().filter(|l| l.id == l.origin.root)
        && (!plan.updated.is_empty() || root.pool.currency != source.net.currency)
    {
        return Err(invalid("receipt currency or remaining quantity differs"));
    }
    if customs && key != PREPARE {
        source.fiscal(db, key, profile, e, plan).await?;
    }
    if !marked {
        return Ok(None);
    }
    if key == "inventory.receive" {
        receive(db, e, plan).await?;
        return Ok(None);
    }
    let channel = sku.channel()?;
    let seller = channel != Channel::Fbo;
    if key == "inventory.transfer" && seller || key == PREPARE && !seller {
        return Err(invalid("movement incompatible with fulfilment profile"));
    }
    let scans = scans(e, m.qty.0)?;
    let units: BTreeSet<_> = scans.keys().cloned().collect();
    let dest = plan.movements.get(1).map(|m| &m.position.warehouse);
    if !seller && key != stocktake::APPROVE {
        let expected = if key == "inventory.issue" {
            Custody::InTransitAgent
        } else {
            Custody::Own
        };
        if pos.custody != expected {
            return Err(conflict("agent custody does not match operation"));
        }
        let origin = (&pos.variant, &pos.warehouse);
        let facts = (&source.doc, &source.line, origin, dest, &units);
        profile.confirm(org, key, &facts, e.confirmation.as_deref())?;
    }
    let mut receipt_required = false;
    if seller && key == "inventory.issue" {
        let id = e
            .task_id
            .as_ref()
            .ok_or_else(|| conflict("seller task required before handoff"))?;
        let saved = rows::task(db, org, id).await?;
        if saved.units != units || saved.document != source.doc || saved.line != source.line {
            return Err(conflict("task does not match shipment"));
        }
        receipt_required = saved.receipt_before_handoff;
    }
    let calendar = if key == PREPARE && channel != Channel::OzonFbs {
        rows::calendar(db, profile.calendar_id.as_ref(), source.date, run.now).await?
    } else {
        BTreeMap::new()
    };
    let mut selected = BTreeMap::<StockId, Vec<_>>::new();
    for (id, scan) in scans {
        let r=one(db,"SELECT cost_lot_id,kiz_full_gs1,kiz_state FROM inv_marking_unit WHERE org_id=$1 AND kiz_sgtin=$2 AND item_variant_id=$3 AND warehouse_id=$4",
            vec![org.as_str().into(),id.as_str().into(),pos.variant.as_str().into(),pos.warehouse.as_str().into()]).await?;
        let lot = field(&r, "cost_lot_id")?;
        selected.entry(lot).or_default().push((id, scan, r));
    }
    let mut due = None;
    for c in &plan.consumptions {
        let group = selected
            .remove(&c.lot)
            .ok_or_else(|| invalid("scan does not belong to selected FIFO lot"))?;
        if group.len() as i128 * i128::from(QtyMicro::SCALE) != i128::from(c.released.qty.0) {
            return Err(invalid("scans differ from FIFO quantity"));
        }
        let lot = c.lot.as_prefixed();
        let (state, expected) = match key {
            PREPARE | "inventory.transfer" => {
                let facts: Vec<_> = group
                    .iter()
                    .map(|(_, scan, r)| AcceptedUnit {
                        lot,
                        accepted: &r["kiz_full_gs1"],
                        state: &r["kiz_state"],
                        scanned: Some(scan),
                    })
                    .collect();
                let decision =
                    prepare_shipment(lot, c.released.qty, &facts, channel, source.date, &calendar)?;
                if let MarkingDecision::SellerWithdrawal(date) = decision {
                    due = Some(date);
                }
                (decision.state(), "IN_STOCK")
            }
            stocktake::APPROVE => ("WITHDRAWN_SHORTAGE", "IN_STOCK"),
            "inventory.issue" if !seller => {
                ("WITHDRAWN_SOLD", MarkingDecision::AgentCustody.state())
            }
            "inventory.issue" => {
                for (_, scan, r) in group {
                    if scan != r["kiz_full_gs1"] {
                        return Err(scan_required());
                    }
                    if r["kiz_state"] != "WITHDRAWN_SOLD"
                        && (receipt_required || r["kiz_state"] != "FBS_WITHDRAWAL_PENDING")
                    {
                        return Err(conflict("withdrawal receipt required before handoff"));
                    }
                }
                continue;
            }
            _ => return Err(invalid("unsupported marked movement")),
        };
        let child = plan
            .lineage
            .iter()
            .find(|edge| edge.parent.0 == c.lot)
            .map_or(&c.lot, |edge| &edge.child.0);
        for (id, _, _) in group {
            let n=db.execute("UPDATE inv_marking_unit SET kiz_state=$3,withdrawal_sla_date=NULLIF($4,''),cost_lot_id=$5,warehouse_id=$6 WHERE org_id=$1 AND kiz_sgtin=$2 AND kiz_state=$7 AND cost_lot_id=$8",
                vec![org.as_str().into(),id.into(),state.into(),due.map(|d|d.to_string()).unwrap_or_default().into(),child.as_str().into(),dest.unwrap_or(&pos.warehouse).as_str().into(),expected.into(),c.lot.as_str().into()]).await?;
            if n != 1 {
                return Err(conflict("marked custody changed"));
            }
        }
    }

    if let Some(due) = due {
        let task = WithdrawalTask {
            id: new_id("tsk")?,
            org: org.clone(),
            document: source.doc,
            line: source.line,
            units,
            due,
            receipt_before_handoff: channel == Channel::OzonFbs,
        };
        rows::event(db, run, &task.id, rows::TASK, &task).await?;
        return Ok(Some(task.id));
    }
    if key == "inventory.transfer" {
        let line = (source.doc.as_str(), &source.line);
        let xml = agent_title(db, run.ctx, line, &units, run.now).await?;
        source.journal(db, run, plan, profile).await?;
        if let Some(xml) = xml {
            rows::event(db,run,&new_id("evt")?,"AgentTransferDocument",&json!({"documentId":source.doc,"lineId":source.line,"filename":xml.filename,"xmlBase64":STANDARD.encode(xml.bytes)})).await?;
        }
    }
    Ok(None)
}
