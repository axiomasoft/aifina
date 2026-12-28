//! Shared request vectors and independently calculated outcomes.
use aifina_core::*;
use aifina_testkit::{
    document_scenario::Call, license::test_signing_key, month_close_fixtures::rub_json,
};
use ed25519_dalek::Signer;
use serde_json::{Value, json};
pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const CONFIRM: &str = "inventory.withdrawal.receipt";
pub(super) const RECORD: &str = "inventory.stocktake.record";
pub(super) const APPROVE: &str = "inventory.stocktake.approve_writeoff";
pub(super) const INVALID: &str = "aifina.validation.invalid_payload";
const PREPARE: &str = "inventory.shipment.prepare";
const RECEIVE: &str = "inventory.receive";
const ISSUE: &str = "inventory.issue";
const RNPT: &str = "00000001/000002/0000003/0004";
const ROOT: &str = "000123456000000012";
const A: &str = "000000000000000017";
const B: &str = "000000000000000024";
pub(super) const DOCS: [(usize, i64, i64); 16] = [
    (1, 1, 100),
    (2, 1, 0),
    (3, 2, 0),
    (4, 2, 0),
    (5, 1, 110),
    (6, 3, 330),
    (7, 20, 2000),
    (8, 1, 0),
    (9, 1, 0),
    (10, 1, 0),
    (11, 2, 200),
    (12, 1, 0),
    (14, 1, 30),
    (20, 20, 2001),
    (21, 10, 2500),
    (22, 10, 2500),
];
pub(super) fn date(i: usize) -> &'static str {
    match i {
        1 | 2 => "2026-01-01",
        20 => "2026-03-31",
        _ => "2026-04-01",
    }
}
pub(super) fn id(prefix: &str, i: usize) -> String {
    format!("{prefix}_01J{i:023}")
}
pub(super) fn filter(marked: bool) -> Value {
    json!({"warehouseId":id("whs",1),"itemVariantId":id("sku",if marked{2}else{1})})
}
fn marks(start: usize) -> Vec<String> {
    (start..start + 10)
        .map(|i| format!("010001234567890521S{i:02}\u{1d}91key\u{1d}92sig"))
        .collect()
}
pub(super) fn movement(i: usize) -> Call {
    let (_, qty, net) = DOCS.into_iter().find(|r| r.0 == i).expect("document");
    let mut body = filter(i >= 20);
    body["method"] = json!("FIFO");
    body["custody"] = json!("OWN");
    body["accountId"] = json!(id("acc", 1));
    body["basisId"] = json!(id("doc", i));
    body["qtyMicro"] = json!((qty * QtyMicro::SCALE).to_string());
    let receive = matches!(i, 5 | 6 | 7 | 11 | 20);
    if receive {
        body["cost"] = rub_json(net);
        body["acquisitionDate"] = json!(date(i));
    }
    if i == 20 {
        body["traceability"] = json!({"lineId":id("lin",i),"batch":{"rnpt":RNPT,"origin":"004","commodity_code":"0123456789"},
            "osu":{"qtyMicro":"20000000"},"packing":[{"sscc":ROOT,"children":[A,B]},{"sscc":B,"scans":marks(10)},{"sscc":A,"scans":marks(0)}]});
    } else if i >= 21 {
        body["traceability"] = json!({"lineId":id("lin",i),"scans":marks(0)});
    }
    Call::new(
        if receive { RECEIVE } else { ISSUE },
        &format!("move-{i}"),
        body,
    )
}
pub(super) fn record(sheet: &str, tag: &str) -> Call {
    Call::new(
        RECORD,
        tag,
        json!({"stocktakeId":sheet,"rawQtyMicro":"18000000"}),
    )
}
#[derive(Debug)]
pub(super) struct Receipt(pub String, pub String, pub bool);
pub(super) type Outcome = Result<Receipt, (u16, String)>;
pub(super) fn denied(r: Outcome, status: u16, code: &str) {
    assert_eq!(r.expect_err("denied"), (status, code.into()));
}
async fn race(
    send: &impl AsyncFn(Call) -> Outcome,
    a: Call,
    b: Call,
    reverse: bool,
) -> (Outcome, Outcome) {
    let gate = tokio::sync::Barrier::new(2);
    let enter = async |c| {
        gate.wait().await;
        send(c).await
    };
    if reverse {
        let (y, x) = tokio::join!(enter(b), enter(a));
        (x, y)
    } else {
        tokio::join!(enter(a), enter(b))
    }
}
async fn duplicate(send: &impl AsyncFn(Call) -> Outcome, cmd: Call, reverse: bool) -> Receipt {
    let (a, b) = race(send, cmd.clone(), cmd, reverse).await;
    let (a, b) = (a.expect("first"), b.expect("second"));
    assert_eq!((&a.0, &a.1), (&b.0, &b.1));
    assert_ne!(a.2, b.2);
    a
}
pub(super) struct Saved {
    pub sheet: String,
    pub shipment: usize,
    pub task: String,
    pub receipt: String,
}
pub(super) async fn inventory(send: impl AsyncFn(Call) -> Outcome, reverse: bool) -> Saved {
    let mut foreign = movement(5);
    foreign.body["warehouseId"] = json!(id("whs", 2));
    foreign.idempotency.push_str("-foreign");
    denied(send(foreign).await, 422, INVALID);
    let (x, y) = race(&send, movement(3), movement(4), reverse).await;
    x.expect("short A");
    y.expect("short B");
    let (x, y) = race(&send, movement(5), movement(6), reverse).await;
    x.expect("first cover");
    y.expect("second cover");
    let adjust = Call::new(
        "inventory.adjust_cost",
        "landed",
        json!({"documentId":id("doc",14),"lineId":id("lin",14),"lotId":id("stk",1)}),
    );
    duplicate(&send, adjust, reverse).await;
    let receipt = duplicate(&send, movement(7), reverse).await.0;
    let mut open = filter(false);
    open["custody"] = json!("OWN");
    open["commission"] =
        json!({"members":[id("mem",1),id("mem",2)],"accountId":id("acc",1),"method":"FIFO"});
    let sheet = send(Call::new("inventory.stocktake.open", "sheet", open))
        .await
        .expect("snapshot")
        .1;
    for i in 8..=11 {
        send(movement(i)).await.expect("movement");
    }
    let mut bad = movement(20);
    bad.idempotency.push_str("-domestic");
    bad.body["traceability"]["batch"]["origin"] = json!("643");
    denied(send(bad).await, 422, INVALID);
    send(movement(20)).await.expect("nested receipt");
    let prepare = |i| Call::new(PREPARE, &format!("prepare-{i}"), movement(i).body);
    let (x, y) = race(&send, prepare(21), prepare(22), reverse).await;
    let (shipment, task, loser) = match x {
        Ok(r) => (21, r.1, y),
        Err(e) => (22, y.expect("second preparation").1, Err(e)),
    };
    denied(loser, 409, "aifina.conflict.revision_mismatch");
    Saved {
        sheet,
        shipment,
        task,
        receipt,
    }
}
impl Saved {
    pub(super) fn confirmation(&self, org: &OrgId, payload: &str) -> Check<Call> {
        let task: Value = serde_json::from_str(payload)?;
        assert_eq!(task["id"], self.task);
        assert_eq!(task["due"], "2026-04-01");
        assert_eq!(task["document"], id("doc", self.shipment));
        assert_eq!(
            task["units"],
            json!(
                (0..10)
                    .map(|i| format!("010001234567890521S{i:02}"))
                    .collect::<Vec<_>>()
            )
        );
        assert_eq!(task.as_object().expect("signed fields").len(), 7);
        assert!(!payload.contains("92sig"));
        let sig = test_signing_key().sign(&canonicalize_jcs_bytes(&(org, CONFIRM, task))?);
        Ok(Call::new(
            CONFIRM,
            "signed",
            json!({"taskId":self.task,"signature":hex::encode(sig.to_bytes())}),
        ))
    }
    pub(super) fn approval(&self) -> Call {
        Call::new(APPROVE, "approve", json!({"stocktakeId":self.sheet}))
    }
    pub(super) async fn count(
        &self,
        send: impl AsyncFn(Call) -> Outcome,
        approve: impl AsyncFn(Call) -> Outcome,
        reverse: bool,
    ) {
        let approval = self.approval();
        denied(approve(approval).await, 409, INVALID);
        let (vote, late) = race(&send, record(&self.sheet, "vote"), movement(12), reverse).await;
        vote.expect("quorum");
        late.expect("later movement");
        denied(send(self.approval()).await, 403, "aifina.auth.sod_conflict");
        denied(
            approve(self.approval()).await,
            500,
            "aifina.tax.storage_error",
        );
    }
    pub(super) async fn finish(
        &self,
        send: impl AsyncFn(Call) -> Outcome,
        approve: impl AsyncFn(Call) -> Outcome,
        reverse: bool,
        confirm: Call,
    ) {
        duplicate(&approve, self.approval(), reverse).await;
        let mut bad = confirm.clone();
        bad.body["signature"] = json!("00".repeat(64));
        bad.idempotency.push_str("-bad");
        denied(send(bad).await, 403, "aifina.auth.ai_execution_forbidden");
        send(confirm).await.expect("signed receipt");
        let sale = |i| {
            let mut sale = movement(i);
            sale.body["traceability"]["taskId"] = json!(self.task);
            sale
        };
        let (issued, other) = race(
            &send,
            sale(self.shipment),
            sale(43 - self.shipment),
            reverse,
        )
        .await;
        issued.expect("matched withdrawal");
        denied(other, 409, INVALID);
    }
    pub(super) async fn replay(
        &self,
        send: impl AsyncFn(Call) -> Outcome,
        approve: impl AsyncFn(Call) -> Outcome,
        confirm: Call,
        code: &str,
    ) {
        let (x, y) = race(&approve, self.approval(), self.approval(), true).await;
        assert!(x.expect("durable replay").2);
        assert!(y.expect("durable replay").2);
        for (a, b) in [
            (confirm, movement(20)),
            (movement(5), movement(6)),
            (movement(3), movement(4)),
        ] {
            let (x, y) = race(&send, a, b, true).await;
            assert!(x.expect("durable replay").2);
            assert!(y.expect("durable replay").2);
        }
        assert!(
            send(record(&self.sheet, "vote"))
                .await
                .expect("durable replay")
                .2
        );
        let mut changed = movement(7);
        assert_eq!(
            send(changed.clone()).await.expect("receipt").0,
            self.receipt
        );
        changed.body["qtyMicro"] = json!("1000000");
        denied(
            send(changed).await,
            aifina_testkit::document_scenario::idempotency_mismatch_status(code),
            code,
        );
    }
}

pub(super) async fn projections(read: impl AsyncFn(&str, Value) -> Result<Value, String>) -> Check {
    for (marked, expected) in [(true, "10000000"), (false, "17000000")] {
        let page = read("inventory.balance", filter(marked)).await?;
        assert_eq!(page["availableQtyMicro"], expected);
    }
    let mut lot = None;
    for (serial, state) in [("S00", "WITHDRAWN_SOLD"), ("S19", "IN_STOCK")] {
        let unit = read(
            "inventory.traceability.get",
            json!({"sgtin":format!("010001234567890521{serial}")}),
        )
        .await?;
        assert_eq!(unit["state"], state);
        assert_eq!(unit["rnpt"], RNPT);
        assert_eq!(unit["warehouseId"], id("whs", 1));
        let root = StockId::parse(unit["rootLotId"].as_str().ok_or("root")?)?;
        assert_eq!(unit["lotId"], root.as_str());
        if let Some(previous) = lot {
            assert_eq!(previous, root);
        }
        lot = Some(root);
        assert!(!canonicalize_jcs_string(&unit)?.contains("92sig"));
    }
    Ok(())
}
