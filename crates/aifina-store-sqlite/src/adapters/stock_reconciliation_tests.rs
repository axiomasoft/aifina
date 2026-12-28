//! Exercise the local production writer and its journal and reconciliation registers.
use super::{journal_host, tax};
use aifina_config_trade::{stocktake, unbilled::*};
use aifina_core::*;
use aifina_testkit::period_scenario::tax_pack_seed::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const NOW: i64 = 1_800_000_000_000;
const INVENTORY_CODE: &str = "Inventory";
use aifina_testkit::month_close_fixtures::rub_json as money;
fn id(prefix: &str) -> Result<String> {
    Ok(PrefixedUlid::generate(prefix)?.to_string())
}

struct Warehouse {
    db: Connection,
    ctx: TenantCtx,
    base: Value,
}
impl Warehouse {
    fn new(db: Connection, org: OrgId, policy: Value) -> Result<Self> {
        let ctx = TenantCtx {
            org_id: org.clone(),
            tenant_id: TenantId::parse(&org.as_str().replacen("org_", "ten_", 1))?,
            actor_kind: ActorKind::Human,
            actor_id: ActorId::generate(),
            active_role_id: "standalone_owner".into(),
            session_id: SessionId::generate(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            correlation_id: CommandReceiptId::generate(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let org = org.as_str();
        db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;")?;
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='fin_journal_line')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            db.execute_batch(include_str!(
                "../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
            ))?;
            super::journal::apply_journal_migration(&db)?;
        }
        db.execute_batch(include_str!("../../sql/sys_outbox.sql"))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?2) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",params![org,json!({"inventory":policy}).to_string()])?;
        let (wh, item, variant) = (id("whs")?, id("itm")?, id("sku")?);
        for (k, v, data) in [
            ("warehouse", &wh, json!({})),
            ("item", &item, json!({})),
            ("item_variant", &variant, json!({"itemId":item})),
        ] {
            db.execute("INSERT INTO cst_record(org_id,id,entity_key,data_json,is_sandbox,created_at,updated_at) VALUES(?1,?2,?3,?4,0,1,1)",params![org,v,k,data.to_string()])?;
        }
        let account = AccountId::generate();
        let roles = [
            SOLD,
            PAYABLE,
            INPUT_TAX,
            WRITE_OFF,
            (INVENTORY_CODE, INVENTORY),
            (UNBILLED.0, "91.02"),
        ];
        for code in roles.into_iter().flat_map(|(a, b)| [a, b]) {
            let acc = if code == INVENTORY_CODE {
                account.clone()
            } else {
                AccountId::generate()
            };
            let book = if code.starts_with("M.") {
                "MGMT"
            } else {
                "RSBU"
            };
            db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,?4,'active','RUB','2020-01-01')",params![org,acc.as_str(),code,book])?;
            db.execute("INSERT INTO fin_account_version(org_id,id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu) VALUES(?1,?2,?3,?4,1,'balance','active',1,'{}','/','2020-01-01',1,?5)",params![org,id("acv")?,acc.as_str(),code,book=="RSBU"])?;
        }
        db.execute_batch("COMMIT")?;
        Ok(Self {
            db,
            ctx,
            base: json!({"warehouseId":wh,"itemVariantId":variant,"accountId":account,"method":"FIFO","custody":"OWN"}),
        })
    }
    fn document(
        &self,
        kind: &str,
        date: &str,
        qty: i64,
        net: i64,
        vat: i64,
    ) -> Result<(String, String)> {
        let (doc, line) = (id("doc")?, id("lin")?);
        let org = self.ctx.org_id.as_str();
        self.db.execute("INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,?2,1,?3,1,?4,'DRAFT','RUB',?5,?6,'UI','{}',1)",params![org,doc,kind,date,net+vat,vat])?;
        self.db.execute("INSERT INTO doc_line(org_id,id,document_id,line_no,created_at,product_ref,qty_scaled11,price_minor,amount_minor,tax_amount_minor,ext) VALUES(?1,?2,?3,1,1,?4,?5,?6,?6,?7,'{}')",params![org,line,doc,self.base["itemVariantId"].as_str(),(i128::from(qty)*100_000_000_000).to_string(),net,vat])?;
        self.db.execute("UPDATE doc_header SET number=id,status='POSTED',posted_at=1,posted_by=?3 WHERE org_id=?1 AND id=?2",params![org,doc,self.ctx.actor_id.as_str()])?;
        Ok((doc, line))
    }
    fn movement(&self, date: &str, qty: i64, cost: Option<i64>) -> Result<(&'static str, Value)> {
        let key = if cost.is_some() {
            "inventory.receive"
        } else {
            "inventory.issue"
        };
        let (doc, _) = self.document(key, date, qty, cost.unwrap_or(0), 0)?;
        let mut v = self.base.clone();
        v["basisId"] = json!(doc);
        v["qtyMicro"] = json!((qty * 1_000_000).to_string());
        if let Some(n) = cost {
            v["cost"] = money(n);
            v["acquisitionDate"] = json!(date);
        }
        Ok((key, v))
    }
    fn write(&self, key: &str, v: Value) -> Result<Value> {
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        let nested = !self.db.is_autocommit();
        self.db.execute_batch(if nested {
            "SAVEPOINT write_stock"
        } else {
            "BEGIN IMMEDIATE"
        })?;
        let r = tax::command(&self.db, &ctx, key, &v, ctx.correlation_id.as_str(), NOW);
        self.db.execute_batch(match (nested, r.is_ok()) {
            (true, true) => "RELEASE write_stock",
            (true, false) => "ROLLBACK TO write_stock; RELEASE write_stock",
            (false, true) => "COMMIT",
            (false, false) => "ROLLBACK",
        })?;
        Ok(serde_json::from_str(&r?)?)
    }
    fn move_units(&self, date: &str, qty: i64, cost: Option<i64>) -> Result<Value> {
        let (k, v) = self.movement(date, qty, cost)?;
        self.write(k, v)
    }
    fn balance(&self, code: &str) -> Result<i64> {
        Ok(self.db.query_row("SELECT COALESCE(SUM(CASE l.side WHEN 'debit' THEN l.amount_minor ELSE -l.amount_minor END),0) FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id WHERE l.org_id=?1 AND l.book_code='RSBU' AND v.code=?2",(self.ctx.org_id.as_str(),code),|r|r.get(0))?)
    }
    fn scalar(&self, sql: &str) -> Result<i64> {
        Ok(self
            .db
            .query_row(sql, [self.ctx.org_id.as_str()], |r| r.get(0))?)
    }
}

#[tokio::test]
async fn receipt_covers_short_once() -> Result {
    use crate::{standalone_db_opener::*, three_slot_keystore::ThreeSlotKeystoreFile};
    use aifina_client_bridge::api::*;
    use aifina_testkit::{document_scenario::Call, license};
    use journal_host::envelope;
    let (root, dir, seal, org, init) = journal_host::initialize().await?;
    let signer = license::test_signing_key();
    let license = license::signed_license_until(&signer, 2, "2029-12-31T23:59:59Z")?;
    let mut grant: Value = serde_json::from_str(&license)?;
    let signed = &mut grant["envelope"];
    signed["payload"]["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(2);
    signed["payload"]["planeCTariffler"]["activeSlots"] =
        json!(["app:accounting", "conf:trade_warehouse"]);
    let key = signed["keyId"].as_str().ok_or("key")?;
    let mut ring = aifina_licensing::versioned::TrustedKeyRing::empty();
    ring.insert(key, signer.verifying_key());
    use aifina_licensing::versioned::axlic_issuer::sign_payload_value_as_axlic;
    let signed_grant = sign_payload_value_as_axlic(key, &signer, &signed["payload"], &ring)?;
    signed["signatureEd25519"] = json!(signed_grant.envelope.signature_ed25519);
    dispatch_command(
        &init.core,
        journal_host::license_envelope(&org, "stock", canonicalize_jcs_string(&grant)?)?,
    )
    .await?;
    let core = init.core;
    suspend_storage(&core).await?;
    let path = root.path().join("store");

    let keys = ThreeSlotKeystoreFile::read_from_file(&path.join("standalone.aifina.keystore"))?
        .unlock_with_recovery_mnemonic(&init.recovery_mnemonic_24_words)?;
    let open = |read| {
        open_hardened_connection(
            &path.join("standalone.aifina"),
            &keys.dek_zeroizing(),
            read,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
    };
    let (db, lock) = open(false)?;
    let policy = json!({"orderBased":true,"shortUnitCost":money(100)});
    let mut w = Warehouse::new(db, org.clone(), policy)?;
    let sale = w.movement("2026-04-01", 2, None)?;
    let receipt = w.movement("2026-04-02", 3, Some(330))?;
    drop(w.db);
    drop(lock);
    resume_storage(&core).await?;

    let post = async |c: Call| -> std::result::Result<(String, bool), String> {
        (callbacks!(dispatch, core, org))(c).await
    };
    post(Call::new(sale.0, "short", sale.1)).await?;
    let receipt = Call::new(receipt.0, "cover", receipt.1);
    let first = dispatch_command(&core, envelope(&org, receipt.clone())?).await?;
    shutdown_graceful(&core, 5000).await?;
    let core = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    let repeated = dispatch_command(&core, envelope(&org, receipt.clone())?).await?;
    let mut conflicting = receipt;
    conflicting.body["cost"] = money(331);
    let p = dispatch_command(&core, envelope(&org, conflicting)?)
        .await
        .err()
        .ok_or("replaced cover")?;
    assert_eq!(
        (p.status, p.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    assert!(repeated.idempotency_replayed);
    assert_eq!(first.cmd_receipt_id, repeated.cmd_receipt_id);
    shutdown_graceful(&core, 5000).await?;
    w.db = open(true)?.0;
    let facts:(i64,i64,i64,i64,i64,i64)=w.db.query_row("SELECT COUNT(*),c.actual_minor,c.released_minor,l.remaining_cost_minor,l.remaining_qty_micro,(SELECT COUNT(*) FROM inv_stock_movement WHERE org_id=?1) FROM inv_short_position_cover c JOIN inv_cost_lot_state l ON l.org_id=c.org_id AND l.id=c.cost_lot_id AND l.root_lot_id=c.root_lot_id JOIN inv_short_position s ON s.org_id=c.org_id AND s.id=c.short_position_id AND s.status='COVERED' WHERE c.org_id=?1",[org.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
    assert_eq!(facts, (1, 220, 200, 110, 1_000_000, 2));
    for (role, expected) in [
        (INVENTORY_CODE, 110),
        (SOLD.0, 220),
        (UNBILLED.0, -330),
        (INPUT_TAX.0, 0),
    ] {
        assert_eq!(w.balance(role)?, expected);
    }
    assert_eq!(w.scalar("SELECT (SELECT count(*) FROM ru_vat_purchase_book WHERE org_id=?1)+(SELECT count(*) FROM ru_usn_kudir_entry WHERE org_id=?1)")?,0);
    Ok(())
}
#[test]
fn stocktake_during_movements() -> Result {
    let mut w = Warehouse::new(Connection::open_in_memory()?, OrgId::generate(), json!({}))?;
    let date = "2026-04-01";
    let org = w.ctx.org_id.clone();
    let member = id("mem")?;
    let other = ActorId::generate();
    for (m, user) in [(&member, &w.ctx.actor_id), (&id("mem")?, &other)] {
        w.db.execute("INSERT INTO core_membership(org_id,id,created_at,user_id,role) VALUES(?1,?2,1,?3,'owner')",(org.as_str(),m,user.as_str()))?;
    }
    install_cost_policy(&w)?;
    let root = w.move_units(date, 20, Some(2000))?;
    let sheet=w.write("inventory.stocktake.open",json!({"warehouseId":w.base["warehouseId"],"itemVariantId":w.base["itemVariantId"],"custody":"OWN","commission":{"members":[member],"method":"FIFO","accountId":w.base["accountId"]}}))?;
    let sheet = json!({"stocktakeId":sheet["aggregateId"]});
    for _ in 0..3 {
        w.move_units(date, 1, None)?;
    }
    w.move_units(date, 2, Some(200))?;
    let mut scan = sheet.clone();
    scan["rawQtyMicro"] = json!("18000000");
    w.write(stocktake::RECORD, scan.clone())?;
    scan["rawQtyMicro"] = json!("19000000");
    refused(w.write(stocktake::RECORD, scan), 409)?;
    w.move_units(date, 1, None)?;
    let refusal = w
        .write(stocktake::APPROVE, sheet.clone())
        .expect_err("saved recorder");
    assert_eq!(
        refusal
            .downcast_ref::<ProblemDetails>()
            .ok_or("expected denial")?
            .status,
        403
    );
    assert_eq!(w.balance(WRITE_OFF.0)?, 0);
    let recorder_actor = w.ctx.actor_id.clone();
    w.ctx.actor_id = other.clone();
    w.write(stocktake::APPROVE, sheet.clone())?;
    let read = tax::query(&w.db, &w.ctx, stocktake::GET, &sheet, NOW)?.data;
    assert_eq!(read["stocktakeId"], sheet["stocktakeId"]);
    assert_eq!(read["orgId"], org.as_str());
    assert_eq!(read["status"], "CLOSED");
    assert_eq!(read["revision"], 1);
    assert_eq!(read["bookQtyMicro"], "20000000");
    assert_eq!(read["rawQtyMicro"], "18000000");
    assert_eq!(read["adjustedQtyMicro"], "19000000");
    assert_eq!(read["varianceQtyMicro"], "-1000000");
    assert_eq!(read["recorder"], recorder_actor.as_str());
    assert_eq!(read["recorderMembershipId"], member);
    assert_eq!(read["attestedMembers"], json!([member]));
    assert_eq!(read["attestedActors"], json!([recorder_actor.as_str()]));
    assert_eq!(read["quorum"], 1);
    assert_eq!(read["quorumMet"], true);
    assert_eq!(read["commission"]["method"], "FIFO");
    assert_eq!(read["commission"]["members"], json!([member]));
    assert_eq!(read["commission"]["accountId"], w.base["accountId"]);
    assert_eq!(read["warehouseId"], w.base["warehouseId"]);
    assert_eq!(read["itemVariantId"], w.base["itemVariantId"]);
    assert_eq!(read["custody"], "OWN");
    assert_eq!(read["approverUserId"], other.as_str());
    assert!(read["postingEntryId"].is_string());
    assert_eq!((w.balance(WRITE_OFF.0)?, w.balance(INPUT_TAX.0)?), (100, 0));
    // Four units sold, one written off, fifteen still on the original layer.
    let (doc, line) = w.document("LANDED_COST_DELTA", "2027-01-20", 20, 200, 0)?;
    w.write(
        "inventory.adjust_cost",
        json!({"documentId":doc,"lineId":line,"lotId":root["lotIds"][0]}),
    )?;
    for (terminal, total) in [("SOLD_AT_PERIOD", 40), ("WRITE_OFF", 10), ("STOCK", 150)] {
        assert_eq!(w.scalar(&format!("SELECT sum(delta_minor) FROM inv_cost_adjustment_allocation WHERE org_id=?1 AND terminal_type='{terminal}'"))?,total);
    }
    assert_eq!((w.balance(WRITE_OFF.0)?, w.balance(INPUT_TAX.0)?), (110, 0));
    Ok(())
}

#[test]
fn stocktake_return_v1_v2_and_multi_member_sod07() -> Result {
    let mut w = Warehouse::new(Connection::open_in_memory()?, OrgId::generate(), json!({}))?;
    let date = "2026-12-20";
    let org = w.ctx.org_id.clone();
    let actor_1 = w.ctx.actor_id.clone();
    let actor_2 = ActorId::generate();
    let actor_3 = ActorId::generate();
    let mem_1 = id("mem")?;
    let mem_2 = id("mem")?;
    let mem_3 = id("mem")?;
    for (m, user) in [(&mem_1, &actor_1), (&mem_2, &actor_2), (&mem_3, &actor_3)] {
        w.db.execute(
            "INSERT INTO core_membership(org_id,id,created_at,user_id,role) VALUES(?1,?2,1,?3,'owner')",
            (org.as_str(), m, user.as_str()),
        )?;
    }
    install_cost_policy(&w)?;
    // Z224: 3_000_000 micro-units (3 units, total cost 300 RUB minor -> 100 per unit).
    w.move_units(date, 3, Some(300))?;
    let commission = json!({
        "members": [mem_1, mem_2],
        "method": "FIFO",
        "accountId": w.base["accountId"]
    });
    let v1_res = w.write(
        stocktake::OPEN,
        json!({
            "warehouseId": w.base["warehouseId"],
            "itemVariantId": w.base["itemVariantId"],
            "custody": "OWN",
            "commission": commission,
        }),
    )?;
    let v1_id = v1_res["aggregateId"].as_str().ok_or("v1 id")?.to_owned();
    let v1_key = json!({"stocktakeId": v1_id});

    // Cannot revise an unreturned sheet.
    refused(
        w.write(
            stocktake::OPEN,
            json!({
                "warehouseId": w.base["warehouseId"],
                "itemVariantId": w.base["itemVariantId"],
                "custody": "OWN",
                "commission": commission,
                "previousStocktakeId": v1_id,
            }),
        ),
        409,
    )?;

    // Both commission members record V1 = 2_000_000.
    w.write(
        stocktake::RECORD,
        json!({"stocktakeId": v1_id, "rawQtyMicro": "2000000"}),
    )?;
    w.ctx.actor_id = actor_2.clone();
    w.write(
        stocktake::RECORD,
        json!({"stocktakeId": v1_id, "rawQtyMicro": "2000000"}),
    )?;

    // Empty return reason rejected.
    w.ctx.actor_id = actor_3.clone();
    refused(
        w.write(
            stocktake::RETURN,
            json!({"stocktakeId": v1_id, "reason": "   "}),
        ),
        422,
    )?;

    // Chief accountant returns V1 with explicit reason; 0 write-offs.
    w.write(
        stocktake::RETURN,
        json!({"stocktakeId": v1_id, "reason": "Recheck warehouse shelf"}),
    )?;
    assert_eq!(w.balance(WRITE_OFF.0)?, 0);
    // Returning again, recording, or approving returned V1 all fail with 409.
    refused(
        w.write(
            stocktake::RETURN,
            json!({"stocktakeId": v1_id, "reason": "dup"}),
        ),
        409,
    )?;
    refused(w.write(stocktake::APPROVE, v1_key.clone()), 409)?;
    w.ctx.actor_id = actor_1.clone();
    refused(
        w.write(
            stocktake::RECORD,
            json!({"stocktakeId": v1_id, "rawQtyMicro": "2000000"}),
        ),
        409,
    )?;

    // Open V2 referencing returned V1.
    let v2_res = w.write(
        stocktake::OPEN,
        json!({
            "warehouseId": w.base["warehouseId"],
            "itemVariantId": w.base["itemVariantId"],
            "custody": "OWN",
            "commission": commission,
            "previousStocktakeId": v1_id,
        }),
    )?;
    let v2_id = v2_res["aggregateId"].as_str().ok_or("v2 id")?.to_owned();
    let v2_key = json!({"stocktakeId": v2_id});

    // Cannot branch a second revision off already-superseded V1.
    refused(
        w.write(
            stocktake::OPEN,
            json!({
                "warehouseId": w.base["warehouseId"],
                "itemVariantId": w.base["itemVariantId"],
                "custody": "OWN",
                "commission": commission,
                "previousStocktakeId": v1_id,
            }),
        ),
        409,
    )?;

    // Member 1 records V2 = 2_000_000; independent approver gets 409 until full quorum.
    w.write(
        stocktake::RECORD,
        json!({"stocktakeId": v2_id, "rawQtyMicro": "2000000"}),
    )?;
    w.ctx.actor_id = actor_3.clone();
    refused(w.write(stocktake::APPROVE, v2_key.clone()), 409)?;

    // Member 2 records V2 = 2_000_000.
    w.ctx.actor_id = actor_2.clone();
    w.write(
        stocktake::RECORD,
        json!({"stocktakeId": v2_id, "rawQtyMicro": "2000000"}),
    )?;

    // BOTH commission members (first AND second) are rejected by strict SOD-07 (403).
    for member_actor in [&actor_1, &actor_2] {
        w.ctx.actor_id = member_actor.clone();
        let err = w
            .write(stocktake::APPROVE, v2_key.clone())
            .expect_err("commission member must not self-approve");
        let prob = err.downcast_ref::<ProblemDetails>().ok_or("problem")?;
        assert_eq!(prob.status, 403);
        assert_eq!(prob.code, "aifina.auth.sod_conflict");
    }
    assert_eq!(w.balance(WRITE_OFF.0)?, 0);

    // Independent chief accountant approves V2 -> single write-off 1_000_000, remaining 2_000_000.
    w.ctx.actor_id = actor_3.clone();
    w.write(stocktake::APPROVE, v2_key.clone())?;
    assert_eq!(w.balance(WRITE_OFF.0)?, 100);
    let remaining: i64 =
        w.scalar("SELECT COALESCE(SUM(qty_micro),0) FROM inv_stock_movement WHERE org_id=?1")?;
    assert_eq!(remaining, 2_000_000);

    // Both parties read identical V2 reconciliation snapshot AND immutable V1 history.
    for reader in [&actor_1, &actor_3] {
        w.ctx.actor_id = reader.clone();
        let v2 = tax::query(&w.db, &w.ctx, stocktake::GET, &v2_key, NOW)?.data;
        assert_eq!(v2["status"], "CLOSED");
        assert_eq!(v2["revision"], 2);
        assert_eq!(v2["previousStocktakeId"], v1_id);
        assert_eq!(v2["previousReturnReason"], "Recheck warehouse shelf");
        assert_eq!(v2["bookQtyMicro"], "3000000");
        assert_eq!(v2["rawQtyMicro"], "2000000");
        assert_eq!(v2["varianceQtyMicro"], "-1000000");
        assert_eq!(v2["quorum"], 2);
        assert_eq!(v2["quorumMet"], true);
        assert_eq!(v2["approverUserId"], actor_3.as_str());
        assert_eq!(v2["approverMembershipId"], mem_3);
        assert!(v2["postingEntryId"].is_string());

        let v1 = tax::query(&w.db, &w.ctx, stocktake::GET, &v1_key, NOW)?.data;
        assert_eq!(v1["status"], "RETURNED");
        assert_eq!(v1["revision"], 1);
        assert_eq!(v1["returnReason"], "Recheck warehouse shelf");
        assert_eq!(v1["returnedBy"], actor_3.as_str());
        assert_eq!(v1["supersededByStocktakeId"], v2_id);
        assert!(v1["postingEntryId"].is_null());
    }

    // Queue listing returns [V2, V1] and supports status filtering.
    let all = tax::query(&w.db, &w.ctx, stocktake::LIST, &json!({}), NOW)?.data;
    assert_eq!(all["complete"], true);
    let items = all["items"].as_array().ok_or("items")?;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["stocktakeId"], v2_id);
    assert_eq!(items[1]["stocktakeId"], v1_id);
    let returned = tax::query(
        &w.db,
        &w.ctx,
        stocktake::LIST,
        &json!({"status": "RETURNED"}),
        NOW,
    )?
    .data;
    assert_eq!(returned["items"].as_array().ok_or("ret")?.len(), 1);
    assert_eq!(returned["items"][0]["stocktakeId"], v1_id);
    Ok(())
}

#[test]
fn invoice_trueup_by_sale_period() -> Result {
    let w = Warehouse::new(
        Connection::open_in_memory()?,
        OrgId::generate(),
        json!({"orderBased":true}),
    )?;
    let org = w.ctx.org_id.as_str();
    let receipt = w.move_units("2024-01-01", 4, Some(4000))?;
    w.move_units("2024-11-18", 1, None)?;
    w.move_units("2026-03-01", 3, None)?;
    let date = "2026-04-01";
    let (doc, line) = w.document(INVOICE, date, 4, 4400, 880)?;
    install_cost_policy(&w)?;
    for state in ["SOFT_CLOSED", "HARD_CLOSED", "BFO_APPROVED_SEALED"] {
        w.db.execute("UPDATE fin_period_lock SET lock_status=?2,lock_epoch=lock_epoch+1 WHERE org_id=?1 AND book_code='RSBU' AND period_id='2024-11'",[org,state])?;
    }
    evidence(&w, INVOICE, &doc, &line, 4400, 880)?;
    let match_line = json!({"documentId":doc,"lineId":line,"lotId":receipt["lotIds"][0]});
    w.write("inventory.match_invoice", match_line.clone())?;
    refused(w.write("inventory.match_invoice", match_line), 409)?;
    assert_eq!(
        w.scalar("SELECT count(*) FROM inv_cost_adjustment_allocation WHERE org_id=?1")?,
        2
    );
    assert_eq!(w.scalar("SELECT count(*) FROM fin_tax_amended_delta WHERE org_id=?1 AND err_year_tax_rate_bps=2000 AND tax_delta_minor=-20 AND source_line_no>0 AND currency='RUB'")?,1);
    assert_eq!(
        (
            w.balance(UNBILLED.0)?,
            w.balance(INPUT_TAX.0)?,
            w.balance(INVENTORY_CODE)?
        ),
        (0, 880, 0)
    );
    assert_eq!(w.scalar("SELECT COUNT(DISTINCT delta_minor) FROM inv_cost_adjustment_allocation WHERE org_id=?1 AND terminal_type='SOLD_AT_PERIOD' AND delta_minor IN (100,300)")?,2);
    assert_eq!(w.scalar("SELECT COUNT(*) FROM fin_tax_amended_delta d JOIN inv_cost_adjustment_allocation a ON a.org_id=d.org_id AND a.amendment_id=d.id AND a.posting_entry_id=d.source_entry_id AND a.posting_line_no=d.source_line_no JOIN fin_journal_line l ON l.org_id=d.org_id AND l.entry_id=d.source_entry_id AND l.line_no=d.source_line_no WHERE d.org_id=?1 AND a.delta_minor=100 AND l.nu_amount_minor=0 AND d.err_fiscal_year=2024 AND d.base_delta_minor=-100")?,1);
    assert_eq!(w.scalar("SELECT COUNT(*) FROM fin_entry_seal s JOIN fin_journal_entry j ON j.org_id=s.org_id AND j.id=s.entry_id JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id AND l.side='debit' WHERE s.org_id=?1 AND j.book_code='RSBU' AND (j.occurred_on,l.amount_minor) IN (('2024-01-01',4000),('2024-11-18',1000),('2026-03-01',3000))")?,3);
    assert_eq!(w.scalar("SELECT COUNT(*) FROM inv_cost_adjustment_allocation a JOIN fin_journal_line l ON l.org_id=a.org_id AND l.entry_id=a.posting_entry_id AND l.line_no=a.posting_line_no WHERE a.org_id=?1 AND a.delta_minor=300 AND a.amendment_id IS NULL AND l.nu_amount_minor=300")?,1);
    Ok(())
}

fn refused(r: Result<Value>, status: u16) -> Result {
    let e = r.expect_err("rejected stock action");
    let p = e.downcast_ref::<ProblemDetails>().ok_or("problem")?;
    assert_eq!(
        (p.status, p.code.as_str()),
        (status, "aifina.validation.invalid_payload")
    );
    Ok(())
}
fn install_cost_policy(w: &Warehouse) -> Result {
    let org = w.ctx.org_id.as_str();
    w.db.execute_batch(&seed_tax_pack_sql())?;
    let policy = json!({"materiality":money(100000),"simplified":true,"vatReceiptCutoffDay":25,"vatDeductionYears":3,"art54ClaimYears":3,"packSha256":TEST_PACK_SHA256,"ruleSnapshotHash":TEST_POLICY_SNAPSHOT_HASH,
        "roles":{"operatingExpenseCode":SOLD.0,"operatingIncomeCode":"90.01.1","pnlExpenseCode":"91.02","pnlIncomeCode":"91.01","equityExpenseCode":"84.01","equityIncomeCode":"84.01","vatInputCode":INPUT_TAX.0,"vatOutputCode":"68.02","payableCode":PAYABLE.0,"receivableCode":"62.01","mgmtExpenseCode":SOLD.1,"mgmtIncomeCode":"M.REV","mgmtPayableCode":PAYABLE.1,"mgmtReceivableCode":"M.AR","mgmtVatInputCode":INPUT_TAX.1,"mgmtVatOutputCode":"M.VAT_PAY"}});
    w.db.execute("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES(?1,?2,'2020-01-01',1,?3)",params![org,id("pol")?,policy.to_string()])?;
    for year in [2024, 2026] {
        w.db.execute("INSERT INTO tax_payer_state(org_id,id,created_at,metric_key,period_year,as_of,value_minor,raw_decimal,source_watermark,rebuilt_at) VALUES(?1,?2,1,'PROFIT_TAX_BASE',?3,?4,10000,'RUB',1,1)",params![org,id("tax")?,year,format!("{year}-01-01")])?;
    }
    Ok(())
}
fn evidence(w: &Warehouse, kind: &str, doc: &str, line: &str, net: i64, vat: i64) -> Result {
    let date = "2026-04-01";
    let org = w.ctx.org_id.as_str();
    let audit = id("sig")?;
    w.db.execute("INSERT OR IGNORE INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1)",[id("cur")?])?;
    w.db.execute("INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,accepted_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) VALUES(?1,?2,?3,?4,?4,?4,'RUB',2,?5,?6,?5+?6)",params![org,doc,kind,date,net,vat])?;
    w.db.execute("INSERT INTO doc_primary_line(org_id,id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) VALUES(?1,?2,?3,1,'400000000000','1100000000000',20,100,'HALF_UP',?4,?5,?4+?5)",params![org,line,doc,net,vat])?;
    w.db.execute("INSERT INTO doc_edo_envelope(org_id,id,document_id,operator_code,box_id,counterparty_participant_id) VALUES(?1,?2,?3,'operator','box','party')",(org,&audit,doc))?;
    w.db.execute("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES(?1,?2,?2,?3,X'01',1)",params![org,audit,jcs_sha256_hex(&audit)?])?;
    w.db.execute("INSERT INTO doc_ukep_challenge(org_id,id,envelope_id,actor_id,session_id,challenge_jcs,payload_ref) VALUES(?1,?2,?2,?3,?4,'{}','payload')",params![org,audit,w.ctx.actor_id.as_str(),w.ctx.session_id.as_str()])?;
    w.db.execute("INSERT INTO doc_ukep_signature(org_id,id,envelope_id,actor_id,challenge_id,signer_vault_id,payload_streebog256,cms_der,cades_level,inspection_jcs) VALUES(?1,?2,?2,?3,?2,?2,zeroblob(32),X'01','CADES_BES','{}')",params![org,audit,w.ctx.actor_id.as_str()])?;
    Ok(())
}

#[path = "../../tests/stock_reconciliation/lineage.rs"]
mod lineage;
