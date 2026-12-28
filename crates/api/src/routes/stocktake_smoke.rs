//! Real HTTP + SQLite verification for `L58` (`Z224`):
//! V1 -> RETURNED -> V2 lineage, multi-member SOD-07, single write-off 1_000_000,
//! lost-response idempotent replay, cross-party reads, `private, no-store`, and `p7 -> p8` revocation.

use super::*;
use axum::http::Method;
use aifina_core::AccountId;
use aifina_testkit::period_scenario::tax_pack_seed::*;

async fn http_as(
    app: &Router,
    token: &str,
    method: Method,
    path: &str,
    body: Option<&Value>,
    idem_key: Option<&str>,
) -> Result<(u16, String, String, Vec<u8>), Error> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json");
    if let Some(k) = idem_key {
        builder = builder.header("Idempotency-Key", k);
    }
    let req = builder.body(Body::from(
        body.map(canonicalize_jcs_bytes)
            .transpose()?
            .unwrap_or_default(),
    ))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status().as_u16();
    let cache = resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let replayed = resp
        .headers()
        .get("x-idempotency-replayed")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, cache, replayed, bytes))
}

fn seed_z224_stock(
    db: &aifina_store_sqlite::rusqlite::Connection,
    org: &str,
    actor_1: &str,
    actor_2: &str,
    actor_3: &str,
) -> Result<(String, String, String, String, String, String), Error> {
    let wh = PrefixedUlid::generate("whs")?.to_string();
    let item = PrefixedUlid::generate("itm")?.to_string();
    let variant = PrefixedUlid::generate("sku")?.to_string();
    let mem_1 = PrefixedUlid::generate("mem")?.to_string();
    let mem_2 = PrefixedUlid::generate("mem")?.to_string();
    let mem_3 = PrefixedUlid::generate("mem")?.to_string();
    let acc_inv = AccountId::generate();
    db.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        params![org, json!({"inventory": {}}).to_string()],
    )?;
    for (k, v, data) in [
        ("warehouse", &wh, json!({"name": "Склад А"})),
        ("item", &item, json!({"name": "Товар Z224"})),
        ("item_variant", &variant, json!({"itemId": item})),
    ] {
        db.execute(
            "INSERT INTO cst_record(org_id,id,entity_key,data_json,is_sandbox,created_at,updated_at) VALUES(?1,?2,?3,?4,0,1,1)",
            params![org, v, k, data.to_string()],
        )?;
    }
    for (m, u, role) in [
        (&mem_1, actor_1, "warehouse_marketplace"),
        (&mem_2, actor_2, "warehouse_marketplace"),
        (&mem_3, actor_3, "chief_accountant"),
    ] {
        db.execute(
            "INSERT INTO core_membership(org_id,id,created_at,user_id,role) VALUES(?1,?2,1,?3,?4)",
            params![org, m, u, role],
        )?;
    }
    for (code, book) in [
        ("41.01", "RSBU"),
        ("94", "RSBU"),
        ("M.OPEX", "MGMT"),
        ("90.02.1", "RSBU"),
        ("M.COGS", "MGMT"),
        ("M.INV", "MGMT"),
        ("60.01", "RSBU"),
        ("M.AP", "MGMT"),
        ("19.01", "RSBU"),
        ("M.VAT_IN", "MGMT"),
        ("91.02", "RSBU"),
        ("M.UNBILLED", "MGMT"),
    ] {
        let existing: Option<String> = db
            .query_row(
                "SELECT id FROM fin_account WHERE org_id=?1 AND code=?2 AND book_scope=?3",
                params![org, code, book],
                |r| r.get(0),
            )
            .ok();
        if existing.is_some() {
            continue;
        }
        let acc = if code == "41.01" {
            acc_inv.clone()
        } else {
            AccountId::generate()
        };
        db.execute(
            "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,?4,'active','RUB','2020-01-01')",
            params![org, acc.as_str(), code, book],
        )?;
        db.execute(
            "INSERT INTO fin_account_version(org_id,id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu) VALUES(?1,?2,?3,?4,1,'balance','active',1,'{}','/','2020-01-01',1,?5)",
            params![org, PrefixedUlid::generate("acv")?.as_str(), acc.as_str(), code, book == "RSBU"],
        )?;
    }
    let inv_acc: String = db.query_row(
        "SELECT id FROM fin_account WHERE org_id=?1 AND code='41.01' AND book_scope='RSBU'",
        [org],
        |r| r.get(0),
    )?;
    db.execute_batch(&seed_tax_pack_sql())?;
    let policy = json!({
        "materiality": {"minor": "100000", "currency": "RUB"},
        "simplified": true,
        "vatReceiptCutoffDay": 25,
        "vatDeductionYears": 3,
        "art54ClaimYears": 3,
        "packSha256": TEST_PACK_SHA256,
        "ruleSnapshotHash": TEST_POLICY_SNAPSHOT_HASH,
        "roles": {
            "operatingExpenseCode": "90.02.1", "operatingIncomeCode": "90.01.1",
            "pnlExpenseCode": "91.02", "pnlIncomeCode": "91.01",
            "equityExpenseCode": "84.01", "equityIncomeCode": "84.01",
            "vatInputCode": "19.01", "vatOutputCode": "68.02",
            "payableCode": "60.01", "receivableCode": "62.01",
            "mgmtExpenseCode": "M.COGS", "mgmtIncomeCode": "M.REV",
            "mgmtPayableCode": "M.AP", "mgmtReceivableCode": "M.AR",
            "mgmtVatInputCode": "M.VAT_IN", "mgmtVatOutputCode": "M.VAT_PAY"
        }
    });
    db.execute(
        "INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES(?1,?2,'2020-01-01',1,?3)",
        params![org, PrefixedUlid::generate("pol")?.as_str(), policy.to_string()],
    )?;
    let doc_id = PrefixedUlid::generate("doc")?.to_string();
    let line_id = PrefixedUlid::generate("lin")?.to_string();
    db.execute(
        "INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision,number,posted_at,posted_by) VALUES(?1,?2,1,'inventory.receive',1,'2026-12-20','POSTED','RUB',300,0,'UI','{}',1,?2,1,?3)",
        params![org, doc_id, actor_1],
    )?;
    db.execute(
        "INSERT INTO doc_line(org_id,id,document_id,line_no,created_at,product_ref,qty_scaled11,price_minor,amount_minor,tax_amount_minor,ext) VALUES(?1,?2,?3,1,1,?4,'300000000000',300,300,0,'{}')",
        params![org, line_id, doc_id, variant],
    )?;
    Ok((wh, variant, inv_acc, mem_1, mem_2, doc_id))
}

#[tokio::test]
async fn stocktake_z224_http_v1_v2_sod07_replay_and_p8_revocation() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let now = jiff::Timestamp::now().as_second();
    let m1 = treasury::persona_session(&f, PersonaId::WarehouseMarketplace)?;
    let m2 = treasury::persona_session(&f, PersonaId::WarehouseMarketplace)?;
    let c3 = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let (a1, a2, a3) = (
        m1.actor_id.to_string(),
        m2.actor_id.to_string(),
        c3.actor_id.to_string(),
    );
    let m1_chief = BearerSession {
        active_role_id: PersonaId::ChiefAccountant.as_str().into(),
        ..m1.clone()
    };
    let m2_chief = BearerSession {
        active_role_id: PersonaId::ChiefAccountant.as_str().into(),
        ..m2.clone()
    };
    let tenant_id = m1.tenant_id.clone();
    for (actor, persona) in [
        (&a1, PersonaId::WarehouseMarketplace),
        (&a1, PersonaId::ChiefAccountant),
        (&a2, PersonaId::WarehouseMarketplace),
        (&a2, PersonaId::ChiefAccountant),
        (&a3, PersonaId::ChiefAccountant),
    ] {
        grant_role(&f, actor, persona, now)?;
    }
    f.state.register_bearer_session("m1", m1);
    f.state.register_bearer_session("m2", m2);
    f.state.register_bearer_session("m1_chief", m1_chief);
    f.state.register_bearer_session("m2_chief", m2_chief);
    f.state.register_bearer_session("c3", c3);

    let (wh, variant, inv_acc, mem_1, mem_2, doc_id) = {
        let tx = f.host.begin_immediate_write().await?;
        let seeded = seed_z224_stock(tx.conn()?, f.org.as_str(), &a1, &a2, &a3)?;
        tx.commit()?;
        seeded
    };
    // Seed initial Z224 receipt: 3_000_000 micro-units, 300 RUB minor.
    let recv_ctx = TenantCtx {
        org_id: f.org.clone(),
        tenant_id,
        actor_kind: aifina_core::ActorKind::Human,
        actor_id: a1.parse()?,
        active_role_id: "warehouse_marketplace".into(),
        session_id: aifina_core::SessionId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        correlation_id: aifina_core::CommandReceiptId::generate(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    {
        let tx = f.host.begin_immediate_write().await?;
        let payload = json!({
            "warehouseId": wh,
            "itemVariantId": variant,
            "accountId": inv_acc,
            "method": "FIFO",
            "custody": "OWN",
            "basisId": doc_id,
            "qtyMicro": "3000000",
            "cost": {"minor": "300", "currency": "RUB"},
            "acquisitionDate": "2026-12-20",
        });
        aifina_store_sqlite::adapters::tax::command(
            tx.conn()?,
            &recv_ctx,
            "inventory.receive",
            &payload,
            "z224-seed-recv",
            now * 1000,
        )?;
        tx.commit()?;
    }

    let commission = json!({"members": [mem_1, mem_2], "method": "FIFO", "accountId": inv_acc});
    let open_v1 = json!({"warehouseId": wh, "itemVariantId": variant, "custody": "OWN", "commission": commission});
    let (st, _, _, b) = http_as(
        &f.app,
        "m1",
        Method::POST,
        "/api/v1/inventory/stocktakes",
        Some(&open_v1),
        Some("z224-stocktake-open-v1-key"),
    )
    .await?;
    assert_eq!(st, 201, "{}", String::from_utf8_lossy(&b));
    let v1 = serde_json::from_slice::<Value>(&b)?["data"]["aggregateId"]
        .as_str()
        .ok_or("v1 aggregateId")?
        .to_owned();
    assert!(v1.starts_with("stk_"));

    for (tok, key) in [
        ("m1", "z224-stocktake-rec-v1-m1"),
        ("m2", "z224-stocktake-rec-v1-m2"),
    ] {
        let (st, _, _, b) = http_as(
            &f.app,
            tok,
            Method::POST,
            &format!("/api/v1/inventory/stocktakes/{v1}/record"),
            Some(&json!({"stocktakeId": v1, "rawQtyMicro": "2000000"})),
            Some(key),
        )
        .await?;
        assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
        assert_eq!(
            serde_json::from_slice::<Value>(&b)?["data"]["aggregateId"],
            v1
        );
    }

    // Chief accountant returns V1 with explicit reason; 0 write-offs.
    let (st, _, _, b) = http_as(
        &f.app,
        "c3",
        Method::POST,
        &format!("/api/v1/inventory/stocktakes/{v1}/return"),
        Some(&json!({"stocktakeId": v1, "reason": "Recheck shelf count"})),
        Some("z224-stocktake-ret-v1-key"),
    )
    .await?;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));

    // Open V2 referencing returned V1.
    let mut open_v2 = open_v1.clone();
    open_v2["previousStocktakeId"] = json!(v1);
    let (st, _, _, b) = http_as(
        &f.app,
        "m1",
        Method::POST,
        "/api/v1/inventory/stocktakes",
        Some(&open_v2),
        Some("z224-stocktake-open-v2-key"),
    )
    .await?;
    assert_eq!(st, 201, "{}", String::from_utf8_lossy(&b));
    let v2 = serde_json::from_slice::<Value>(&b)?["data"]["aggregateId"]
        .as_str()
        .ok_or("v2 aggregateId")?
        .to_owned();

    // Member 1 records V2; approve before quorum -> 409.
    let (st, _, _, _) = http_as(
        &f.app,
        "m1",
        Method::POST,
        &format!("/api/v1/inventory/stocktakes/{v2}/record"),
        Some(&json!({"stocktakeId": v2, "rawQtyMicro": "2000000"})),
        Some("z224-stocktake-rec-v2-m1"),
    )
    .await?;
    assert_eq!(st, 200);
    let (st, _, _, _) = http_as(
        &f.app,
        "c3",
        Method::POST,
        &format!("/api/v1/inventory/stocktakes/{v2}/approve"),
        Some(&json!({"stocktakeId": v2})),
        Some("z224-stocktake-app-v2-early"),
    )
    .await?;
    assert_eq!(st, 409);

    // Member 2 records V2; BOTH commission members rejected by strict SOD-07 (403).
    let (st, _, _, _) = http_as(
        &f.app,
        "m2",
        Method::POST,
        &format!("/api/v1/inventory/stocktakes/{v2}/record"),
        Some(&json!({"stocktakeId": v2, "rawQtyMicro": "2000000"})),
        Some("z224-stocktake-rec-v2-m2"),
    )
    .await?;
    assert_eq!(st, 200);
    for (tok, key) in [
        ("m1_chief", "z224-stocktake-sod-m1-key"),
        ("m2_chief", "z224-stocktake-sod-m2-key"),
    ] {
        let (st, _, _, b) = http_as(
            &f.app,
            tok,
            Method::POST,
            &format!("/api/v1/inventory/stocktakes/{v2}/approve"),
            Some(&json!({"stocktakeId": v2})),
            Some(key),
        )
        .await?;
        assert_eq!(st, 403, "{}", String::from_utf8_lossy(&b));
        assert_eq!(
            serde_json::from_slice::<Value>(&b)?["code"],
            "aifina.auth.sod_conflict"
        );
    }

    // Independent chief accountant approves V2; replay exact same key recovers lost response.
    let (st1, _, rep1, b1) = http_as(
        &f.app,
        "c3",
        Method::POST,
        &format!("/api/v1/inventory/stocktakes/{v2}/approve"),
        Some(&json!({"stocktakeId": v2})),
        Some("z224-stocktake-app-v2-c3-key"),
    )
    .await?;
    assert_eq!(st1, 200, "{}", String::from_utf8_lossy(&b1));
    assert_eq!(rep1, "false");
    let (st2, _, rep2, b2) = http_as(
        &f.app,
        "c3",
        Method::POST,
        &format!("/api/v1/inventory/stocktakes/{v2}/approve"),
        Some(&json!({"stocktakeId": v2})),
        Some("z224-stocktake-app-v2-c3-key"),
    )
    .await?;
    assert_eq!(st2, 200);
    assert_eq!(rep2, "true");
    assert_eq!(b1, b2);

    // Cross-party reads see identical V2 closure & immutable V1 history with private, no-store.
    for tok in ["m1", "c3"] {
        let (st, cache, _, b) = http_as(
            &f.app,
            tok,
            Method::GET,
            "/api/v1/inventory/stocktakes",
            None,
            None,
        )
        .await?;
        assert_eq!(st, 200, "{}", String::from_utf8_lossy(&b));
        assert_eq!(cache, "private, no-store");
        let list = serde_json::from_slice::<Value>(&b)?;
        let items = list["items"].as_array().ok_or("items")?;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["stocktakeId"], v2);
        assert_eq!(items[1]["stocktakeId"], v1);

        let (st, _, _, b) = http_as(
            &f.app,
            tok,
            Method::GET,
            &format!("/api/v1/inventory/stocktakes/{v2}"),
            None,
            None,
        )
        .await?;
        assert_eq!(st, 200);
        let d2 = serde_json::from_slice::<Value>(&b)?;
        assert_eq!(d2["status"], "CLOSED");
        assert_eq!(d2["revision"], 2);
        assert_eq!(d2["previousStocktakeId"], v1);
        assert_eq!(d2["previousReturnReason"], "Recheck shelf count");
        assert_eq!(d2["bookQtyMicro"], "3000000");
        assert_eq!(d2["rawQtyMicro"], "2000000");
        assert_eq!(d2["varianceQtyMicro"], "-1000000");
        assert_eq!(d2["quorum"], 2);
        assert_eq!(d2["quorumMet"], true);
        assert_eq!(d2["approverUserId"], a3);
        assert!(d2["postingEntryId"].is_string());

        let (st, _, _, b) = http_as(
            &f.app,
            tok,
            Method::GET,
            &format!("/api/v1/inventory/stocktakes/{v1}"),
            None,
            None,
        )
        .await?;
        assert_eq!(st, 200);
        let d1 = serde_json::from_slice::<Value>(&b)?;
        assert_eq!(d1["status"], "RETURNED");
        assert_eq!(d1["revision"], 1);
        assert_eq!(d1["returnReason"], "Recheck shelf count");
        assert_eq!(d1["supersededByStocktakeId"], v2);
        assert!(d1["postingEntryId"].is_null());
    }

    // DB invariants: exactly one write-off (100 minor on 94), remaining 2_000_000, 2 movements.
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let (mov_cnt, rem): (i64, i64) = db.query_row(
            "SELECT COUNT(*), COALESCE(SUM(qty_micro),0) FROM inv_stock_movement WHERE org_id=?1",
            [f.org.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((mov_cnt, rem), (2, 2_000_000));
        let d94: i64 = db.query_row(
            "SELECT COALESCE(SUM(CASE l.side WHEN 'debit' THEN l.amount_minor ELSE -l.amount_minor END),0)
             FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
             WHERE l.org_id=?1 AND l.book_code='RSBU' AND v.code='94'",
            [f.org.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(d94, 100);
        tx.commit()?;
    }

    // p7 -> p8 revocation: revoke roles -> 403 with zero ID leakage.
    f.state.authz.with_lock(|s| {
        s.registry
            .revoke_user_role(&f.org, &a3, PersonaId::ChiefAccountant.builtin_role_key());
        s.registry.revoke_user_role(
            &f.org,
            &a1,
            PersonaId::WarehouseMarketplace.builtin_role_key(),
        );
        Ok(())
    })?;
    for (tok, method, path, body, key) in [
        (
            "c3",
            Method::GET,
            "/api/v1/inventory/stocktakes".to_owned(),
            None,
            None,
        ),
        (
            "m1",
            Method::GET,
            format!("/api/v1/inventory/stocktakes/{v2}"),
            None,
            None,
        ),
        (
            "c3",
            Method::POST,
            format!("/api/v1/inventory/stocktakes/{v2}/approve"),
            Some(json!({"stocktakeId": v2})),
            Some("z224-stocktake-revoked-app"),
        ),
    ] {
        let (st, _, _, b) = http_as(&f.app, tok, method, &path, body.as_ref(), key).await?;
        assert_eq!(st, 403, "{path}: {}", String::from_utf8_lossy(&b));
        let text = String::from_utf8_lossy(&b);
        assert!(!text.contains(&v1), "leaked v1 id on {path}");
        for field in [
            "Recheck shelf count",
            "bookQtyMicro",
            "rawQtyMicro",
            "varianceQtyMicro",
            "postingEntryId",
            "CLOSED",
            "RETURNED",
        ] {
            assert!(!text.contains(field), "leaked {field} on {path}");
        }
        let problem: Value = serde_json::from_slice(&b)?;
        assert_eq!(problem["code"], "aifina.auth.permission_denied");
        assert!(
            !problem["detail"].as_str().unwrap_or("").contains(&v2),
            "leaked v2 id in detail on {path}"
        );
    }
    Ok(())
}
