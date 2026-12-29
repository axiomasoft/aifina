//! Current-transaction stock facts and lineage projection.
use super::{hitl::invalid, stock_storage::*};
use aifina_config_trade::{TradePolicy, unbilled::*};
use aifina_core::*;
use aifina_ledger::domain::dimensions::{ExtraDimTypeCode, HotDimensionSlots};
use aifina_stock::{Pool, shortage::ShortPosition};
use aifina_tax::ports::TaxStorePort;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
pub(super) type Result<T> = std::result::Result<T, ProblemDetails>;

/// Accounting dimensions saved with the document.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Dimensions {
    /// Common journal slots.
    pub hot_slots: HotDimensionSlots,
    /// Interned inventory dimensions.
    pub inventory_dimension_set_id: Option<PrefixedUlid>,
    /// Members of the interned set.
    pub inventory_extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
}

#[derive(Deserialize, Default)]
pub(super) struct Settings {
    #[serde(default)]
    pub inventory: TradePolicy,
    #[serde(rename = "authz.governance_mode")]
    pub governance: Option<aifina_authz::SodGovernanceMode>,
}
pub(super) async fn settings(db: &mut impl TaxStorePort, org: &OrgId) -> Result<Settings> {
    let sql = "SELECT CAST(settings AS TEXT) AS settings FROM core_organization WHERE id=$1";
    let r = one(db, sql, vec![org.as_str().into()]).await?;
    serde_json::from_str(&r["settings"]).map_err(invalid)
}
pub(super) async fn shorts(db: &mut impl TaxStorePort, p: &Pool) -> Result<Vec<ShortPosition>> {
    let mut args = super::stock_storage::dimensions(&p.position);
    args.extend([p.account.as_str().into(), p.currency.as_str().into()]);
    db.rows("SELECT id,basis_id,sale_economic_date,CAST(open_qty_micro AS TEXT) AS qty,CAST(open_provisional_minor AS TEXT) AS cost
        FROM inv_short_position WHERE org_id=$1 AND item_id=$2 AND item_variant_id=$3 AND warehouse_id=$4 AND custody=$5 AND account_id=$6 AND currency=$7 AND status='OPEN'",args).await?.iter().map(|r|Ok(ShortPosition{
        id:field(r,"id")?,basis:field(r,"basis_id")?,pool:p.clone(),sale_economic_date:field(r,"sale_economic_date")?,
        qty:QtyMicro(field(r,"qty")?),provisional:Money::new(field(r,"cost")?,p.currency).map_err(invalid)?})).collect()
}
pub(super) struct Ground {
    pub doc: Option<DocumentId>,
    pub date: BusinessDate,
    pub dims: Dimensions,
    pub currency: CurrencyCode,
}
impl Ground {
    pub(super) async fn post(
        &self,
        db: &mut impl StockWriter,
        run: &Execution<'_>,
        accounts: [Accounts<'_>; 2],
        amount: Money,
        economic: BusinessDate,
        effect: &str,
    ) -> Result<Option<JournalEntryId>> {
        if amount.minor == 0 {
            return Ok(None);
        }

        use aifina_ledger::domain::{
            journal::ReconBridgeCode,
            periods::late_document_router::{CorrectionOrigin, LateDocumentRouter},
            settlement::PeriodLockState,
        };
        let mut bridge = ReconBridgeCode::Identical;
        let mut debit = accounts[0].0.to_owned();
        if economic < self.date {
            let org = run.ctx.org_id.as_str();
            let closed=db.rows("SELECT lock_status FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND period_id=substr($2,1,7) AND lock_status IN ('HARD_CLOSED','BFO_APPROVED_SEALED')",vec![org.into(),economic.to_string().into()]).await?;
            if let Some(lock) = closed.first() {
                let row=one(db,"SELECT CAST(policy_jcs AS TEXT) AS policy FROM fin_statutory_policy_version WHERE org_id=$1 AND valid_from<=$2 AND recorded_at<=$3 ORDER BY valid_from DESC,recorded_at DESC,id DESC LIMIT 1",vec![org.into(),self.date.to_string().into(),run.now.into()]).await?;
                let p = aifina_ledger::adapters::periods::storage::decode_policy(
                    row.get("policy").cloned(),
                )?;
                let router = LateDocumentRouter {
                    materiality: p.materiality,
                    simplified: p.simplified,
                };
                let state = PeriodLockState::parse(&lock["lock_status"])?;
                let route = router.primary(amount, economic, self.date, state)?;
                bridge = route.bridge;
                debit = match (route.origin, amount.minor > 0) {
                    (CorrectionOrigin::ProfitAndLoss, true) => p.roles.pnl_expense_code,
                    (CorrectionOrigin::ProfitAndLoss, false) => p.roles.pnl_income_code,
                    (CorrectionOrigin::Equity, true) => p.roles.equity_expense_code,
                    (CorrectionOrigin::Equity, false) => p.roles.equity_income_code,
                    _ => debit,
                };
            }
        }
        let mut accounts = [(debit.as_str(), accounts[0].1), accounts[1]];
        let zero = Money::zero(amount.currency);
        let amount = if amount.minor < 0 {
            accounts.swap(0, 1);
            zero.checked_sub(amount).map_err(invalid)?
        } else {
            amount
        };
        let mut entries = Vec::new();
        for book in ["RSBU", "MGMT"] {
            let mut lines = Vec::new();
            for ((stat, mgmt), side) in accounts.into_iter().zip(["debit", "credit"]) {
                let code = if book == "RSBU" { stat } else { mgmt };
                let av=one(db,"SELECT v.id,CAST(v.subkonto_schema AS TEXT) AS dims FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id
                    WHERE a.org_id=$1 AND a.code=$2 AND a.book_scope=$3 AND a.currency=$4 AND v.valid_from<=$5 AND (v.valid_to IS NULL OR v.valid_to>$5) AND v.recorded_at<=$6 AND (v.superseded_at IS NULL OR v.superseded_at>$6) ORDER BY v.recorded_at DESC,v.id DESC LIMIT 1",
                    vec![run.ctx.org_id.as_str().into(),code.into(),book.into(),amount.currency.as_str().into(),self.date.to_string().into(),run.now.into()]).await?;
                let dims =
                    aifina_ledger::domain::dimensions::SubkontoSchema::parse_json(&av["dims"])?;
                let extra = dims
                    .required_dims
                    .iter()
                    .any(|d| matches!(d, aifina_ledger::domain::dimensions::DimCode::Extra(_)));
                let mut line = json!({"leg":{"accountVersionId":av["id"],"side":side,"amount":amount,"baseAmount":amount,"hotSlots":self.dims.hot_slots,"extraDims":{}},"nuAmount":zero,"qtyMicro":"0"});
                if extra {
                    line["leg"]["extraDims"] = json!(self.dims.inventory_extra_dims);
                    line["dimensionSetId"] = json!(self.dims.inventory_dimension_set_id);
                }
                lines.push(line);
            }
            entries.push(json!({"bookCode":book,"lines":lines,"pairs":[{"debitLineNo":1,"creditLineNo":2,"baseAmount":amount,"nuAmount":zero}]}));
        }
        let group = json!({"documentId":self.doc,"economicDate":economic,"docSignedOn":self.date,"occurredOn":self.date,"functionalCurrency":amount.currency,"reconBridgeCode":bridge,"entries":entries});
        db.journal(
            run.ctx,
            "ledger.post_manual_memo",
            canonicalize_jcs_string(&group).map_err(invalid)?,
            &format!("inventory/{}/{effect}", run.key),
            run.now,
        )
        .await
        .map(Some)
    }
}
pub(super) async fn ground(
    db: &mut impl TaxStorePort,
    org: &OrgId,
    id: &PrefixedUlid,
) -> Result<Ground> {
    let r=one(db,"SELECT economic_date,currency,CAST(ext AS TEXT) AS ext,party_id,contract_id,direction_id FROM doc_header WHERE org_id=$1 AND id=$2 AND status='POSTED'",vec![org.as_str().into(),id.as_str().into()]).await?;
    let mut dims: Dimensions = serde_json::from_str(&r["ext"]).map_err(invalid)?;
    dims.hot_slots=serde_json::from_value(json!({"partyId":r.get("party_id"),"contractId":r.get("contract_id"),"directionId":r.get("direction_id"),
        "articleId":dims.hot_slots.article_id,"openItemId":dims.hot_slots.open_item_id})).map_err(invalid)?;
    Ok(Ground {
        doc: Some(DocumentId::parse(id.as_str()).map_err(invalid)?),
        date: field(&r, "economic_date")?,
        currency: field(&r, "currency")?,
        dims,
    })
}

pub(super) async fn account(db: &mut impl TaxStorePort, p: &Pool) -> Result<String> {
    let sql = "SELECT code FROM fin_account WHERE org_id=$1 AND id=$2 AND currency=$3 AND book_scope='RSBU'";
    let args = [
        p.position.org.as_str(),
        p.account.as_str(),
        p.currency.as_str(),
    ];
    field(&one(db, sql, args.map(Into::into).into()).await?, "code")
}
pub(super) async fn high(db: &mut impl TaxStorePort, org: &OrgId) -> Result<i64> {
    field(&one(db,"SELECT CAST(COALESCE(MAX(seq),0) AS TEXT) AS seq FROM inv_movement_sequence WHERE org_id=$1",vec![org.as_str().into()]).await?,"seq")
}

use super::stock::{Execution, StockWriter};
use aifina_ledger::{
    application::periods::cost_adjustment::{PostCostAdjustmentCommand, terminal_key},
    domain::periods::vat_lineage_types::{LotLineageGraph, LotRetainedSink, OwnedLotTransfer},
};

pub(super) async fn allocate(
    db: &mut impl StockWriter,
    run: &Execution<'_>,
    mut cmd: PostCostAdjustmentCommand,
    kind: &str,
    line: i64,
) -> Result<()> {
    if cmd.delta_cost.minor == 0 {
        return Ok(());
    }
    let org = run.ctx.org_id.as_str();
    let lot = cmd.lot_id.as_str();
    let args = vec![org.into(), lot.into()];
    let root=one(db,"SELECT CAST(orig_qty_micro AS TEXT) AS qty FROM inv_cost_lot_state WHERE org_id=$1 AND id=$2 AND root_lot_id=id AND currency=$3",vec![org.into(),lot.into(),cmd.delta_cost.currency.as_str().into()]).await?;
    let mut graph = LotLineageGraph {
        lot_id: cmd.lot_id.clone(),
        root_node: lot.into(),
        initial_qty: QtyMicro(field(&root, "qty")?),
        transfers: Vec::new(),
        retained: Vec::new(),
    };
    for edge in db.rows("SELECT e.parent_lot_id,e.child_lot_id,CAST(e.qty_micro AS TEXT) AS qty FROM inv_lot_lineage e JOIN inv_cost_lot_state l ON l.org_id=e.org_id AND l.id=e.parent_lot_id WHERE e.org_id=$1 AND l.root_lot_id=$2",args.clone()).await?{
        graph.transfers.push(OwnedLotTransfer{from:edge["parent_lot_id"].clone(),to:edge["child_lot_id"].clone(),quantity:QtyMicro(field(&edge,"qty")?)});
    }
    // A transfer consumption is carried by its child. A terminal issue has no paired inbound leg.
    let facts=db.rows("WITH layers AS (SELECT l.*,a.code FROM inv_cost_lot_state l JOIN fin_account a ON a.org_id=l.org_id AND a.id=l.account_id WHERE l.org_id=$1 AND l.root_lot_id=$2)
        SELECT id AS lot,id AS fact,'STOCK' AS kind,CAST(lot_seq AS TEXT) AS seq,CAST(remaining_qty_micro AS TEXT) AS qty,CAST(remaining_cost_minor AS TEXT) AS cost,code,NULL AS date FROM layers WHERE remaining_qty_micro>0
        UNION ALL SELECT l.id,c.id,CASE WHEN t.id IS NULL THEN 'SOLD_AT_PERIOD' ELSE 'WRITE_OFF' END,CAST(l.lot_seq AS TEXT),CAST(c.take_qty_micro AS TEXT),NULL,l.code,d.economic_date
        FROM layers l JOIN inv_cost_consumption c ON c.org_id=l.org_id AND c.lot_id=l.id JOIN inv_stock_movement m ON m.org_id=c.org_id AND m.id=c.movement_id
        LEFT JOIN doc_header d ON d.org_id=m.org_id AND d.id=m.basis_id LEFT JOIN inv_stocktake t ON t.org_id=m.org_id AND t.id=m.basis_id
        WHERE NOT EXISTS(SELECT 1 FROM inv_lot_lineage e JOIN inv_cost_lot_state child ON child.org_id=e.org_id AND child.id=e.child_lot_id JOIN inv_stock_movement inbound ON inbound.org_id=child.org_id AND inbound.id=child.movement_id
        LEFT JOIN inv_movement_sequence s ON s.org_id=m.org_id AND s.movement_id=m.id LEFT JOIN inv_movement_sequence n ON n.org_id=inbound.org_id AND n.movement_id=inbound.id
        WHERE e.org_id=m.org_id AND e.parent_lot_id=l.id AND inbound.basis_id=m.basis_id AND (n.seq=s.seq+1 OR (s.seq IS NULL AND EXISTS (SELECT 1 FROM sys_outbox o WHERE o.org_id=m.org_id AND o.topic='StockAtpChangedEvent' AND o.payload_jcs LIKE '%\"movementIds\":[\"'||m.id||'\",\"'||inbound.id||'\"]%'))))
        UNION ALL SELECT l.id,c.id,'SHORT_COVER',CAST(l.lot_seq AS TEXT),CAST(c.qty_micro AS TEXT),NULL,l.code,s.sale_economic_date FROM layers l JOIN inv_short_position_cover c ON c.org_id=l.org_id AND c.cost_lot_id=l.id JOIN inv_short_position s ON s.org_id=c.org_id AND s.id=c.short_position_id",args).await?;
    let mut costs = BTreeMap::new();
    let mut records = BTreeMap::new();
    for r in facts {
        let fact: PrefixedUlid = field(&r, "fact")?;
        let key = terminal_key(field(&r, "seq")?, &r["kind"], &fact)?;
        let accounts = match r["kind"].as_str() {
            "STOCK" => {
                costs.insert(
                    key.clone(),
                    Money::new(field(&r, "cost")?, cmd.delta_cost.currency).map_err(invalid)?,
                );
                (r["code"].as_str(), INVENTORY)
            }
            "WRITE_OFF" => WRITE_OFF,
            _ => SOLD,
        };
        let date = if matches!(r["kind"].as_str(), "STOCK" | "WRITE_OFF") {
            cmd.economic_date
        } else {
            field(&r, "date")?
        };
        cmd.occurred_on = cmd.occurred_on.max(date);
        let quantity = QtyMicro(field(&r, "qty")?);
        graph.transfers.push(OwnedLotTransfer {
            from: r["lot"].clone(),
            to: key.clone(),
            quantity,
        });
        graph.retained.push(LotRetainedSink {
            node_key: key.clone(),
            quantity,
            account_code: accounts.0.into(),
            mgmt_account_code: accounts.1.into(),
            target_economic_date: date,
        });
        records.insert(key, r);
    }
    let doc = cmd.document_id.clone();
    let receipt = db.allocate(run, (cmd, graph, costs.clone())).await?;
    let Some(result) = receipt else { return Ok(()) };
    for (index, (key, share)) in result
        .allocations
        .into_iter()
        .filter(|(_, v)| v.minor != 0)
        .enumerate()
    {
        let r = &records[&key];
        let entry = result.entry_id.as_str();
        let n = i64::try_from(index + 1).map_err(invalid)?;
        db.execute("INSERT INTO inv_cost_adjustment_allocation(org_id,id,document_id,source_line_no,kind,cost_lot_id,terminal_type,terminal_id,consumption_id,cover_id,delta_minor,currency,posting_entry_id,posting_line_no,amendment_id)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,CASE WHEN $7 IN ('SOLD_AT_PERIOD','WRITE_OFF') THEN $8 END,CASE WHEN $7='SHORT_COVER' THEN $8 END,$9,$10,$11,$12,
                (SELECT id FROM fin_tax_amended_delta WHERE org_id=$1 AND source_entry_id=$11 AND source_line_no=$12))",vec![org.into(),new_id("adj")?.as_str().into(),doc.as_str().into(),line.into(),kind.into(),r["lot"].clone().into(),r["kind"].clone().into(),r["fact"].clone().into(),share.minor.into(),share.currency.as_str().into(),entry.into(),n.into()]).await?;
        if r["kind"] == "STOCK" {
            db.execute("UPDATE inv_cost_lot_state SET remaining_cost_minor=$3 WHERE org_id=$1 AND id=$2 AND remaining_qty_micro>0",vec![org.into(),r["lot"].clone().into(),costs[&key].checked_add(share).map_err(invalid)?.minor.into()]).await?;
        }
    }
    Ok(())
}

use super::stock::Posted;
use super::stock_reconciliation::conflict;
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Adjustment {
    document_id: PrefixedUlid,
    line_id: PrefixedUlid,
    lot_id: PrefixedUlid,
}
pub(super) async fn adjustment(
    db: &mut impl StockWriter,
    run: &Execution<'_>,
    key: &str,
    a: Adjustment,
) -> Result<Posted> {
    let org = run.ctx.org_id.as_str();
    let ids = [
        org,
        a.document_id.as_str(),
        a.line_id.as_str(),
        a.lot_id.as_str(),
    ];
    let args: Vec<_> = ids.map(Into::into).into();
    let doc = ground(db, &run.ctx.org_id, &a.document_id).await?;
    let r=one(db,"SELECT d.doc_type,p.primary_kind,CAST(l.line_no AS TEXT) AS n,CAST(b.orig_qty_micro AS TEXT) AS units,CAST(COALESCE(pl.accepted_qty_scaled_11,pl.qty_scaled_11) AS TEXT) AS billed_qty,CAST(COALESCE(pl.net_minor,l.amount_minor) AS TEXT) AS net,CAST(COALESCE(pl.vat_minor,l.tax_amount_minor) AS TEXT) AS vat,
        CASE WHEN EXISTS(SELECT 1 FROM inv_cost_adjustment_allocation a WHERE a.org_id=l.org_id AND a.document_id=l.document_id AND a.source_line_no=l.line_no) THEN 'yes' END AS allocated,
        u.invoice_line_id,CAST(u.provisional_minor AS TEXT) AS prov,COALESCE(p.doc_signed_on,d.economic_date) AS signed_on,COALESCE(p.accepted_on,p.doc_signed_on,d.economic_date) AS accepted_on,
        CASE WHEN EXISTS(SELECT 1 FROM doc_edo_envelope e JOIN doc_ukep_signature s ON s.org_id=e.org_id AND s.envelope_id=e.id WHERE e.org_id=d.org_id AND e.document_id=d.id) THEN 'yes' END AS verified
        FROM doc_line l JOIN doc_header d ON d.org_id=l.org_id AND d.id=l.document_id JOIN inv_cost_lot_state b ON b.org_id=d.org_id AND b.id=$4 AND b.currency=d.currency AND b.root_lot_id=b.id
        LEFT JOIN doc_primary_header p ON p.org_id=d.org_id AND p.id=d.id LEFT JOIN doc_primary_line pl ON pl.org_id=p.org_id AND pl.document_id=p.id AND pl.line_no=l.line_no
        LEFT JOIN inv_unbilled_receipt_link u ON u.org_id=b.org_id AND u.cost_lot_id=b.id LEFT JOIN doc_header ord ON ord.org_id=u.org_id AND ord.id=u.order_id
        WHERE d.org_id=$1 AND d.id=$2 AND l.id=$3 AND l.product_ref=b.item_variant_id AND (p.id IS NULL OR (pl.id IS NOT NULL AND p.currency_code=b.currency)) AND (u.id IS NULL OR (ord.party_id IS NOT DISTINCT FROM d.party_id AND ord.contract_id IS NOT DISTINCT FROM d.contract_id))",args.clone()).await?;
    if r.contains_key("allocated") {
        return Err(conflict("cost line already allocated"));
    }
    let money = |k| Money::new(field(&r, k)?, doc.currency).map_err(invalid);
    let vat = money("vat")?;
    let mut delta = money("net")?;
    let kind = match (key, r.get("primary_kind").map(String::as_str)) {
        ("inventory.match_invoice", Some(INVOICE)) if r.contains_key("verified") => {
            let units: i64 = field(&r, "units")?;
            if field::<i128>(&r, "billed_qty")?
                != i128::from(units) * (QtyScaled11::SCALE / i128::from(QtyMicro::SCALE))
            {
                return Err(invalid("invoice quantity differs from receipt"));
            }
            let prov = money("prov")?;
            if r.contains_key("invoice_line_id") || db.execute("UPDATE inv_unbilled_receipt_link SET invoice_id=$2,invoice_line_id=$3 WHERE org_id=$1 AND cost_lot_id=$4 AND invoice_id IS NULL AND NOT EXISTS(SELECT 1 FROM inv_unbilled_receipt_link WHERE org_id=$1 AND invoice_line_id=$3)",args.clone()).await?!=1{return Err(conflict("invoice line already bound"));}
            doc.post(db, run, [UNBILLED, PAYABLE], prov, doc.date, "clear")
                .await?;
            delta = delta.checked_sub(prov).map_err(invalid)?;
            "UNBILLED_INVOICE_TRUEUP"
        }
        ("inventory.adjust_cost", Some(CORRECTION)) if r.contains_key("verified") => {
            "SUPPLIER_UKD_DELTA"
        }
        ("inventory.adjust_cost", None) if r["doc_type"] == "LANDED_COST_DELTA" => {
            "LANDED_COST_DELTA"
        }
        _ => return Err(invalid("document cannot authorize adjustment")),
    };
    let policy = settings(db, &run.ctx.org_id).await?.inventory;
    if policy.capitalize_input_tax {
        delta = delta.checked_add(vat).map_err(invalid)?;
    } else if vat.minor != 0 {
        doc.post(db, run, [INPUT_TAX, PAYABLE], vat, doc.date, "vat")
            .await?;
    }
    let cmd = aifina_ledger::application::periods::cost_adjustment::PostCostAdjustmentCommand {
        document_id: doc.doc.ok_or_else(|| invalid("missing document"))?,
        lot_id: a.lot_id,
        economic_date: doc.date,
        doc_signed_on: field(&r, "signed_on")?,
        occurred_on: doc.date.max(field(&r, "accepted_on")?),
        delta_cost: delta,
        hot_slots: doc.dims.hot_slots,
        inventory_dimension_set_id: doc.dims.inventory_dimension_set_id,
        inventory_extra_dims: doc.dims.inventory_extra_dims,
        reason: kind.into(),
    };
    allocate(db, run, cmd, kind, field(&r, "n")?).await?;
    Posted::receipt(a.document_id)
}
