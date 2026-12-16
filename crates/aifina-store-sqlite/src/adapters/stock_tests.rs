use super::{schema_upgrade, tax};
use aifina_core::{
    AccountId, ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails,
    SessionId, StockId, TenantCtx, TenantId,
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};

#[test]
fn opening_and_lineage_guards() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = TenantCtx {
        org_id: org.clone(),
        tenant_id: tenant.clone(),
        actor_kind: ActorKind::Human,
        actor_id: ActorId::generate(),
        active_role_id: "standalone_owner".into(),
        session_id: SessionId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        correlation_id: CommandReceiptId::generate(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let opening = PrefixedUlid::generate("row")?;
    let item = PrefixedUlid::generate("itm")?;
    let variant = PrefixedUlid::generate("sku")?;
    let wh = PrefixedUlid::generate("whs")?;
    let dest = PrefixedUlid::generate("whs")?;
    let account = AccountId::generate();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for table in aifina_schema_gen::baseline_table_specs()
        .into_iter()
        .filter(|s| {
            matches!(
                s.name,
                "core_organization"
                    | "cst_record"
                    | "fin_account"
                    | "inv_availability_slot"
                    | "sync_outbox"
                    | "imp_batch"
                    | "imp_migration_run"
                    | "inv_cost_lot"
            )
        })
    {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&table)?)?;
    }
    tx.execute_batch(include_str!("../../sql/sys_outbox.sql"))?;
    tx.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,1,'Company','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",(org.as_str(),tenant.as_str()))?;
    for (id, kind, data) in [
        (&item, "item", json!({})),
        (&wh, "warehouse", json!({})),
        (&dest, "warehouse", json!({})),
        (&variant, "item_variant", json!({"itemId":item})),
    ] {
        tx.execute("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES(?1,?2,0,?3,?4,1,1)",
            (org.as_str(),id.as_str(),kind,data.to_string()))?;
    }
    tx.execute("INSERT INTO fin_account(org_id,id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'Inventory','active','USD','2026-01-01')",(org.as_str(),account.as_str()))?;
    let run = PrefixedUlid::generate("run")?;
    let donor = PrefixedUlid::generate("don")?;
    let batch = PrefixedUlid::generate("bat")?;
    tx.execute("INSERT INTO imp_batch(org_id,id,created_at,source,status) VALUES(?1,?2,1,'import','STAGED')",(org.as_str(),batch.as_str()))?;
    tx.execute("INSERT INTO imp_migration_run(org_id,id,tenant_id,donor_id,batch_id,cutoff_date,base_currency,status)
        VALUES(?1,?2,?3,?4,?5,'2026-01-01','USD','OPENED')",(org.as_str(),run.as_str(),tenant.as_str(),donor.as_str(),batch.as_str()))?;
    tx.execute("INSERT INTO inv_cost_lot(org_id,id,tenant_id,donor_id,run_id,warehouse_id,item_id,qty_micro,cost_minor,currency,received_on)
        VALUES(?1,?2,?3,?4,?5,?6,?7,3000000,12300,'USD','2025-12-31')",params![org.as_str(),opening.as_str(),tenant.as_str(),donor.as_str(),run.as_str(),wh.as_str(),item.as_str()])?;
    schema_upgrade::migration_ingest(&tx)?;
    tx.commit()?;
    let common = json!({"method":"FIFO","custody":"OWN","basisId":run,"itemVariantId":variant,"accountId":account});
    let post = |db: &mut Connection,
                key: &str,
                fields: Value,
                tag: &str|
     -> Result<Value, Box<dyn std::error::Error>> {
        let mut payload = common.clone();
        for (k, v) in fields.as_object().ok_or("command fields")? {
            payload[k] = v.clone();
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut request = ctx.clone();
        request.correlation_id = CommandReceiptId::generate();
        let result = tax::command(&tx, &request, key, &payload, tag, 1)?;
        tx.commit()?;
        Ok(serde_json::from_str(&result)?)
    };
    let sandbox_variant = PrefixedUlid::generate("sku")?;
    db.execute(
        "INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at)
         SELECT org_id,?3,1,entity_key,data_json,1,1 FROM cst_record WHERE org_id=?1 AND id=?2",
        (org.as_str(), variant.as_str(), sandbox_variant.as_str()),
    )?;
    assert!(
        post(
            &mut db,
            "inventory.receive",
            json!({"openingLotId":opening,"itemVariantId":sandbox_variant}),
            "sandbox"
        )
        .is_err()
    );
    let mut foreign = ctx.clone();
    foreign.tenant_id = TenantId::generate();
    let filter = json!({"warehouseId":wh,"itemVariantId":variant});
    let refusal =
        tax::query(&db, &foreign, super::stock::BALANCE, &filter, 1).expect_err("foreign tenant");
    assert_eq!(refusal.status, 403);
    let adopt = json!({"openingLotId":opening});
    let receipt = post(&mut db, "inventory.receive", adopt.clone(), "adopt")?;
    let root = StockId::parse(receipt["lotIds"][0].as_str().ok_or("lot id")?)?;
    let refused = post(&mut db, "inventory.receive", adopt, "duplicate")
        .err()
        .ok_or("double adoption")?;
    assert_eq!(
        refused
            .downcast_ref::<ProblemDetails>()
            .ok_or("expected conflict")?
            .status,
        409
    );
    let source: (i64,i64,String,String) = db.query_row("SELECT qty_micro,cost_minor,currency,received_on FROM inv_cost_lot WHERE org_id=?1 AND id=?2 AND item_id=?3",
        (org.as_str(),opening.as_str(),item.as_str()),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    assert_eq!(source, (3000000, 12300, "USD".into(), "2025-12-31".into()));
    let adopted:String=db.query_row("SELECT opening_lot_id FROM inv_cost_lot_state WHERE org_id=?1 AND id=?2 AND warehouse_id=?3 AND orig_qty_micro=3000000 AND orig_cost_minor=12300 AND currency='USD' AND orig_acquisition_date='2025-12-31'",
        (org.as_str(),root.as_str(),wh.as_str()),|r|r.get(0))?;
    assert_eq!(adopted, opening.as_str());
    post(
        &mut db,
        "inventory.transfer",
        json!({"warehouseId":wh,"qtyMicro":"1000000","toWarehouseId":dest}),
        "move",
    )?;
    // The true child sequence is 2. Substituting 3 still satisfies parent < child.
    let forged = db.execute("INSERT INTO inv_lot_lineage(org_id,id,parent_lot_id,parent_lot_seq,child_lot_id,child_lot_seq,qty_micro)
        SELECT org_id,?2,parent_lot_id,parent_lot_seq,child_lot_id,child_lot_seq+1,qty_micro FROM inv_lot_lineage WHERE org_id=?1",(org.as_str(),PrefixedUlid::generate("lin")?.as_str()));
    assert!(
        matches!(forged,Err(rusqlite::Error::SqliteFailure(e,_)) if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
    );
    let state = |db: &Connection| {
        db.query_row(
            "SELECT
        (SELECT count(*) FROM inv_stock_movement WHERE org_id=?1),
        (SELECT count(*) FROM inv_cost_lot_state WHERE org_id=?1),
        (SELECT remaining_cost_minor FROM inv_cost_lot_state WHERE org_id=?1 AND id=?2),
        (SELECT count(*) FROM inv_cost_consumption WHERE org_id=?1),
        (SELECT count(*) FROM inv_lot_lineage WHERE org_id=?1),
        (SELECT count(*) FROM sys_outbox WHERE org_id=?1),
        (SELECT count(*) FROM sync_outbox WHERE org_id=?1)",
            (org.as_str(), root.as_str()),
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            },
        )
    };
    let before = state(&db)?;
    assert_eq!(before, (3, 2, 8200, 1, 1, 2, 2));
    let issue = |qty| json!({"warehouseId":wh,"qtyMicro":qty});
    assert!(post(&mut db, "inventory.issue", issue("2000001"), "overdraw").is_err());
    assert_eq!(before, state(&db)?);
    // A prior reservation can exhaust ATP even when the valued pool has enough stock.
    db.execute("UPDATE inv_availability_slot SET available_qty_micro=0 WHERE org_id=?1 AND warehouse_id=?2",(org.as_str(),wh.as_str()))?;
    assert!(post(&mut db, "inventory.issue", issue("1"), "reserved").is_err());
    assert_eq!(before, state(&db)?);
    Ok(())
}
