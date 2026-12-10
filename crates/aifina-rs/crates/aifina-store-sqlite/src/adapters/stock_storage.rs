//! Bound stock register SQL on the caller's SQLite or PostgreSQL transaction.
use super::metadata::invalid;
use aifina_core::{
    AccountId, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, QtyMicro, StockId,
    TenantCtx,
};
use aifina_stock::{
    Balance, Custody, LockedItem, Lot, Method, Origin, Pool, Position, Posting, PostingPlan,
    Receipt,
};
use aifina_tax::ports::{Param, TaxStorePort};
use std::{collections::BTreeMap, fmt::Display, str::FromStr};

type Row = BTreeMap<String, String>;

pub(super) fn field<T: FromStr>(row: &Row, name: &str) -> Result<T, ProblemDetails>
where
    T::Err: Display,
{
    row.get(name)
        .ok_or_else(|| invalid(name))?
        .parse()
        .map_err(invalid)
}

pub(super) async fn one(
    tx: &mut impl TaxStorePort,
    sql: &str,
    args: Vec<Param>,
) -> Result<Row, ProblemDetails> {
    let mut rows = tx.rows(sql, args).await?;
    if rows.len() > 1 {
        return Err(invalid("ambiguous stock reference").with_status(422));
    }
    rows.pop()
        .ok_or_else(|| invalid("stock reference outside scope").with_status(422))
}

pub(super) fn custody_key(value: Custody) -> &'static str {
    match value {
        Custody::Own => "OWN",
        Custody::InTransitAgent => "IN_TRANSIT_AGENT",
        Custody::ConsignmentOffBalance => "CONSIGNMENT_OFF_BALANCE",
        Custody::CustomerMaterialsOffBalance => "CUSTOMER_MATERIALS_OFF_BALANCE",
    }
}

pub(super) fn custody(key: &str) -> Result<Custody, ProblemDetails> {
    [
        Custody::Own,
        Custody::InTransitAgent,
        Custody::ConsignmentOffBalance,
        Custody::CustomerMaterialsOffBalance,
    ]
    .into_iter()
    .find(|c| custody_key(*c) == key)
    .ok_or_else(|| invalid("unknown custody"))
}

pub(super) fn method(key: &str) -> Result<Method, ProblemDetails> {
    match key {
        "FIFO" => Ok(Method::Fifo),
        "AVCO" => Ok(Method::Avco),
        _ => Err(invalid("unknown valuation method")),
    }
}

fn balance(row: &Row, prefix: &str, currency: CurrencyCode) -> Result<Balance, ProblemDetails> {
    let money = |name| {
        Money::new(field(row, &format!("{prefix}_{name}_minor"))?, currency).map_err(invalid)
    };
    Ok(Balance {
        qty: QtyMicro(field(row, &format!("{prefix}_qty_micro"))?),
        cost: money("cost")?,
        reserve: money("reserve")?,
    })
}

fn lot(org: &OrgId, item: &PrefixedUlid, row: Row) -> Result<Lot, ProblemDetails> {
    let currency = field(&row, "currency")?;
    Ok(Lot {
        id: field(&row, "id")?,
        seq: field(&row, "lot_seq")?,
        method: method(&field::<String>(&row, "method")?)?,
        pool: Pool {
            position: Position {
                org: org.clone(),
                item: item.clone(),
                variant: field(&row, "item_variant_id")?,
                warehouse: field(&row, "warehouse_id")?,
                custody: custody(&field::<String>(&row, "custody")?)?,
            },
            account: field(&row, "account_id")?,
            currency,
        },
        origin: Origin {
            root: field(&row, "root_lot_id")?,
            date: field(&row, "orig_acquisition_date")?,
            trace: row.get("trace_ref").cloned(),
            opening_lot: row
                .get("opening_lot_id")
                .map(|s| PrefixedUlid::parse(s))
                .transpose()
                .map_err(invalid)?,
            movement: field(&row, "movement_id")?,
            initial: balance(&row, "orig", currency)?,
        },
        balance: balance(&row, "remaining", currency)?,
    })
}

/// Snapshot live layers across all pools and retain the org sequence high-water mark.
pub async fn lock_item(
    tx: &mut impl TaxStorePort,
    org: &OrgId,
    item: &PrefixedUlid,
) -> Result<LockedItem, ProblemDetails> {
    tx.lock(org.as_str(), "inventory.stock").await?;
    let high = one(tx, "SELECT CAST(COALESCE(MAX(lot_seq),0) AS TEXT) AS seq FROM inv_cost_lot_state WHERE org_id=$1", vec![org.as_str().into()]).await?;
    let rows = tx.rows("SELECT id,CAST(lot_seq AS TEXT) AS lot_seq,item_variant_id,warehouse_id,custody,account_id,currency,method,
        movement_id,root_lot_id,opening_lot_id,orig_acquisition_date,trace_ref,
        CAST(orig_qty_micro AS TEXT) AS orig_qty_micro,CAST(orig_cost_minor AS TEXT) AS orig_cost_minor,
        CAST(orig_reserve_minor AS TEXT) AS orig_reserve_minor,CAST(remaining_qty_micro AS TEXT) AS remaining_qty_micro,
        CAST(remaining_cost_minor AS TEXT) AS remaining_cost_minor,CAST(remaining_reserve_minor AS TEXT) AS remaining_reserve_minor
        FROM inv_cost_lot_state WHERE org_id=$1 AND item_id=$2 AND remaining_qty_micro>0",
        vec![org.as_str().into(),item.as_str().into()]).await?;
    Ok(LockedItem {
        org: org.clone(),
        item: item.clone(),
        last_lot_seq: field(&high, "seq")?,
        lots: rows
            .into_iter()
            .map(|r| lot(org, item, r))
            .collect::<Result<_, _>>()?,
    })
}

pub(super) fn dimensions(p: &Position) -> Vec<Param> {
    vec![
        p.org.as_str().into(),
        p.item.as_str().into(),
        p.variant.as_str().into(),
        p.warehouse.as_str().into(),
        custody_key(p.custody).into(),
    ]
}

async fn insert_lot(tx: &mut impl TaxStorePort, lot: &Lot) -> Result<(), ProblemDetails> {
    let mut args = dimensions(&lot.pool.position);
    let origin = &lot.origin;
    let method = match lot.method {
        Method::Fifo => "FIFO",
        Method::Avco => "AVCO",
    };
    args.extend([
        lot.id.as_str().into(),
        lot.pool.account.as_str().into(),
        lot.pool.currency.as_str().into(),
        method.into(),
        origin.movement.as_str().into(),
        origin.root.as_str().into(),
        origin
            .opening_lot
            .as_ref()
            .map_or("", PrefixedUlid::as_str)
            .into(),
        lot.seq.into(),
        origin.date.to_string().into(),
        origin.trace.as_deref().unwrap_or("").into(),
        origin.initial.qty.0.into(),
        origin.initial.cost.minor.into(),
        origin.initial.reserve.minor.into(),
        Param::Bool(origin.trace.is_some()),
    ]);
    tx.execute("INSERT INTO inv_cost_lot_state(org_id,item_id,item_variant_id,warehouse_id,custody,id,account_id,currency,
        method,movement_id,root_lot_id,opening_lot_id,lot_seq,orig_acquisition_date,trace_ref,orig_qty_micro,orig_cost_minor,
        orig_reserve_minor,remaining_qty_micro,remaining_cost_minor,remaining_reserve_minor)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,NULLIF($12,''),$13,$14,CASE WHEN $19 THEN $15 ELSE NULL END,$16,$17,$18,$16,$17,$18)",args).await?;
    Ok(())
}

pub(super) fn new_id(prefix: &'static str) -> Result<PrefixedUlid, ProblemDetails> {
    PrefixedUlid::generate(prefix).map_err(aifina_tax::adapters::storage::failure)
}

/// Persist the physical and valued records in FK order inside the locked transaction.
pub async fn apply(tx: &mut impl TaxStorePort, plan: &PostingPlan) -> Result<(), ProblemDetails> {
    let outbound = plan
        .movements
        .first()
        .ok_or_else(|| invalid("empty stock plan"))?;
    let org = outbound.position.org.as_str();
    for movement in &plan.movements {
        let mut args = dimensions(&movement.position);
        args.extend([
            movement.id.as_str().into(),
            movement.basis.as_str().into(),
            movement.qty.0.into(),
        ]);
        tx.execute("INSERT INTO inv_stock_movement(org_id,item_id,item_variant_id,warehouse_id,custody,id,basis_id,qty_micro)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8)",args).await?;
        tx.execute(
            "INSERT INTO inv_movement_sequence(org_id,id,movement_id,seq)
            SELECT $1,$2,$2,COALESCE(MAX(seq),0)+1 FROM inv_movement_sequence WHERE org_id=$1",
            vec![org.into(), movement.id.as_str().into()],
        )
        .await?;
    }
    for lot in &plan.created {
        insert_lot(tx, lot).await?;
    }
    for lot in &plan.updated {
        let b = lot.balance;
        let count = tx.execute("UPDATE inv_cost_lot_state SET remaining_qty_micro=$3,remaining_cost_minor=$4,remaining_reserve_minor=$5
            WHERE org_id=$1 AND id=$2",vec![org.into(),lot.id.as_str().into(),b.qty.0.into(),b.cost.minor.into(),b.reserve.minor.into()]).await?;
        if count != 1 {
            return Err(invalid("locked layer missing"));
        }
    }
    for c in &plan.consumptions {
        tx.execute("INSERT INTO inv_cost_consumption(org_id,id,movement_id,lot_id,take_qty_micro,cost_minor,reserve_minor)
            VALUES($1,$2,$3,$4,$5,$6,$7)",vec![org.into(),new_id("con")?.as_str().into(),outbound.id.as_str().into(),
            c.lot.as_str().into(),c.released.qty.0.into(),c.released.cost.minor.into(),c.released.reserve.minor.into()]).await?;
    }
    for a in &plan.adjustments {
        tx.execute(
            "INSERT INTO inv_cost_adjustment(org_id,id,movement_id,lot_id,kind,delta_minor)
            VALUES($1,$2,$3,$4,'AVCO_POOL_REBALANCE',$5)",
            vec![
                org.into(),
                new_id("adj")?.as_str().into(),
                outbound.id.as_str().into(),
                a.lot.as_str().into(),
                a.delta.minor.into(),
            ],
        )
        .await?;
    }
    for edge in &plan.lineage {
        tx.execute("INSERT INTO inv_lot_lineage(org_id,id,parent_lot_id,parent_lot_seq,child_lot_id,child_lot_seq,qty_micro)
            VALUES($1,$2,$3,$4,$5,$6,$7)",vec![org.into(),new_id("lin")?.as_str().into(),edge.parent.0.as_str().into(),
            edge.parent.1.into(),edge.child.0.as_str().into(),edge.child.1.into(),edge.qty.0.into()]).await?;
    }
    Ok(())
}

pub(super) async fn item(
    tx: &mut impl TaxStorePort,
    org: &OrgId,
    variant: &PrefixedUlid,
) -> Result<PrefixedUlid, ProblemDetails> {
    let row = one(tx,"SELECT i.id FROM cst_record v JOIN cst_record i ON i.org_id=v.org_id AND i.id=(v.data_json->>'itemId')
        WHERE v.org_id=$1 AND v.id=$2 AND v.entity_key='item_variant' AND i.entity_key='item' AND NOT v.is_sandbox AND NOT i.is_sandbox",
        vec![org.as_str().into(),variant.as_str().into()]).await?;
    field(&row, "id")
}

pub(super) async fn warehouse(
    tx: &mut impl TaxStorePort,
    org: &OrgId,
    id: &PrefixedUlid,
) -> Result<(), ProblemDetails> {
    one(tx,"SELECT id FROM cst_record WHERE org_id=$1 AND id=$2 AND entity_key='warehouse' AND NOT is_sandbox",
        vec![org.as_str().into(),id.as_str().into()]).await.map(|_| ())
}

pub(super) async fn available(
    tx: &mut impl TaxStorePort,
    org: &OrgId,
    warehouse: &PrefixedUlid,
    variant: &PrefixedUlid,
) -> Result<QtyMicro, ProblemDetails> {
    let row = one(tx,"SELECT CAST(COALESCE(SUM(available_qty_micro),0) AS TEXT) AS qty FROM inv_availability_slot
        WHERE org_id=$1 AND scope_kind='STOCK_SKU' AND warehouse_id=$2 AND item_variant_id=$3",
        vec![org.as_str().into(),warehouse.as_str().into(),variant.as_str().into()]).await?;
    field(&row, "qty").map(QtyMicro)
}

pub(super) async fn pool(
    tx: &mut impl TaxStorePort,
    position: Position,
    account: AccountId,
) -> Result<Pool, ProblemDetails> {
    warehouse(tx, &position.org, &position.warehouse).await?;
    let row = one(
        tx,
        "SELECT currency FROM fin_account WHERE org_id=$1 AND id=$2",
        vec![position.org.as_str().into(), account.as_str().into()],
    )
    .await?;
    Ok(Pool {
        position,
        account,
        currency: field(&row, "currency")?,
    })
}

pub(super) async fn opening(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    item: &PrefixedUlid,
    opening: PrefixedUlid,
    posting: Posting,
) -> Result<(PrefixedUlid, Receipt), ProblemDetails> {
    let sql = "SELECT warehouse_id,currency,received_on,CAST(qty_micro AS TEXT) AS qty,CAST(cost_minor AS TEXT) AS cost
               FROM inv_cost_lot WHERE org_id=$1 AND tenant_id=$2 AND id=$3 AND item_id=$4";
    let args = vec![
        ctx.org_id.as_str().into(),
        ctx.tenant_id.as_str().into(),
        opening.as_str().into(),
        item.as_str().into(),
    ];
    let row = one(tx, sql, args).await?;
    let currency = field(&row, "currency")?;
    let receipt = Receipt {
        lot: StockId::generate(),
        posting,
        date: field(&row, "received_on")?,
        trace: None,
        opening_lot: Some(opening),
        balance: Balance {
            qty: QtyMicro(field(&row, "qty")?),
            cost: Money::new(field(&row, "cost")?, currency).map_err(invalid)?,
            reserve: Money::zero(currency),
        },
    };
    Ok((field(&row, "warehouse_id")?, receipt))
}
