//! Native warehouse posting, replay and balance reads on the commissioned local database.
use super::journal_host::{envelope, initialize, license_envelope};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{AccountId, PrefixedUlid, canonicalize_jcs_string};
use aifina_licensing::{TrustedKeyRing, axlic_issuer::sign_payload_value_as_axlic};
use aifina_testkit::{document_scenario::Call, license};
use serde_json::{Value, json};

#[tokio::test]
async fn post_and_read_stock() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let signer = license::test_signing_key();
    let mut activation: Value = serde_json::from_str(&license::signed_license_until(
        &signer,
        2,
        "2029-12-31T23:59:59Z",
    )?)?;
    let signed = &mut activation["envelope"];
    let tariff = &mut signed["payload"]["planeCTariffler"];
    tariff["tarifflerPolicyEpoch"] = json!(2);
    tariff["activeSlots"]
        .as_array_mut()
        .ok_or("license slots")?
        .push(json!("conf:trade_warehouse"));
    let key_id = signed["keyId"].as_str().ok_or("license key")?;
    let mut ring = TrustedKeyRing::empty();
    ring.insert(key_id, signer.verifying_key());
    let verified = sign_payload_value_as_axlic(key_id, &signer, &signed["payload"], &ring)?;
    signed["signatureEd25519"] = json!(verified.envelope.signature_ed25519);
    let grant = license_envelope(
        &org,
        "stock-entitlement",
        canonicalize_jcs_string(&activation)?,
    )?;
    dispatch_command(&init.core, grant)
        .await
        .map_err(|e| e.to_string())?;
    let host = &init.core.engine.host;
    let item = PrefixedUlid::generate("itm")?;
    let variant = PrefixedUlid::generate("sku")?;
    let source = PrefixedUlid::generate("whs")?;
    let dest = PrefixedUlid::generate("whs")?;
    let account = AccountId::generate();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,1,'Company','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    db.execute("INSERT INTO fin_account(org_id,id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'Inventory','active','USD','2026-01-01')",(org.as_str(),account.as_str()))?;
    for (id, kind, data) in [
        (&source, "warehouse", json!({})),
        (&dest, "warehouse", json!({})),
        (&item, "item", json!({})),
        (&variant, "item_variant", json!({"itemId":item})),
    ] {
        db.execute("INSERT INTO cst_record(org_id,id,entity_key,data_json,is_sandbox,created_at,updated_at) VALUES(?1,?2,?3,?4,0,1,1)",
            (org.as_str(),id.as_str(),kind,data.to_string()))?;
    }
    tx.commit()?;
    let common = json!({"itemVariantId":variant,"accountId":account,"basisId":PrefixedUlid::generate("doc")?,"method":"FIFO","custody":"OWN","warehouseId":source});
    let call = |key, tag, fields: Value| {
        let mut body = common.clone();
        if let Some(fields) = fields.as_object() {
            for (name, value) in fields {
                body[name] = value.clone();
            }
        }
        Call::new(key, tag, body)
    };
    let write = async |c: Call| -> Result<(String, bool), String> {
        (callbacks!(dispatch, init.core, org))(c).await
    };
    for (tag, qty, cost, reserve) in [
        ("first", "2000000", "200", "2"),
        ("second", "3000000", "450", "6"),
    ] {
        write(call("inventory.receive",tag,json!({"qtyMicro":qty,"cost":{"currency":"USD","minor":cost},
            "reserve":{"currency":"USD","minor":reserve},"acquisitionDate":"2026-06-08","traceRef":tag}))).await?;
    }
    let balance = async |wh: &PrefixedUlid, qty: &str| -> Result<(), String> {
        let filter = json!({"warehouseId":wh,"itemVariantId":variant});
        let view: Value = (callbacks!(query, init.core))("inventory.balance", filter).await?;
        assert_eq!(
            view,
            json!({"warehouseId":wh,"itemVariantId":variant,"availableQtyMicro":qty})
        );
        Ok(())
    };
    balance(&source, "5000000").await?;
    let tx = host.begin_immediate_write().await?;
    let largest:i64 = tx.conn()?.query_row("SELECT max(available_qty_micro) FROM inv_availability_slot WHERE org_id=?1 AND warehouse_id=?2 AND item_variant_id=?3",
        (org.as_str(),source.as_str(),variant.as_str()),|r|r.get(0))?;
    assert_eq!(largest, 312500);
    tx.commit()?;
    write(call(
        "inventory.issue",
        "issue",
        json!({"qtyMicro":"1000000"}),
    ))
    .await?;
    balance(&source, "4000000").await?;
    let transfer = call(
        "inventory.transfer",
        "transfer",
        json!({"qtyMicro":"4000000","toWarehouseId":dest}),
    );
    let receipt = dispatch_command(&init.core, envelope(&org, transfer.clone())?)
        .await
        .map_err(|e| e.to_string())?;
    assert!(!receipt.idempotency_replayed);
    let replay = dispatch_command(&init.core, envelope(&org, transfer)?)
        .await
        .map_err(|e| e.to_string())?;
    assert!(replay.idempotency_replayed);
    assert_eq!(receipt.cmd_receipt_id, replay.cmd_receipt_id);
    assert_eq!(receipt.aggregate_id, replay.aggregate_id);
    balance(&source, "0").await?;
    balance(&dest, "4000000").await?;
    let switch = call(
        "inventory.receive",
        "switch",
        json!({"method":"AVCO","qtyMicro":"1","cost":{"minor":"1","currency":"USD"},"acquisitionDate":"2026-07-01"}),
    );
    let err = dispatch_command(&init.core, envelope(&org, switch)?)
        .await
        .err()
        .ok_or("changed method with stock at destination")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.inventory.valuation_locked_by_stock")
    );
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for (sql, expected) in [
        ("SELECT count(*) FROM inv_stock_movement WHERE org_id=?1", 5),
        (
            "SELECT count(*) FROM inv_cost_consumption WHERE org_id=?1",
            3,
        ),
        ("SELECT count(*) FROM inv_cost_lot_state WHERE org_id=?1", 4),
        ("SELECT count(*) FROM inv_lot_lineage WHERE org_id=?1", 2),
        (
            "SELECT count(*) FROM sys_outbox WHERE org_id=?1 AND topic='StockAtpChangedEvent'",
            4,
        ),
    ] {
        assert_eq!(
            db.query_row(sql, [org.as_str()], |r| r.get::<_, i64>(0))?,
            expected
        );
    }
    let layers = db.prepare("SELECT c.trace_ref,c.remaining_qty_micro,c.remaining_cost_minor,c.remaining_reserve_minor
        FROM inv_lot_lineage l JOIN inv_cost_lot_state c ON c.org_id=l.org_id AND c.id=l.child_lot_id
        JOIN inv_cost_lot_state p ON p.org_id=l.org_id AND p.id=l.parent_lot_id
        WHERE l.org_id=?1 AND c.warehouse_id=?2 AND c.root_lot_id=p.id AND c.orig_acquisition_date=p.orig_acquisition_date
        AND c.trace_ref=p.trace_ref AND p.remaining_qty_micro=0 ORDER BY c.lot_seq")?.query_map((org.as_str(),dest.as_str()),
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?)))?.collect::<Result<Vec<_>,_>>()?;
    assert_eq!(
        layers,
        vec![
            ("first".into(), 1000000, 100, 1),
            ("second".into(), 3000000, 450, 6)
        ]
    );
    let raw:String = db.query_row("SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic='StockAtpChangedEvent' AND payload_jcs->>'$.movementIds[0]'=?2",
        (org.as_str(),receipt.aggregate_id.as_str()),|r|r.get(0))?;
    let event: Value = serde_json::from_str(&raw)?;
    let incoming: String = db.query_row(
        "SELECT id FROM inv_stock_movement WHERE org_id=?1 AND warehouse_id=?2",
        (org.as_str(), dest.as_str()),
        |r| r.get(0),
    )?;
    assert_eq!(
        event,
        json!({"movementIds":[receipt.aggregate_id,incoming],"changes":[
        {"warehouseId":source,"itemVariantId":variant,"deltaQtyMicro":"-4000000","availableQtyMicro":"0"},
        {"warehouseId":dest,"itemVariantId":variant,"deltaQtyMicro":"4000000","availableQtyMicro":"4000000"}]})
    );
    Ok(())
}
