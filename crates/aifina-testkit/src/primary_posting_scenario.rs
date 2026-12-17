//! Shared posting contract for the native writer and PG command bus.
pub mod evidence;
use crate::document_scenario::Call;
use aifina_core::{CommandReceiptId, jcs_sha256_hex};
use evidence::*;
use serde_json::{Value, json};

/// Test setup or transport error.
pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Receipt, replay flag, aggregate, or exact diagnostic.
pub type Reply = Result<(String, bool, String), (u16, String, String)>;

/// Lifecycle and connection-specific operations.
#[expect(
    async_fn_in_trait,
    reason = "Tests run local futures over borrowed host connections"
)]
pub trait Host {
    /// Actual host-specific fingerprint conflict code.
    const MISMATCH: &'static str;
    /// Count committed primary posting events on this host.
    const POST_EFFECTS: &'static str;
    /// Success identities and keys scoped to the current organization.
    const RECEIPTS: &'static str;
    /// Dispatch preserving the original receipt.
    async fn send(&self, c: Call) -> Reply;
    /// Release two independent calls at a barrier.
    async fn race(&self, a: Call, b: Call) -> Res<(Reply, Reply)>;
    /// Read through the typed document repository.
    async fn get(&self) -> Res<Value>;
    /// Ordered scoped projection with org in the first parameter.
    async fn rows(&self, sql: &str) -> Res<Vec<String>>;
    /// Fail after staging all effects, before commit.
    async fn interrupt(&self, c: Call) -> Res;
    /// Discard connections and all held runtime state.
    async fn reopen(&mut self) -> Res;
    /// Install the journal hook for the stock posting.
    async fn install(&self) -> Res;
}

/// Stock control document.
pub const DOC: &str = "doc_00000000000000000000000001";
const LINE: &str = "lin_00000000000000000000000002";
const AGREEMENT: &str = "ctr_00000000000000000000000001";
const OTHER: &str = "ctr_00000000000000000000000002";
const INVALID: &str = "aifina.validation.invalid_payload";
const HIDDEN: &str = "aifina.resource.not_found";
const REVISION: &str = "aifina.ledger.draft_revision_conflict";

/// Stock draft used also by the HTTP route contract.
pub fn draft() -> Res<Call> {
    Ok(Call::new(
        "docs.create_primary",
        "stock-create",
        serde_json::from_str(include_str!("../fixtures/primary_document/create.json"))?,
    ))
}
/// Exact single-resource stock post.
pub fn stock() -> Res<Call> {
    let mut body: Value =
        serde_json::from_str(include_str!("../fixtures/primary_document/post.json"))?;
    body["docId"] = json!(DOC);
    Ok(Call::new("docs.post_primary", "stock-post", body))
}
fn payment(n: u8, minor: i64, agreement: &str) -> Res<(Call, Call)> {
    let id = format!("doc_{n:026}");
    let line = format!("lin_{n:026}");
    let mut body = draft()?.body;
    body["agreementId"] = json!(agreement);
    body["renderData"] = json!({"agreementId":OTHER,"priorCash":"0"});
    let doc = &mut body["document"];
    doc["header"]["id"] = json!(id);
    doc["advance_invoices"] = json!([]);
    let totals = json!({"net":{"minor":minor.to_string(),"currency":"RUB"},
        "vat":{"minor":"0","currency":"RUB"},"gross":{"minor":minor.to_string(),"currency":"RUB"}});
    doc["header"]["totals"] = json!(totals);
    doc["lines"] = json!([{"id":line,"qty_scaled_11":"100000000000","price_scaled_11":(minor*1_000_000_000).to_string(),
        "vat_rate":{"num":0,"den":1},"rounding":"HALF_UP","totals":totals,"traces":[]}]);
    let post = json!({"docId":id,"expectedDraftRevision":1,"resources":{(line):{
        "scopeKind":"CASH_DESK_50","warehouseId":"dsk_00000000000000000000000010","itemVariantId":"acc_00000000000000000000000011"}}});
    Ok((
        Call::new("docs.create_primary", &format!("cash-create-{n}"), body),
        Call::new("docs.post_primary", &format!("cash-post-{n}"), post),
    ))
}

fn accepted(reply: Reply, c: &Call, replay: bool) -> Res<String> {
    let (receipt, flag, id) = reply.map_err(|e| format!("{}: {e:?}", c.idempotency))?;
    CommandReceiptId::parse(&receipt)?;
    assert_eq!(flag, replay);
    let expected = if c.key == "docs.create_primary" {
        &c.body["document"]["header"]["id"]
    } else {
        &c.body["docId"]
    };
    assert_eq!(expected, &id);
    Ok(receipt)
}
fn denied(reply: Reply, status: u16, code: &str) {
    assert_eq!(
        reply.as_ref().err().map(|(s, c, _)| (*s, c.as_str())),
        Some((status, code)),
        "{reply:?}"
    );
}
async fn digest<H: Host>(h: &H, generated: bool) -> Res<String> {
    let mut output = Vec::new();
    for sql in BUSINESS {
        output.push(h.rows(sql).await?);
    }
    if generated {
        for sql in GENERATED {
            output.push(h.rows(sql).await?);
        }
        output.push(h.rows(H::RECEIPTS).await?);
        output.push(vec![jcs_sha256_hex(&h.get().await?)?]);
    }
    Ok(jcs_sha256_hex(&output)?)
}
async fn reject(h: &impl Host, c: Call, status: u16, code: &str) -> Res {
    let before = digest(h, true).await?;
    denied(h.send(c).await, status, code);
    assert_eq!(digest(h, true).await?, before);
    Ok(())
}
async fn win(
    h: &impl Host,
    pair: [Call; 2],
    serial: Option<usize>,
    error: (u16, &str),
) -> Res<(usize, String)> {
    let [a, b] = &pair;
    let (left, right) = match serial {
        None => h.race(a.clone(), b.clone()).await?,
        Some(0) => (h.send(a.clone()).await, h.send(b.clone()).await),
        Some(_) => {
            let r = h.send(b.clone()).await;
            (h.send(a.clone()).await, r)
        }
    };
    let (n, winner, loser) = if left.is_ok() {
        (0, left, right)
    } else {
        (1, right, left)
    };
    let receipt = accepted(winner, &pair[n], false)?;
    denied(loser, error.0, error.1);
    Ok((n, receipt))
}
async fn interrupted(h: &mut impl Host, cmd: &Call) -> Res {
    let before = digest(h, true).await?;
    h.interrupt(cmd.clone()).await?;
    h.reopen().await?;
    assert_eq!(digest(h, true).await?, before);
    Ok(())
}
async fn controls<H: Host>(h: &H) -> Res {
    assert_eq!(h.rows(GRAPH).await?, ORIGINAL);
    let view = h.get().await?;
    assert_eq!(
        view["header"]["totals"]["gross"],
        json!({"minor":"14884","currency":"RUB"})
    );
    assert_eq!(view["lines"][0]["traces"][0]["code"], "LOT-7");
    assert_eq!(view["advance_invoices"][0]["invoice_number"], "А-7");
    for (field, id) in [
        ("warehouseId", "whs_00000000000000000000000099"),
        ("itemVariantId", "sku_00000000000000000000000099"),
    ] {
        let mut c = stock()?;
        c.idempotency.push_str(field);
        c.body["resources"][LINE][field] = json!(id);
        reject(h, c, 404, HIDDEN).await?;
    }
    let mut missing = stock()?;
    missing.idempotency.push_str("-missing");
    missing.body["resources"][LINE]["scopeKind"] = json!("CASH_DESK_50");
    reject(h, missing, 422, INVALID).await?;
    let mut untrusted = stock()?;
    untrusted.idempotency.push_str("-untrusted");
    untrusted.body["priorCash"] = json!({"minor":"0","currency":"RUB"});
    reject(h, untrusted, 400, INVALID).await?;
    let (foreign, _) = payment(21, 1, "ctr_00000000000000000000000099")?;
    reject(h, foreign, 404, HIDDEN).await?;
    let (mut advance, _) = payment(22, 1, AGREEMENT)?;
    advance.body["document"]["advance_invoices"] =
        draft()?.body["document"]["advance_invoices"].take();
    let link = &mut advance.body["document"]["advance_invoices"][0];
    link["id"] = json!("lnk_00000000000000000000000022");
    link["advance_invoice_id"] = json!("doc_00000000000000000000000099");
    reject(h, advance, 404, HIDDEN).await?;
    let mut locked = stock()?;
    locked.idempotency.push_str("-locked");
    locked.body["docId"] = json!("doc_00000000000000000000000031");
    // The closed period must win even over an absent child graph.
    reject(h, locked, 409, "aifina.ledger.period_locked").await?;
    let (mut closed, _) = payment(23, 1, AGREEMENT)?;
    closed.body["document"]["header"]["economic_date"] = json!("2026-03-31");
    closed.body["document"]["lines"] = json!([]);
    reject(h, closed, 409, "aifina.ledger.period_locked").await?;
    Ok(())
}

// Tiny changes in the 11th decimal place must survive the DB even when every
// independently rounded line is still worth 12200 + 2684.
async fn scaled_batch(h: &impl Host) -> Res {
    let mut create = draft()?;
    create.idempotency.push_str("-batch");
    let d = &mut create.body["document"];
    d["header"]["id"] = json!("doc_00000000000000000000000030");
    d["header"]["totals"] = json!({"net":{"minor":"12200000","currency":"RUB"},
        "vat":{"minor":"2684000","currency":"RUB"},"gross":{"minor":"14884000","currency":"RUB"}});
    d["advance_invoices"] = json!([]);
    let mut template = d["lines"][0].take();
    template["traces"] = json!([]);
    d["lines"] = Value::Array(
        (1..=1000_i64)
            .map(|i| {
                let mut line = template.clone();
                line["id"] = json!(format!("lin_{:026}", 1000 + i));
                line["qty_scaled_11"] = json!((200_000_000_000 + i).to_string());
                line["price_scaled_11"] = json!((6_100_000_000_000 - i).to_string());
                line
            })
            .collect(),
    );
    accepted(h.send(create.clone()).await, &create, false)?;
    let rows=h.rows("SELECT line_no||'|'||qty_scaled_11||'|'||price_scaled_11||'|'||net_minor||'|'||vat_minor||'|'||gross_minor FROM doc_primary_line WHERE org_id=$1 AND document_id='doc_00000000000000000000000030' ORDER BY line_no").await?;
    assert_eq!(rows.len(), 1000);
    assert_eq!(
        jcs_sha256_hex(&rows)?,
        "0fa46158f93a5f0313037438de8c434e2d8678bf43397a3e71e82dc4a1903dd3"
    );
    Ok(())
}

async fn split_payment(h: &impl Host) -> Res {
    let (mut create, mut post) = payment(16, 1, AGREEMENT)?;
    let d = &mut create.body["document"];
    let mut offset = d["lines"][0].clone();
    offset["id"] = json!("lin_00000000000000000000000017");
    offset["qty_scaled_11"] = json!("-100000000000");
    for name in ["net", "gross"] {
        offset["totals"][name]["minor"] = json!("-1");
        d["header"]["totals"][name]["minor"] = json!("0");
    }
    d["lines"].as_array_mut().ok_or("lines")?.push(offset);
    accepted(h.send(create.clone()).await, &create, false)?;
    let resources = &mut post.body["resources"];
    resources["lin_00000000000000000000000017"] =
        resources["lin_00000000000000000000000016"].clone();
    let mut mixed = post.clone();
    mixed.idempotency.push_str("-mixed");
    mixed.body["resources"]["lin_00000000000000000000000017"]["scopeKind"] = json!("STOCK_SKU");
    reject(h, mixed, 422, INVALID).await?;
    // The signed net is zero but the two magnitudes breach the full agreement.
    reject(h, post, 422, INVALID).await
}

fn half_accepted(d: &mut Value) {
    let totals = json!({"net":{"currency":"RUB","minor":"1000000"},
        "vat":{"currency":"RUB","minor":"220000"},"gross":{"currency":"RUB","minor":"1220000"}});
    d["header"]["totals"] = json!(totals);
    d["header"]["accepted_on"] = json!("2026-04-15");
    d["header"]["buyer_accept_code"] = json!("2");
    let l = &mut d["lines"][0];
    l["totals"] = totals;
    l["vat_rate"] = json!({"num":22,"den":100});
    l["accepted_qty_scaled_11"] = json!("50000000000");
}

/// Race first, then reproduce its winning order on a separate clean serial host.
/// Compare stable business rows across runs, and generated identities inside each run.
pub async fn exercise<H: Host>(h: &mut H, serial: Option<usize>) -> Res<(usize, String)> {
    accepted(h.send(draft()?).await, &draft()?, false)?;
    controls(h).await?;
    let mut payments = Vec::new();
    for (n, minor, agreement) in [
        (11, 9_000_000, AGREEMENT),
        (12, 1_000_000, AGREEMENT),
        (13, 1_000_000, AGREEMENT),
        (14, 1, AGREEMENT),
        (15, 1_000_000, OTHER),
    ] {
        let (mut create, post) = payment(n, minor, agreement)?;
        if agreement == OTHER {
            half_accepted(&mut create.body["document"]);
        }
        accepted(h.send(create.clone()).await, &create, false)?;
        payments.push(post);
    }
    let mut stock_scope = payments[0].clone();
    stock_scope.idempotency.push_str("-wrong");
    stock_scope.body["resources"]["lin_00000000000000000000000011"]["scopeKind"] =
        json!("STOCK_SKU");
    reject(h, stock_scope, 422, INVALID).await?;
    if serial.is_none() {
        interrupted(h, &payments[0]).await?;
    }
    accepted(h.send(payments[0].clone()).await, &payments[0], false)?;
    assert_eq!(h.rows(CASH).await?, [format!("{AGREEMENT}|9000000")]);
    let (n, cash_id) = win(
        h,
        [payments[1].clone(), payments[2].clone()],
        serial,
        (422, INVALID),
    )
    .await?;
    let cash = &payments[n + 1];
    assert_eq!(h.rows(CASH).await?, [format!("{AGREEMENT}|10000000")]);
    reject(h, payments[3].clone(), 422, INVALID).await?;
    split_payment(h).await?;
    accepted(h.send(payments[4].clone()).await, &payments[4], false)?;
    assert_eq!(
        h.rows(CASH).await?,
        [format!("{AGREEMENT}|10000000"), format!("{OTHER}|610000")]
    );
    h.install().await?;
    if serial.is_none() {
        interrupted(h, &stock()?).await?;
    }
    let mut competing = stock()?;
    competing.idempotency.push_str("-peer");
    let pair = [stock()?, competing];
    let (i, stock_id) = win(h, pair.clone(), serial, (409, REVISION)).await?;
    let posted = &pair[i];
    let moves = h.rows(MOVES).await?;
    assert_eq!(moves.len(), 4);
    assert_eq!(
        moves[0],
        "doc_00000000000000000000000001|STOCK_SKU|whs_00000000000000000000000007|sku_00000000000000000000000008|1|2000000|12200|RUB"
    );
    for (row, (index, amount)) in
        moves[1..]
            .iter()
            .zip([(11, 9000000), (12 + n, 1000000), (15, 610000)])
    {
        assert_eq!(
            row,
            &format!(
                "doc_{index:026}|CASH_DESK_50|dsk_00000000000000000000000010|acc_00000000000000000000000011|1|{amount}|{amount}|RUB"
            )
        );
    }
    assert_eq!(
        h.rows(JOURNAL).await?,
        [
            "MGMT|credit|acv_01J00000000000000000000062|RUB|17|17",
            "MGMT|debit|acv_01J00000000000000000000051|RUB|17|17",
            "RSBU|credit|acv_01J00000000000000000000062|RUB|17|17",
            "RSBU|debit|acv_01J00000000000000000000051|RUB|17|17",
        ]
    );
    let receipts = h.rows(H::RECEIPTS).await?;
    assert_eq!(h.rows(H::POST_EFFECTS).await?, ["4"]);
    for id in [&stock_id, &cash_id] {
        assert_eq!(
            receipts
                .iter()
                .filter(|row| row.starts_with(id.as_str()))
                .count(),
            1
        );
    }
    let before = digest(h, true).await?;
    h.reopen().await?;
    for (cmd, id) in [(cash, cash_id), (posted, stock_id)] {
        assert_eq!(accepted(h.send(cmd.clone()).await, cmd, true)?, id);
    }
    assert_eq!(digest(h, true).await?, before);
    let mut changed = posted.clone();
    changed.body["expectedDraftRevision"] = json!(2);
    reject(
        h,
        changed,
        crate::document_scenario::idempotency_mismatch_status(H::MISMATCH),
        H::MISMATCH,
    )
    .await?;
    let mut edit = h.get().await?;
    edit["lines"][0]["traces"][0]["code"] = json!("changed");
    reject(
        h,
        Call::new("docs.save_primary", "edit-posted", edit),
        409,
        REVISION,
    )
    .await?;
    scaled_batch(h).await?;
    // Independent JCS projections for the two legal schedules (document 12
    // or 13 posted). Includes all 16 stripes per resource: 125000 stock
    // micro-units and 663125 cash minor each, plus unposted drafts.
    const EXPECT: [&str; 2] = [
        "d53fa1bf3892627351053f779281783b20650ff9cf82b432876b0a4da529dd7a",
        "7cfc1105e59d02ba3c5251c36bbb06cbc17c00fd7c2e814ab6d5b8172ebbb102",
    ];
    let hash = digest(h, false).await?;
    assert_eq!(hash, EXPECT[n]);
    Ok((n, hash))
}
