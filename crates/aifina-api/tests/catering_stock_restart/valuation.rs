//! Deterministic stock inputs and expected business rows for competing-writer tests.
use super::*;
const KITCHEN: &str = "/api/v1/seams/catering/kitchen-consumption";
const INVENTORY: &str = "/api/v1/seams/catering/inventory-sheets";
const VALUATE: &str = "/api/v1/seams/catering/valuations";
const WH: &str = "cst_00000000000000000000000001";
const EXPECT: [(&str, i64, i64); 2] = [("FIFO", 100, 500), ("AVCO", 150, 450)];
fn sku(method: &str) -> &'static str {
    if method == "FIFO" {
        "sku_00000000000000000000000001"
    } else {
        "sku_00000000000000000000000002"
    }
}
async fn prepare(
    h: &Host,
    method: &str,
    tag: u32,
    n: i64,
    amount: Option<i64>,
) -> Test<(&'static str, Value)> {
    let key = if amount.is_some() {
        "inventory.receive"
    } else {
        "inventory.issue"
    };
    let account = h
        .one("SELECT id FROM fin_account WHERE code='10.01' AND book_scope='RSBU'")
        .await?;
    document(
        h,
        method,
        tag,
        key,
        "2026-04-12",
        n,
        amount.unwrap_or_default(),
    )
    .await?;
    Ok((key, body(method, tag, n, amount, &account)))
}
async fn document(
    h: &Host,
    method: &str,
    tag: u32,
    key: &str,
    date: &str,
    n: i64,
    net: i64,
) -> Test {
    let doc = format!("doc_{tag:026}");
    let variant = sku(method);
    h.fixture(&format!("INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
        VALUES('{ORG}','{doc}',1,'{key}',1,'{date}','DRAFT','RUB',{net},0,'UI','{{}}',1);
        INSERT INTO doc_line(org_id,id,document_id,line_no,created_at,product_ref,qty_scaled11,price_minor,amount_minor,tax_amount_minor,ext)
        VALUES('{ORG}','lin_{tag:026}','{doc}',1,1,'{variant}','{n}00000000000',{net},{net},0,'{{}}');
        UPDATE doc_header SET number=id,status='POSTED',posted_at=1,posted_by='{ACTOR}' WHERE org_id='{ORG}' AND id='{doc}';")).await
}
async fn movement(h: &Host, method: &str, tag: u32, n: i64, amount: Option<i64>) -> Test<Value> {
    let (key, v) = prepare(h, method, tag, n, amount).await?;
    h.send(key, &format!("warehouse-{tag}"), v).await
}
fn body(method: &str, tag: u32, n: i64, amount: Option<i64>, account: &str) -> Value {
    let doc = format!("doc_{tag:026}");
    let variant = sku(method);
    let mut v = json!({"warehouseId":WH,"accountId":account,"itemVariantId":variant,"custody":"OWN","method":method,"basisId":doc,"qtyMicro":format!("{n}000000")});
    if let Some(cost) = amount {
        v["cost"] = seed::money(cost);
        v["acquisitionDate"] = json!("2026-04-12");
    }
    v
}
pub(super) async fn acquire_seat(
    router: &Arc<pg::PlacementRouter>,
    store: &Arc<pg::PgEntitlementStore>,
    ctx: &TenantCtx,
) -> Test<SeatLeaseGrant> {
    let bus = pg::PgCommandBus::new(router.clone(), Arc::new(pg::PerOrgTokenBucket::new()))
        .with_entitlement_store(store.clone());
    let g = bus
        .dispatch(
            ctx,
            CommandEnvelope {
                command_key: "lic.seat.acquire".into(),
                idempotency_key: aifina_core::CommandReceiptId::generate().to_string(),
                payload: json!({"productCode":aifina_licensing::PRODUCT_CODE,"executionContextId":"catering-stock","clientKind":"kiosk_pos"}),
            },
        )
        .await?;
    Ok(serde_json::from_value(g.data)?)
}

pub(super) async fn replay(h: &Host) -> Test {
    let Some(server) = &h.server else {
        return Ok(());
    };
    let c = context()?;
    let account = h
        .one("SELECT id FROM fin_account WHERE code='10.01' AND book_scope='RSBU'")
        .await?;
    let bus = pg::PgCommandBus::new(server.placement(&c), Arc::new(pg::PerOrgTokenBucket::new()));
    let call = |cost| CommandEnvelope {
        command_key: "inventory.receive".into(),
        idempotency_key: "warehouse-624".into(),
        payload: body("FIFO", 624, 2, Some(cost), &account),
    };
    let receipt = pg::licensing::seat_lease_repo::with_seat_grant(
        h.seat_grant(),
        bus.dispatch(&c, call(180)),
    )
    .await?;
    assert!(receipt.idempotency_replayed);
    let id = receipt.cmd_receipt_id;
    h.count(
        &format!(
            "cmd_receipt WHERE id='{id}' AND idempotency_key='warehouse-624' AND status='COMPLETED'"
        ),
        1,
    )
    .await?;
    let p = pg::licensing::seat_lease_repo::with_seat_grant(
        h.seat_grant(),
        bus.dispatch(&c, call(181)),
    )
    .await
    .err()
    .ok_or("changed cover accepted")?;
    assert_eq!(
        (p.status, p.code.as_str()),
        (422, "axioma.idempotency.fingerprint_mismatch")
    );
    Ok(())
}
pub(super) async fn exercise(h: &Host, app: &Router, shift: &Value) -> Test {
    for (i, (method, cost, _)) in EXPECT.into_iter().enumerate() {
        let variant = sku(method);
        let tag = 600 + u32::try_from(i)? * 10;
        let item = format!("cst_{tag:026}");
        h.fixture(&format!("INSERT INTO cst_record(org_id,id,entity_key,data_json,created_at,updated_at,is_sandbox)
        VALUES('{ORG}','{item}','item','{{}}',1,1,FALSE),('{ORG}','{variant}','item_variant','{{\"itemId\":\"{item}\"}}',1,1,FALSE)")).await?;
        movement(h, method, tag, 2, Some(200)).await?;
        movement(h, method, tag + 1, 2, Some(400)).await?;
        let issue = movement(h, method, tag + 2, 1, None).await?;
        let reference = issue["aggregateId"].as_str().ok_or("movement")?;
        let actual=h.one(&format!("SELECT CAST(sum(cost_minor) AS TEXT) FROM inv_cost_consumption WHERE org_id='{ORG}' AND movement_id='{reference}'")).await?;
        assert_eq!(actual, cost.to_string(), "{method}");
        let doc = json!({"schema":"resto.kitchen_consumption.v1","economicDate":"2026-04-12","shiftPartId":shift["data"]["parts"][0]["reportId"],"externalDocRef":method,"warehouseId":WH,"lines":[{"itemId":item,"qtyMicro":"1000000"}]});
        let v = custody(&*h.vault, &ORG.parse()?, doc).await?;
        let mut policy:Value=serde_json::from_str(&h.one("SELECT policy_jcs FROM fin_statutory_policy_version ORDER BY valid_from DESC,recorded_at DESC LIMIT 1").await?)?;
        policy["catering"]["kitchenValuations"]
            [v["originalDocRef"].as_str().ok_or("reference")?] = json!({"cost":{"minor":actual,"currency":"RUB"},"purchased":false,"valuationRef":reference});
        h.fixture(&format!("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES('{ORG}','pol_{tag:026}','2026-04-12',{tag},'{}')",canonicalize_jcs_string(&policy)?)).await?;
        for retry in 0..2 {
            let r = h
                .request(
                    app,
                    KITCHEN,
                    &v,
                    &format!("consumption-{i}-{retry}"),
                    200,
                    "",
                )
                .await?;
            assert_eq!(r["data"]["status"], "POSTED");
        }
    }
    check(h, false).await?;
    adjust(h).await?;
    h.fixture(&format!("UPDATE core_organization SET settings='{{\"inventory\":{{\"orderBased\":true,\"shortUnitCost\":{{\"minor\":\"100\",\"currency\":\"RUB\"}}}}}}' WHERE id='{ORG}'")).await?;
    let barrier = tokio::sync::Barrier::new(2);
    let race = async |tag, qty, amount| {
        barrier.wait().await;
        movement(h, "FIFO", tag, qty, amount).await
    };
    let (a, b) = tokio::join!(race(621, 4, None), race(622, 2, None));
    a?;
    b?;
    assert_eq!(h.one("SELECT sum(open_qty_micro)||'/'||sum(open_provisional_minor) FROM inv_short_position WHERE status='OPEN'").await?,"3000000/300");
    let (key, one) = prepare(h, "FIFO", 623, 1, Some(110)).await?;
    let (_, two) = prepare(h, "FIFO", 624, 2, Some(180)).await?;
    let remove = h.fail_insert("inv_short_position_cover").await?;
    let seals = h
        .one("SELECT CAST(count(*) AS TEXT) FROM fin_entry_seal")
        .await?;
    let error = h
        .dispatch(context()?, key, "warehouse-623", one.clone())
        .await
        .err()
        .ok_or("failed cover committed")?;
    assert_eq!(
        (error.status, error.code.as_str()),
        (500, "aifina.tax.storage_error")
    );
    h.count("inv_short_position_cover", 0).await?;
    h.count(
        "inv_stock_movement WHERE basis_id='doc_00000000000000000000000623'",
        0,
    )
    .await?;
    assert_eq!(
        h.one("SELECT CAST(count(*) AS TEXT) FROM fin_entry_seal")
            .await?,
        seals
    );
    h.fixture(&remove).await?;
    let cover = async |idem: &str, v| {
        barrier.wait().await;
        h.send(key, idem, v).await
    };
    let (a, b) = tokio::join!(cover("warehouse-623", one), cover("warehouse-624", two));
    a?;
    b?;
    covers(h).await
}
async fn adjust(h: &Host) -> Test {
    use aifina_testkit::period_scenario::tax_pack_seed::*;
    let policy = json!({"materiality":seed::money(100000),"simplified":true,"vatReceiptCutoffDay":25,
        "vatDeductionYears":3,"art54ClaimYears":3,"packSha256":TEST_PACK_SHA256,"ruleSnapshotHash":TEST_POLICY_SNAPSHOT_HASH,
        "roles":{"operatingExpenseCode":"90.02.1","operatingIncomeCode":"90.01.1","pnlExpenseCode":"91.02",
            "pnlIncomeCode":"91.01","equityExpenseCode":"84.01","equityIncomeCode":"84.01","vatInputCode":"19.04",
            "vatOutputCode":"68.02","payableCode":"60.01","receivableCode":"62.01","mgmtExpenseCode":"M.COGS",
            "mgmtIncomeCode":"M.REV","mgmtPayableCode":"M.AP","mgmtReceivableCode":"M.AR",
            "mgmtVatInputCode":"M.VAT_REC","mgmtVatOutputCode":"M.VAT_PAY"}});
    h.fixture(&format!(
        "{} INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs)
        VALUES('{ORG}','pol_{:026}','2026-04-13',620,'{}')",
        seed_tax_pack_sql(),
        620,
        canonicalize_jcs_string(&policy)?
    ))
    .await?;
    let lot=h.one(&format!("SELECT l.id FROM inv_cost_lot_state l JOIN inv_stock_movement m ON m.org_id=l.org_id AND m.id=l.movement_id
        WHERE l.org_id='{ORG}' AND l.root_lot_id=l.id AND m.basis_id='doc_{:026}' AND l.remaining_qty_micro=1000000 AND l.remaining_cost_minor=100",600)).await?;
    document(h, "FIFO", 620, "LANDED_COST_DELTA", "2026-04-13", 2, 40).await?;
    let payload = json!({"documentId":format!("doc_{:026}",620),"lineId":format!("lin_{:026}",620),"lotId":lot});
    let key = "inventory.adjust_cost";
    h.send(key, "freight-620", payload.clone()).await?;
    if h.server.is_none() {
        let mut stranger = context()?;
        stranger.tenant_id = aifina_core::TenantId::generate();
        let mut other = context()?;
        other.org_id = OTHER.parse()?;
        for (c, status, code) in [
            (stranger, 403, "aifina.authz.access_denied"),
            (other, 422, INVALID),
        ] {
            let p = h
                .dispatch(c, key, "foreign-freight", payload.clone())
                .await
                .err()
                .ok_or("foreign adjustment accepted")?;
            assert_eq!((p.status, p.code.as_str()), (status, code));
        }
    }
    h.count(&format!("inv_cost_lot_state WHERE org_id='{ORG}' AND id='{lot}' AND remaining_qty_micro=1000000 AND remaining_cost_minor=120"),1).await
}
pub(super) async fn covers(h: &Host) -> Test {
    h.count("inv_cost_adjustment_allocation", 2).await?;
    let rows = h.rows(&format!("SELECT a.terminal_type||'/'||a.delta_minor FROM inv_cost_adjustment_allocation a
        JOIN inv_cost_lot_state l ON l.org_id=a.org_id AND l.id=a.cost_lot_id AND l.root_lot_id=l.id
        JOIN inv_stock_movement m ON m.org_id=l.org_id AND m.id=l.movement_id
        JOIN fin_entry_seal e ON e.org_id=a.org_id AND e.entry_id=a.posting_entry_id
        WHERE a.org_id='{ORG}' AND a.document_id='doc_{:026}' AND a.source_line_no=1 AND m.basis_id='doc_{:026}'
        AND a.kind='LANDED_COST_DELTA' AND a.currency='RUB' ORDER BY a.terminal_type",620,600)).await?;
    assert_eq!(rows, ["SOLD_AT_PERIOD/20", "STOCK/20"]);
    h.count("inv_short_position WHERE status='OPEN'", 0).await?;
    assert_eq!(h.one("SELECT sum(qty_micro)||'/'||sum(actual_minor)||'/'||sum(released_minor)||'/'||sum(delta_minor) FROM inv_short_position_cover c JOIN fin_entry_seal e ON e.org_id=c.org_id AND e.entry_id=c.posting_entry_id").await?,"3000000/290/300/-10");
    h.count("ru_vat_purchase_book", 0).await?;
    h.count("ru_usn_kudir_entry WHERE expense_gr5_minor>0", 0)
        .await
}
pub(super) async fn check(h: &Host, after: bool) -> Test {
    for (method, cost, remaining) in EXPECT {
        let variant = sku(method);
        let expected = if after && method == "FIFO" {
            "0/0".into()
        } else {
            format!("3000000/{remaining}")
        };
        assert_eq!(h.one(&format!("SELECT sum(remaining_qty_micro)||'/'||sum(remaining_cost_minor) FROM inv_cost_lot_state WHERE item_variant_id='{variant}' AND method='{method}'")).await?,expected);
        for (dr, cr) in [("20.01", "10.01"), ("90.02.1", "20.01")] {
            h.count(&format!("resto_kitchen_consumption_doc k JOIN inv_stock_movement m ON m.id=k.valuation_ref AND m.org_id=k.org_id
              JOIN fin_entry_seal s ON s.entry_id=k.journal_id AND s.org_id=k.org_id JOIN fin_journal_corr_pair p ON p.org_id=k.org_id AND p.entry_id=s.entry_id
              JOIN fin_account_version d ON d.id=p.debit_account_ver_id AND d.org_id=p.org_id JOIN fin_account_version c ON c.id=p.credit_account_ver_id AND c.org_id=p.org_id
              WHERE k.external_doc_ref='{method}' AND m.item_variant_id='{variant}' AND m.qty_micro=-1000000 AND k.cost_minor={cost} AND k.currency='RUB' AND d.code='{dr}' AND c.code='{cr}' AND p.base_amount_minor={cost} AND p.book_code='RSBU'"),1).await?;
        }
    }
    Ok(())
}

pub(super) async fn pending_transition(
    h: &Host,
    app: &Router,
    shift: &Value,
) -> Test<(Value, String)> {
    let item = "cst_00000000000000000000000600";
    let lines = json!([{"itemId": item, "qtyMicro": "1000000"}]);
    let doc = json!({"schema":"resto.kitchen_consumption.v1","economicDate":"2026-04-12","shiftPartId":shift["data"]["parts"][0]["reportId"],"externalDocRef":"PENDING-KITCHEN","warehouseId":WH,"lines":lines});
    let signed = custody(&*h.vault, &ORG.parse()?, doc).await?;
    let orig_ref = signed["originalDocRef"]
        .as_str()
        .ok_or("originalDocRef")?
        .to_owned();
    let accepted = h
        .request(app, KITCHEN, &signed, "pending-kitchen", 202, "")
        .await?;
    assert_eq!(
        (
            accepted["data"]["status"].as_str(),
            accepted["data"]["journalId"].is_null()
        ),
        (Some("PENDING_VALUATION"), true)
    );

    let st_path = "/api/v1/seams/catering/status/PENDING-KITCHEN";
    let before = h
        .request(app, st_path, &Value::Null, "pending-st-0", 200, "")
        .await?;
    assert_eq!(
        (before["status"].as_str(), before["journalId"].is_null()),
        (Some("PENDING_VALUATION"), true)
    );

    let val = json!({"schema":"resto.stock_valuation.v1","externalDocRef":"PENDING-KITCHEN","eventKind":"resto.kitchen_consumption.v1","originalDocRef":orig_ref,"lines":lines,"valuationRef":"mov_01J00000000000000000000099","cost":{"minor":"25000","currency":"RUB"},"purchased":false});
    let mut bad_lines = val.clone();
    bad_lines["lines"] = json!([{"itemId": item, "qtyMicro": "2000000"}]);
    h.request(app, VALUATE, &bad_lines, "pending-bad-lines", 409, MISMATCH)
        .await?;
    assert_eq!(
        h.request(app, st_path, &Value::Null, "pending-st-1", 200, "")
            .await?["status"],
        "PENDING_VALUATION"
    );

    let mut missing = val.clone();
    missing["externalDocRef"] = json!("NONEXISTENT-VAL");
    h.request(
        app,
        VALUATE,
        &missing,
        "missing-val",
        404,
        "aifina.resource.not_found",
    )
    .await?;

    let posted = h.request(app, VALUATE, &val, "val-commit", 200, "").await?;
    assert_eq!(
        (posted["data"]["status"].as_str(), &posted["data"]["cost"]),
        (Some("POSTED"), &json!({"minor":"25000","currency":"RUB"}))
    );
    let journal_id = posted["data"]["journalId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("missing journalId")?
        .to_owned();
    for k in ["val-commit", "val-commit-replay"] {
        assert_eq!(
            h.request(app, VALUATE, &val, k, 200, "").await?["data"]["journalId"],
            journal_id
        );
    }
    let mut sum_conflict = val.clone();
    sum_conflict["cost"] = json!({"minor": "25001", "currency": "RUB"});
    h.request(
        app,
        VALUATE,
        &sum_conflict,
        "val-sum-conflict",
        409,
        MISMATCH,
    )
    .await?;
    h.request(app, VALUATE, &bad_lines, "val-lines-after", 409, MISMATCH)
        .await?;

    let after = h
        .request(app, st_path, &Value::Null, "pending-st-2", 200, "")
        .await?;
    assert_eq!(
        (after["status"].as_str(), after["journalId"].as_str()),
        (Some("POSTED"), Some(journal_id.as_str()))
    );
    for (dr, cr) in [("20.01", "10.01"), ("90.02.1", "20.01")] {
        h.count(&format!("fin_journal_corr_pair p JOIN fin_account_version d ON d.id=p.debit_account_ver_id AND d.org_id=p.org_id JOIN fin_account_version c ON c.id=p.credit_account_ver_id AND c.org_id=p.org_id WHERE p.org_id='{ORG}' AND p.entry_id='{journal_id}' AND d.code='{dr}' AND c.code='{cr}' AND p.base_amount_minor=25000 AND p.book_code='RSBU'"), 1).await?;
    }
    inventory_transition(h, app, shift, item).await?;
    Ok((val, journal_id))
}

async fn inventory_transition(h: &Host, app: &Router, shift: &Value, item: &str) -> Test {
    let inv = custody(&*h.vault, &ORG.parse()?, json!({"schema":"resto.inventory_sheet.finalized.v1","economicDate":"2026-04-12","shiftPartId":shift["data"]["parts"][0]["reportId"],"externalDocRef":"PENDING-INV","warehouseId":WH,"fairValue":{"minor":"80000","currency":"RUB"},"period":"2026-04","custodian":"chef","comparisonGroup":"fruit","lines":[{"itemId":item,"qtyMicro":"0"}]})).await?;
    h.request(app, INVENTORY, &inv, "pending-inv", 202, "")
        .await?;
    let seals_before = h
        .one("SELECT CAST(count(*) AS TEXT) FROM fin_entry_seal")
        .await?;
    let ival = json!({"schema":"resto.stock_valuation.v1","externalDocRef":"PENDING-INV","eventKind":"resto.inventory_sheet.finalized.v1","originalDocRef":inv["originalDocRef"],"valuationRef":"inv-http-1","shortage":{"minor":"105000","currency":"RUB"},"normBasis":{"minor":"25000","currency":"RUB"},"norm":"documented_allowance","employeeLiable":false,"shortageGroup":["2026-04","chef","fruit"],"fairValue":{"minor":"80000","currency":"RUB"},"period":"2026-04","custodian":"chef","comparisonGroup":"fruit"});
    for (k, field, val) in [
        (
            "inv-surplus",
            "fairValue",
            json!({"minor":"80001","currency":"RUB"}),
        ),
        ("inv-group", "comparisonGroup", json!("veg")),
    ] {
        let mut bad = ival.clone();
        bad[field] = val;
        h.request(app, VALUATE, &bad, k, 409, MISMATCH).await?;
    }
    let st_path = "/api/v1/seams/catering/status/PENDING-INV";
    let pending = h
        .request(app, st_path, &Value::Null, "inv-st-0", 200, "")
        .await?;
    assert_eq!(
        (pending["status"].as_str(), pending["journalId"].is_null()),
        (Some("PENDING_VALUATION"), true)
    );
    assert_eq!(
        h.one("SELECT CAST(count(*) AS TEXT) FROM fin_entry_seal")
            .await?,
        seals_before
    );
    let posted = h.request(app, VALUATE, &ival, "inv-post", 200, "").await?;
    let ijid = posted["data"]["journalId"]
        .as_str()
        .ok_or("inv journalId")?
        .to_owned();
    let mut bad_nu = ival;
    bad_nu["normBasis"] = json!({"minor":"25001","currency":"RUB"});
    h.request(app, VALUATE, &bad_nu, "inv-nu-conflict", 409, MISMATCH)
        .await?;
    let after = h
        .request(app, st_path, &Value::Null, "inv-st-1", 200, "")
        .await?;
    assert_eq!(
        (after["status"].as_str(), after["journalId"].as_str()),
        (Some("POSTED"), Some(ijid.as_str()))
    );
    h.count(&format!("fin_journal_corr_pair p JOIN fin_account_version d ON d.id=p.debit_account_ver_id AND d.org_id=p.org_id JOIN fin_account_version c ON c.id=p.credit_account_ver_id AND c.org_id=p.org_id WHERE p.org_id='{ORG}' AND p.entry_id='{ijid}' AND d.code='20.01' AND c.code='94' AND p.base_amount_minor=25000 AND p.nu_amount_minor=25000 AND p.book_code='RSBU'"), 1).await
}

pub(super) async fn after_restart_transition(
    h: &Host,
    app: &Router,
    val: &Value,
    journal_id: &str,
) -> Test {
    assert_eq!(
        h.request(app, VALUATE, val, "val-after-reopen-replay", 200, "")
            .await?["data"]["journalId"],
        journal_id
    );
    let mut sum_conflict = val.clone();
    sum_conflict["cost"] = json!({"minor": "25001", "currency": "RUB"});
    h.request(
        app,
        VALUATE,
        &sum_conflict,
        "val-reopen-conflict",
        409,
        MISMATCH,
    )
    .await?;
    Ok(())
}
