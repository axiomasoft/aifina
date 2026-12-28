//! Uses the private Warehouse harness, keeping the production adapter API unchanged.
use super::*;

const DATE: &str = "2026-04-01";

fn delta(w: &Warehouse, lot: &Value, n: i64, kind: &str) -> Result {
    let vat = if kind == CORRECTION { n / 5 } else { 0 };
    let (doc, line) = w.document(kind, DATE, 4, n, vat)?;
    if kind == CORRECTION {
        evidence(w, kind, &doc, &line, n, vat)?;
    }
    w.write(
        "inventory.adjust_cost",
        json!({"documentId":doc,"lineId":line,"lotId":lot}),
    )?;
    Ok(())
}

#[test]
fn split_cover_and_sold_cost_traces() -> Result {
    let mut w = Warehouse::new(
        Connection::open_in_memory()?,
        OrgId::generate(),
        json!({"orderBased":true,"shortUnitCost":money(100)}),
    )?;
    install_cost_policy(&w)?;
    w.db.execute_batch("BEGIN IMMEDIATE; SAVEPOINT trace")?;
    for seed in 0..1000_i64 {
        w.base["method"] = json!(if seed % 2 == 0 { "FIFO" } else { "AVCO" });
        let unit = 50 + (seed * 37) % 101;
        let second = 90 + (seed * 61) % 23;
        // INV-SHORT-SPLITCOVER-02. Two receipts cover three missing units.
        w.move_units("2026-03-30", 3, None)?;
        w.move_units("2026-03-31", 1, Some(unit))?;
        assert_eq!(w.scalar("SELECT open_provisional_minor FROM inv_short_position WHERE org_id=?1 AND status='OPEN' AND open_qty_micro=2000000")?,200);
        let receipt = w.move_units(DATE, 4, Some(4 * second))?;
        let rows=w.db.prepare("SELECT c.qty_micro,c.actual_minor,c.released_minor,c.delta_minor,l.remaining_qty_micro,l.remaining_cost_minor FROM inv_short_position_cover c JOIN inv_short_position s ON s.id=c.short_position_id AND s.org_id=c.org_id JOIN inv_cost_lot_state l ON l.org_id=c.org_id AND l.id=c.cost_lot_id AND l.root_lot_id=c.root_lot_id WHERE c.org_id=?1 AND s.status='COVERED' AND s.open_provisional_minor=0 ORDER BY c.qty_micro")?.query_map([w.ctx.org_id.as_str()],|r|r.try_into())?.collect::<rusqlite::Result<Vec<(i64,i64,i64,i64,i64,i64)>>>()?;
        assert_eq!(
            rows,
            [
                (1000000, unit, 100, unit - 100, 0, 0),
                (
                    2000000,
                    2 * second,
                    200,
                    2 * second - 200,
                    2000000,
                    2 * second
                )
            ],
            "seed {seed}"
        );
        w.move_units(DATE, 1, None)?;
        let sign = if (seed / 2) % 2 == 0 { 1 } else { -1 };
        delta(&w, &receipt["lotIds"][0], sign * 40, "LANDED_COST_DELTA")?;
        let splits=w.db.prepare("SELECT terminal_type,delta_minor FROM inv_cost_adjustment_allocation WHERE org_id=?1 AND currency='RUB' ORDER BY terminal_type")?.query_map([w.ctx.org_id.as_str()],|r|r.try_into())?.collect::<rusqlite::Result<Vec<(String,i64)>>>()?;
        assert_eq!(
            splits,
            [
                ("SHORT_COVER".into(), 20 * sign),
                ("SOLD_AT_PERIOD".into(), 10 * sign),
                ("STOCK".into(), 10 * sign)
            ],
            "seed {seed}"
        );
        assert_eq!(
            w.balance(SOLD.0)?,
            unit + 3 * second + 30 * sign,
            "seed {seed}"
        );
        assert_eq!(w.balance(INVENTORY_CODE)?, second + 10 * sign);
        assert_eq!(
            w.scalar("SELECT SUM(remaining_cost_minor) FROM inv_cost_lot_state WHERE org_id=?1")?,
            second + 10 * sign
        );
        assert_eq!(w.scalar("SELECT (SELECT count(*) FROM ru_vat_purchase_book WHERE org_id=?1)+(SELECT count(*) FROM ru_usn_kudir_entry WHERE org_id=?1)")?,0);
        w.db.execute_batch("ROLLBACK TO trace")?;
    }
    w.db.execute_batch("ROLLBACK")?;
    Ok(())
}

#[test]
fn transfer_return_and_supplier_corrections() -> Result {
    let w = Warehouse::new(
        Connection::open_in_memory()?,
        OrgId::generate(),
        json!({"orderBased":true}),
    )?;
    install_cost_policy(&w)?;
    let dest = id("whs")?;
    w.db.execute("INSERT INTO cst_record(org_id,id,entity_key,data_json,is_sandbox,created_at,updated_at) VALUES(?1,?2,'warehouse','{}',0,1,1)",params![w.ctx.org_id.as_str(),dest])?;
    let root = w.move_units(DATE, 4, Some(4000))?;
    for (n, back) in [(3, false), (2, true)] {
        let (_, mut body) = w.movement(DATE, n, None)?;
        body["toWarehouseId"] = json!(dest);
        if back {
            body["warehouseId"] = json!(dest);
            body["toWarehouseId"] = w.base["warehouseId"].clone();
        }
        w.write("inventory.transfer", body)?;
    }
    assert_eq!(
        w.scalar("SELECT count(*) FROM inv_lot_lineage WHERE org_id=?1")?,
        2
    );
    for (sign, expected) in [(1, 4400), (-1, 4000)] {
        delta(&w, &root["lotIds"][0], sign * 400, CORRECTION)?;
        assert_eq!(
            w.scalar("SELECT sum(remaining_cost_minor) FROM inv_cost_lot_state WHERE org_id=?1")?,
            expected
        );
        assert_eq!(w.balance(INPUT_TAX.0)?, if sign == 1 { 80 } else { 0 });
        assert_eq!(w.scalar(&format!("SELECT count(*) FROM inv_cost_adjustment_allocation WHERE org_id=?1 AND kind='SUPPLIER_UKD_DELTA' AND terminal_type='STOCK' AND delta_minor IN ({},{})",100*sign,200*sign))?,3);
    }
    Ok(())
}
