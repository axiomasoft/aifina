//! Warehouse writer acceptance on SQLite STRICT with enforced foreign keys.
use super::{
    stock_traceability::{GET, PREPARE, RECEIPT},
    tax,
};
use crate::engines::trade_traceability::WithdrawalTask;
use aifina_config_trade::{
    stocktake,
    unbilled::{INVENTORY, WRITE_OFF},
};
use aifina_core::*;
use aifina_testkit::{license::test_signing_key, month_close_fixtures::rub_json};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::Signer;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const DATE: &str = "2026-04-15";
const NOW: i64 = 1_800_000_000_000;
const SCAN: &str = "010001234567890521A91B\x1d91key\x1d92sig";
const UNIT: &str = "010001234567890521A91B";
const RNPT: &str = "00000001/000002/0000003/0004";
fn id(p: &str) -> Result<String> {
    Ok(PrefixedUlid::generate(p)?.to_string())
}
struct Fixture {
    db: Connection,
    ctx: TenantCtx,
    base: Value,
    dest: String,
}
impl Fixture {
    fn new(channel: Option<&str>, customs: bool) -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;")?;
        db.execute_batch(include_str!(
            "../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        super::journal::apply_journal_migration(&db)?;
        db.execute_batch(include_str!("../../sql/sys_outbox.sql"))?;
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "standalone_owner".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            correlation_id: CommandReceiptId::generate(),
            policy_epoch: 1,
            staff_epoch: 1,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let org = ctx.org_id.as_str();
        let (sku, item, wh, dest) = (id("sku")?, id("itm")?, id("whs")?, id("whs")?);
        let key = hex::encode(test_signing_key().verifying_key().as_bytes());
        let policy = json!({"traceability":{"skus":{&sku:{"marked":channel.is_some(),"customs":customs,"channel":channel}},"taxProfiles":{"2026-01-01":"USN_VAT_5"},"accounts":{"agentInventory":["45.01","M.AGENT"],"goodsInventory":["41.01",INVENTORY]},"confirmationKeys":{"inventory.transfer":key,RECEIPT:key,"inventory.remark":key}}});
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",params![org,ctx.tenant_id.as_str(),policy.to_string()])?;
        for (k, v, data) in [
            ("warehouse", &wh, json!({})),
            ("warehouse", &dest, json!({})),
            ("item", &item, json!({})),
            ("item_variant", &sku, json!({"itemId":item})),
        ] {
            db.execute("INSERT INTO cst_record(org_id,id,entity_key,data_json,is_sandbox,created_at,updated_at) VALUES(?1,?2,?3,?4,0,1,1)",params![org,v,k,data.to_string()])?;
        }
        let stock = AccountId::generate();
        for code in [
            "41.01",
            "45.01",
            INVENTORY,
            "M.AGENT",
            WRITE_OFF.0,
            WRITE_OFF.1,
        ] {
            let account = if code == "41.01" {
                stock.clone()
            } else {
                AccountId::generate()
            };
            let book = if code.starts_with("M.") {
                "MGMT"
            } else {
                "RSBU"
            };
            db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,?4,'active','RUB','2020-01-01')",params![org,account.as_str(),code,book])?;
            db.execute("INSERT INTO fin_account_version(org_id,id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu) VALUES(?1,?2,?3,?4,1,'balance','active',1,'{}','/','2020-01-01',1,?5)",params![org,id("acv")?,account.as_str(),code,book=="RSBU"])?;
        }
        db.execute_batch("COMMIT")?;
        Ok(Self {
            db,
            ctx,
            base: json!({"warehouseId":wh,"itemVariantId":sku,"accountId":stock,"method":"FIFO","custody":"OWN"}),
            dest,
        })
    }
    fn movement(&self, qty: i64, net: i64, title: bool) -> Result<Value> {
        let (doc, line) = (id("doc")?, id("lin")?);
        let org = self.ctx.org_id.as_str();
        let scaled = (i128::from(qty) * QtyScaled11::SCALE).to_string();
        let mut ext = json!({});
        if title {
            let fixture: Value = serde_json::from_str(include_str!(
                "../../../aifina-testkit/fixtures/primary_document/create.json"
            ))?;
            ext = fixture["renderData"].clone();
            ext["sellerTitle"]["transferOnly"] = json!(true);
            ext["sellerTitle"]["agentTransfer"] = json!(true);
        }
        self.db.execute("INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,?2,1,'STOCK',1,?3,'DRAFT','RUB',?4,0,'UI',?5,1)",params![org,doc,DATE,net,ext.to_string()])?;
        self.db.execute("INSERT INTO doc_line(org_id,id,document_id,line_no,created_at,product_ref,qty_scaled11,price_minor,amount_minor,tax_amount_minor,ext) VALUES(?1,?2,?3,1,1,?4,?5,?6,?6,0,'{}')",params![org,line,doc,self.base["itemVariantId"].as_str(),scaled,net])?;
        if title {
            self.db.execute("INSERT OR IGNORE INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1)",[id("cur")?])?;
            self.db.execute("INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) VALUES(?1,?2,'UPD_503',?3,?3,'RUB',2,?4,0,?4)",params![org,doc,DATE,net])?;
            self.db.execute("INSERT INTO doc_primary_line(org_id,id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) VALUES(?1,?2,?3,1,?4,?5,0,100,'HALF_UP',?6,0,?6)",params![org,line,doc,scaled,(i128::from(net)*1_000_000_000).to_string(),net])?;
            self.db.execute("INSERT INTO doc_line_marking_trace(org_id,id,line_id,trace_no,code) VALUES(?1,?2,?3,1,?4)",params![org,id("trc")?,line,UNIT])?;
        }
        self.db.execute("UPDATE doc_header SET number=id,status='POSTED',posted_at=1,posted_by=?3 WHERE org_id=?1 AND id=?2",params![org,doc,self.ctx.actor_id.as_str()])?;
        let mut v = self.base.clone();
        v["basisId"] = json!(doc);
        v["qtyMicro"] = json!((qty * QtyMicro::SCALE).to_string());
        v["traceability"] = json!({"lineId":line});
        Ok(v)
    }
    fn write(&self, key: &str, v: &Value) -> Result<Value> {
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        self.db.execute_batch("BEGIN IMMEDIATE")?;
        let idem = jcs_sha256_hex(&(key, v))?;
        let result = tax::command(&self.db, &ctx, key, v, &idem, NOW);
        self.db
            .execute_batch(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
        Ok(serde_json::from_str(&result?)?)
    }
    fn receive(&self, qty: i64, amount: i64, marked: bool, customs: bool) -> Result<Value> {
        let mut v = self.movement(qty, amount, false)?;
        v["cost"] = rub_json(amount);
        v["acquisitionDate"] = json!(DATE);
        if marked {
            v["traceability"]["scans"] = json!([SCAN]);
        }
        if customs {
            v["traceability"]["batch"] =
                json!({"rnpt":RNPT,"origin":"004","commodity_code":"0123456789"});
        }
        self.write("inventory.receive", &v)
    }
    fn unit(&self) -> Result<Value> {
        Ok(tax::query(&self.db, &self.ctx, GET, &json!({"sgtin":UNIT}), NOW)?.data)
    }
    fn scalar<T: rusqlite::types::FromSql>(&self, sql: &str) -> Result<T> {
        Ok(self
            .db
            .query_row(sql, [self.ctx.org_id.as_str()], |r| r.get(0))?)
    }
    fn sign(&self, kind: &str, facts: &impl serde::Serialize) -> Result<String> {
        Ok(hex::encode(
            test_signing_key()
                .sign(&canonicalize_jcs_bytes(&(&self.ctx.org_id, kind, facts))?)
                .to_bytes(),
        ))
    }
}
const TASK_COUNT: &str =
    "SELECT count(*) FROM sys_outbox WHERE org_id=?1 AND topic='SellerWithdrawalTask'";
#[test]
fn agent_transfer() -> Result {
    let f = Fixture::new(Some("FBO"), true)?;
    let received = f.receive(1, 501, true, true)?;
    let mut v = f.movement(1, 501, true)?;
    v["toWarehouseId"] = json!(f.dest);
    v["traceability"]["scans"] = json!([UNIT]);
    let facts = json!([
        v["basisId"],
        v["traceability"]["lineId"],
        [v["itemVariantId"], v["warehouseId"]],
        f.dest,
        [UNIT]
    ]);
    v["traceability"]["confirmation"] = json!(f.sign("inventory.transfer", &facts)?);
    let transfer = f.write("inventory.transfer", &v)?;
    let unit = f.unit()?;
    assert_eq!(unit["state"], "FBO_AGENT_00005");
    assert_eq!(unit["warehouseId"], f.dest);
    assert_eq!(unit["rootLotId"], received["lotIds"][0]);
    assert_eq!(unit["lotId"], transfer["lotIds"][0]);
    assert_eq!(unit["rnpt"], RNPT);
    let lines:String=f.scalar("SELECT group_concat(v.code||':'||l.side||':'||l.amount_minor,',' ORDER BY l.line_no) FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id WHERE l.org_id=?1 AND l.book_code='RSBU'")?;
    assert_eq!(lines, "45.01:debit:501,41.01:credit:501");
    assert_eq!(
        f.scalar::<i64>(
            "SELECT count(*) FROM fin_journal_corr_pair WHERE org_id=?1 AND book_code='RSBU'"
        )?,
        1
    );
    assert_eq!(f.scalar::<i64>(TASK_COUNT)?, 0);
    let raw:String=f.scalar("SELECT payload_jcs->>'xmlBase64' FROM sys_outbox WHERE org_id=?1 AND topic='AgentTransferDocument'")?;
    let bytes = STANDARD.decode(raw)?;
    let (xml, errors) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&bytes);
    assert!(
        !errors
            && xml.contains(r#"Функция="ДОП""#)
            && xml.contains(r#"<ДопСвФХЖ1 СпОбстФДОП="00005""#)
            && xml.contains(&format!("<КИЗ>{UNIT}</КИЗ>"))
    );
    Ok(())
}
#[test]
fn seller_withdrawal() -> Result {
    let f = Fixture::new(Some("OZON_FBS"), false)?;
    f.receive(1, 501, true, false)?;
    let mut v = f.movement(1, 501, false)?;
    let err = f.write(PREPARE, &v).expect_err("missing scan");
    let err = err.downcast_ref::<ProblemDetails>().ok_or("problem")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.marking.fbs_kiz_scan_required")
    );
    assert_eq!(f.scalar::<i64>(TASK_COUNT)?, 0);
    assert_eq!(f.unit()?["state"], "IN_STOCK");
    v["traceability"]["scans"] = json!([SCAN]);
    let prepared = f.write(PREPARE, &v)?;
    let pending = f.unit()?;
    assert_eq!(pending["state"], "FBS_WITHDRAWAL_PENDING");
    assert_eq!(pending["deadline"], DATE);
    assert_eq!(prepared, f.write(PREPARE, &v)?);
    assert_eq!(f.scalar::<i64>(TASK_COUNT)?, 1);
    v["traceability"]["taskId"] = prepared["aggregateId"].clone();
    assert!(f.write("inventory.issue", &v).is_err());
    let saved: String = f.scalar(
        "SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic='SellerWithdrawalTask'",
    )?;
    let task: WithdrawalTask = serde_json::from_str(&saved)?;
    let issued = NOW / 1000;
    let proof = serde_json::from_value(
        json!({"actorUserId":f.ctx.actor_id,"sessionId":f.ctx.session_id,"proofToken":"verified","issuedAtEpochSeconds":issued,"maxAgeSeconds":300}),
    )?;
    let mut evidence: aifina_authz::TrustedMfaEvidence = serde_json::from_value(
        json!({"actorUserId":f.ctx.actor_id,"sessionId":f.ctx.session_id,"verified":true,"factorKind":"webauthn_passkey","issuedAtEpochSeconds":issued,"boundOperation":"inventory.withdrawal.submit"}),
    )?;
    assert_eq!(
        task.authorize(&f.ctx, Some(&proof), Some(&evidence), issued)
            .expect_err("unbound proof")
            .status,
        403
    );
    evidence.bound_account = Some(jcs_sha256_hex(&task)?);
    task.authorize(&f.ctx, Some(&proof), Some(&evidence), issued)?;
    let mut receipt = json!({"taskId":task.id,"signature":f.sign(RECEIPT,&"other task")?});
    assert!(f.write(RECEIPT, &receipt).is_err());
    assert_eq!(f.unit()?, pending);
    receipt["signature"] = json!(f.sign(RECEIPT, &task)?);
    f.write(RECEIPT, &receipt)?;
    assert_eq!(f.unit()?["state"], "WITHDRAWN_SOLD");
    f.write("inventory.issue", &v)?;
    assert_eq!(
        f.scalar::<i64>("SELECT SUM(remaining_qty_micro) FROM inv_cost_lot_state WHERE org_id=?1")?,
        0
    );
    Ok(())
}
#[test]
fn routed_lot() -> Result {
    let mut f = Fixture::new(None, true)?;
    f.receive(2, 1001, false, true)?;
    let sale = f.movement(1, 1500, false)?;
    let first = f.write("inventory.issue", &sale)?;
    let recorder = id("mem")?;
    let approver = ActorId::generate();
    for (m, user) in [(&recorder, &f.ctx.actor_id), (&id("mem")?, &approver)] {
        f.db.execute("INSERT INTO core_membership(org_id,id,created_at,user_id,role) VALUES(?1,?2,1,?3,'owner')",(f.ctx.org_id.as_str(),m,user.as_str()))?;
    }
    let opened=f.write("inventory.stocktake.open",&json!({"warehouseId":f.base["warehouseId"],"itemVariantId":f.base["itemVariantId"],"custody":"OWN","commission":{"members":[recorder],"method":"FIFO","accountId":f.base["accountId"]}}))?;
    let id = &opened["aggregateId"];
    f.write(
        stocktake::RECORD,
        &json!({"stocktakeId":id,"rawQtyMicro":"0"}),
    )?;
    f.ctx.actor_id = approver;
    let doc = f.movement(1, 500, false)?;
    f.write(stocktake::APPROVE,&json!({"stocktakeId":id,"traceability":{"documentId":doc["basisId"],"lineId":doc["traceability"]["lineId"]}}))?;
    let sql = "SELECT group_concat(destination||':'||ex_vat_minor,',' ORDER BY operation_kind) FROM inv_rnpt_report_entry WHERE org_id=?1";
    assert_eq!(
        f.scalar::<String>(sql)?,
        "KND_1169010:1001,VAT_SECTION_9:501,KND_1169010:500"
    );
    assert_eq!(
        f.scalar::<i64>(
            "SELECT count(DISTINCT basis_operation_id) FROM inv_rnpt_report_entry WHERE org_id=?1"
        )?,
        3
    );
    assert_eq!(f.write("inventory.issue", &sale)?, first);
    assert_eq!(
        f.scalar::<i64>("SELECT count(*) FROM inv_rnpt_report_entry WHERE org_id=?1")?,
        3
    );
    Ok(())
}

#[path = "../../tests/stock_traceability/packing.rs"]
mod packing;
