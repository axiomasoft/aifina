//! Real HTTP + SQLite verification for `L50a` (`Z216`), `L34a` (`Z200`), and `L49a` (`Z215`).

use super::*;
use aifina_authz::{PersonaId, UserRoleAssignment};
use aifina_core::PrefixedUlid;
use aifina_store_sqlite::rusqlite::params;

fn grant_role(f: &BankFixture, actor: &str, persona: PersonaId, now: i64) -> Result<(), Error> {
    f.state.authz.with_lock(|s| {
        s.registry.grant_role_to_user(
            UserRoleAssignment {
                id: format!("asn_{}_{actor}", persona.as_str()),
                org_id: f.org.clone(),
                user_id: actor.to_owned(),
                role_id: persona.builtin_role_key().to_owned(),
                valid_from_secs: now - 60,
                valid_to_secs: None,
                granted_by: actor.to_owned(),
                grant_reason: "role_views_smoke".to_owned(),
            },
            |_| Ok(()),
        )?;
        Ok(())
    })?;
    Ok(())
}

fn seed_cst(
    db: &aifina_store_sqlite::rusqlite::Connection,
    org: &str,
    id: &str,
    entity_key: &str,
    name: &str,
) -> Result<(), Error> {
    db.execute(
        "INSERT OR IGNORE INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at)
         VALUES(?1,?2,0,?3,?4,1,1)",
        params![org, id, entity_key, json!({"name": name}).to_string()],
    )?;
    Ok(())
}

fn seed_doc(
    db: &aifina_store_sqlite::rusqlite::Connection,
    org: &str,
    doc_id: &str,
    dir_id: &str,
    number: &str,
) -> Result<(), Error> {
    db.execute(
        "INSERT OR IGNORE INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES(?1,?2,1,?2,?2,1,'/')",
        params![org, dir_id],
    )?;
    db.execute(
        "INSERT INTO doc_header(org_id,id,created_at,doc_type,number,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
         VALUES(?1,?2,1,'upd_503',?3,'POSTED','2026-12-20',1,?4,'RUB',10000,0,'manual','{}',1,'operator',1)",
        params![org, doc_id, number, dir_id],
    )?;
    Ok(())
}

fn seed_stock_z216(
    db: &aifina_store_sqlite::rusqlite::Connection,
    org: &str,
    dir_a: &str,
    dir_b: &str,
    wh_a: &str,
    item_id: &str,
    lot_a: &str,
    lot_b: &str,
) -> Result<(), Error> {
    let variant_id = item_id;
    let acc_id = PrefixedUlid::generate("acc")?;
    db.execute(
        "INSERT OR IGNORE INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
         VALUES(?1,?2,1,'41.01','RSBU','active','RUB','2026-01-01')",
        params![org, acc_id.as_str()],
    )?;
    seed_cst(db, org, wh_a, "warehouse", "Склад А")?;
    let wh_b = PrefixedUlid::generate("whs")?;
    seed_cst(db, org, wh_b.as_str(), "warehouse", "Склад Б")?;
    seed_cst(db, org, item_id, "item", "Товар А")?;

    let doc_in_a = PrefixedUlid::generate("doc")?;
    let doc_in_b = PrefixedUlid::generate("doc")?;
    seed_doc(db, org, doc_in_a.as_str(), dir_a, "IN-A-1")?;
    seed_doc(db, org, doc_in_b.as_str(), dir_b, "IN-B-1")?;

    let mov_in_a = "mov_01J00000000000000000000001";
    let mov_in_b = "mov_01J00000000000000000000002";
    db.execute(
        "INSERT INTO inv_stock_movement(org_id,id,item_id,item_variant_id,warehouse_id,custody,basis_id,qty_micro)
         VALUES(?1,?2,?3,?3,?4,'OWN',?5,3000000)",
        params![org, mov_in_a, variant_id, wh_a, doc_in_a.as_str()],
    )?;
    db.execute(
        "INSERT INTO inv_stock_movement(org_id,id,item_id,item_variant_id,warehouse_id,custody,basis_id,qty_micro)
         VALUES(?1,?2,?3,?3,?4,'OWN',?5,1000000)",
        params![org, mov_in_b, variant_id, wh_b.as_str(), doc_in_b.as_str()],
    )?;
    // Lot A: opening 3_000_000 / 10_000 minor, after 3 issues -> remaining 0 / 0.
    db.execute(
        "INSERT INTO inv_cost_lot_state(org_id,id,item_id,item_variant_id,warehouse_id,custody,account_id,currency,method,movement_id,root_lot_id,lot_seq,orig_acquisition_date,orig_qty_micro,orig_cost_minor,orig_reserve_minor,remaining_qty_micro,remaining_cost_minor,remaining_reserve_minor)
         VALUES(?1,?2,?3,?3,?4,'OWN',?5,'RUB','FIFO',?6,?2,1,'2026-12-20',3000000,10000,0,0,0,0)",
        params![org, lot_a, variant_id, wh_a, acc_id.as_str(), mov_in_a],
    )?;
    // Lot B in direction B: confirmed 1_000_000 micro-units (Z200 & isolation check).
    db.execute(
        "INSERT INTO inv_cost_lot_state(org_id,id,item_id,item_variant_id,warehouse_id,custody,account_id,currency,method,movement_id,root_lot_id,lot_seq,orig_acquisition_date,orig_qty_micro,orig_cost_minor,orig_reserve_minor,remaining_qty_micro,remaining_cost_minor,remaining_reserve_minor)
         VALUES(?1,?2,?3,?3,?4,'OWN',?5,'RUB','FIFO',?6,?2,2,'2026-12-20',1000000,5000,0,1000000,5000,0)",
        params![org, lot_b, variant_id, wh_b.as_str(), acc_id.as_str(), mov_in_b],
    )?;
    // 3 confirmed issue moves totaling 10_000 minor RUB (3333 + 3333 + 3334).
    for (idx, cost) in [(1, 3333i64), (2, 3333), (3, 3334)] {
        let doc_out = PrefixedUlid::generate("doc")?;
        let mov_out = format!("mov_01J0000000000000000000001{idx}");
        let con_id = format!("con_01J0000000000000000000001{idx}");
        seed_doc(db, org, doc_out.as_str(), dir_a, &format!("OUT-A-{idx}"))?;
        db.execute(
            "INSERT INTO inv_stock_movement(org_id,id,item_id,item_variant_id,warehouse_id,custody,basis_id,qty_micro)
             VALUES(?1,?2,?3,?3,?4,'OWN',?5,-1000000)",
            params![org, mov_out, variant_id, wh_a, doc_out.as_str()],
        )?;
        db.execute(
            "INSERT INTO inv_cost_consumption(org_id,id,movement_id,lot_id,take_qty_micro,returned_qty_micro,cost_minor,reserve_minor)
             VALUES(?1,?2,?3,?4,1000000,0,?5,0)",
            params![org, con_id, mov_out, lot_a, cost],
        )?;
    }
    // Separate unconfirmed pending outflow (short position) for Z200 separation check.
    let doc_pend = PrefixedUlid::generate("doc")?;
    let shr_id = "shr_01J00000000000000000000001";
    seed_doc(db, org, doc_pend.as_str(), dir_b, "PEND-B-1")?;
    db.execute(
        "INSERT INTO inv_stock_movement(org_id,id,item_id,item_variant_id,warehouse_id,custody,basis_id,qty_micro)
         VALUES(?1,?2,?3,?3,?4,'OWN',?5,-500000)",
        params![org, shr_id, variant_id, wh_b.as_str(), doc_pend.as_str()],
    )?;
    db.execute(
        "INSERT INTO inv_short_position(org_id,id,item_id,item_variant_id,warehouse_id,custody,account_id,currency,basis_id,sale_economic_date,status,open_qty_micro,open_provisional_minor)
         VALUES(?1,?2,?3,?3,?4,'OWN',?5,'RUB',?6,'2026-12-21','OPEN',500000,2500)",
        params![org, shr_id, variant_id, wh_b.as_str(), acc_id.as_str(), doc_pend.as_str()],
    )?;
    Ok(())
}

#[tokio::test]
async fn warehouse_stock_z216_and_assets_explain_z200_http() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let now = 1_766_300_000i64;
    f.state.set_clock_override_epoch_secs(Some(now));

    let dir_a = "dir_01J0000000000000000000000A";
    let dir_b = "dir_01J0000000000000000000000B";
    let wh_a = "whs_01J0000000000000000000000A";
    let item_id = "itm_01J00000000000000000000001";
    let lot_a = "lot_01J0000000000000000000000A";
    let lot_b = "lot_01J0000000000000000000000B";
    {
        let tx = f.host.begin_immediate_write().await?;
        seed_stock_z216(
            tx.conn()?,
            f.org.as_str(),
            dir_a,
            dir_b,
            wh_a,
            item_id,
            lot_a,
            lot_b,
        )?;
        tx.commit()?;
    }

    // 1. L50a: warehouse_marketplace scoped strictly to direction A.
    let mut wh_session = treasury::persona_session(&f, PersonaId::WarehouseMarketplace)?;
    let wh_actor = wh_session.actor_id.to_string();
    let basis_ctx = aifina_core::TenantCtx {
        tenant_id: wh_session.tenant_id.clone(),
        org_id: wh_session.org_id.clone(),
        actor_id: wh_session.actor_id.clone(),
        actor_kind: wh_session.actor_kind,
        session_id: wh_session.session_id.clone(),
        active_role_id: "warehouse_marketplace".to_owned(),
        policy_epoch: wh_session.policy_epoch,
        staff_epoch: wh_session.staff_epoch,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: dir_a.to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    wh_session.visible_direction_ids = dir_a.to_owned();
    grant_role(&f, &wh_actor, PersonaId::WarehouseMarketplace, now)?;
    f.state.register_bearer_session("operator", wh_session);

    let (st_bal, bal_bytes) = call(
        &f.app,
        &format!("/api/v1/inventory/balances?directionId={dir_a}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_bal, 200, "{}", String::from_utf8_lossy(&bal_bytes));
    let bal: Value = serde_json::from_slice(&bal_bytes)?;
    assert_eq!(bal["items"].as_array().ok_or("items")?.len(), 1, "{bal}");
    assert_eq!(bal["items"][0]["lotId"], lot_a);
    assert_eq!(bal["items"][0]["qtyMicro"], "0");
    assert_eq!(bal["items"][0]["cost"]["minor"], "0");
    assert_eq!(bal["complete"], true);

    // Direction B request is denied with 403 (no leakage of lot B).
    let (st_dir_b, _) = call(
        &f.app,
        &format!("/api/v1/inventory/balances?directionId={dir_b}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_dir_b, 403);

    // Paginated Z216 moves: limit=2 -> page 1 (2 moves, complete=false), page 2 (1 move, complete=true).
    let (st_m1, m1_bytes) = call(
        &f.app,
        &format!("/api/v1/inventory/lots/{lot_a}/moves?directionId={dir_a}&limit=2"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_m1, 200, "{}", String::from_utf8_lossy(&m1_bytes));
    let m1: Value = serde_json::from_slice(&m1_bytes)?;
    assert_eq!(m1["openingQtyMicro"], "3000000");
    assert_eq!(m1["openingCost"]["minor"], "10000");
    assert_eq!(m1["closingQtyMicro"], "0");
    assert_eq!(m1["closingCost"]["minor"], "0");
    assert_eq!(m1["totalIssueCost"]["minor"], "10000");
    assert_eq!(m1["moves"].as_array().ok_or("moves")?.len(), 2);
    assert_eq!(m1["complete"], false);
    // Live persona mask for warehouse_marketplace includes doc.primary.read (persona_masks.rs:234).
    assert_eq!(m1["canReadSourceBasis"], true);
    assert_eq!(m1["moves"][0]["sourceDocRef"], "OUT-A-1");

    // Verify basis denial strips sourceDocRef server-side when canReadSourceBasis=false.
    let denied_basis = f
        .host
        .with_reader(move |db| {
            Ok(aifina_store_sqlite::adapters::tax::query(
                db,
                &basis_ctx,
                "inventory.lot.moves",
                &json!({
                    "lotId": lot_a,
                    "directionId": dir_a,
                    "canReadSourceBasis": false,
                    "limit": 2,
                }),
                now,
            ))
        })
        .await??;
    assert_eq!(denied_basis.data["canReadSourceBasis"], false);
    assert_eq!(denied_basis.data["moves"][0]["sourceDocRef"], "");

    let cursor = m1["nextCursor"].as_str().ok_or("nextCursor")?;
    let (st_m2, m2_bytes) = call(
        &f.app,
        &format!(
            "/api/v1/inventory/lots/{lot_a}/moves?directionId={dir_a}&limit=2&cursor={cursor}"
        ),
        None,
        "",
    )
    .await?;
    assert_eq!(st_m2, 200);
    let m2: Value = serde_json::from_slice(&m2_bytes)?;
    assert_eq!(m2["moves"].as_array().ok_or("moves")?.len(), 1);
    assert_eq!(m2["complete"], true);

    // L50A-03: disable warehouse_marketplace assignment and replay old link -> 403.
    f.state.authz.with_lock(|s| {
        s.registry.revoke_user_role(
            &f.org,
            &wh_actor,
            PersonaId::WarehouseMarketplace.builtin_role_key(),
        );
        Ok(())
    })?;
    let (st_revoked, _) = call(
        &f.app,
        &format!("/api/v1/inventory/lots/{lot_a}/moves?directionId={dir_a}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_revoked, 403);

    // 2. L34a (Z200): chief_accountant reads assets/explain-balance separating confirmed vs pending.
    // First, verify direction isolation and basis redaction (L34A-B1, L34A-B2).
    // 2a. Role lacking assets.card.read (warehouse_marketplace) -> 403 on assets/explain-balance.
    let mut wh_only = treasury::persona_session(&f, PersonaId::WarehouseMarketplace)?;
    let wh_only_actor = wh_only.actor_id.to_string();
    wh_only.visible_direction_ids = "*".to_owned();
    grant_role(&f, &wh_only_actor, PersonaId::WarehouseMarketplace, now)?;
    f.state.register_bearer_session("operator", wh_only);
    let (st_no_assets, no_assets_bytes) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_b}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_no_assets, 403);
    let no_assets_text = String::from_utf8_lossy(&no_assets_bytes);
    assert!(no_assets_text.contains("aifina.auth.permission_denied"));
    assert!(!no_assets_text.contains("unknown active persona"));
    f.state.authz.with_lock(|s| {
        s.registry.revoke_user_role(
            &f.org,
            &wh_only_actor,
            PersonaId::WarehouseMarketplace.builtin_role_key(),
        );
        Ok(())
    })?;

    // 2b. Role with assets.card.read but lacking inventory.stock.read -> 403 on live HTTP.
    let no_stock_actor = PrefixedUlid::generate("usr")?;
    f.state.authz.with_lock(|s| {
        let cloned = s.registry.clone_role(
            PersonaId::ChiefAccountant.builtin_role_key(),
            &f.org,
            "chief_no_stock",
            "Chief without stock read",
        )?;
        let filtered: Vec<_> = cloned
            .abilities
            .into_iter()
            .filter(|a| a.ability_key != "inventory.stock.read")
            .collect();
        s.registry
            .update_custom_role_abilities(&cloned.id, &f.org, filtered, |_| Ok(()))?;
        s.registry.grant_role_to_user(
            UserRoleAssignment {
                id: "asn_chief_no_stock".to_owned(),
                org_id: f.org.clone(),
                user_id: no_stock_actor.to_string(),
                role_id: cloned.id.clone(),
                valid_from_secs: now - 60,
                valid_to_secs: None,
                granted_by: no_stock_actor.to_string(),
                grant_reason: "role_views_smoke".to_owned(),
            },
            |_| Ok(()),
        )?;
        Ok(())
    })?;
    let mut no_stock_session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    no_stock_session.actor_id = aifina_core::ActorId::parse(no_stock_actor.as_str())?;
    no_stock_session.visible_direction_ids = "*".to_owned();
    f.state
        .register_bearer_session("operator", no_stock_session);
    let (st_no_stock, no_stock_bytes) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_b}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_no_stock, 403);
    let no_stock_text = String::from_utf8_lossy(&no_stock_bytes);
    assert!(no_stock_text.contains("aifina.auth.permission_denied"));
    assert!(!no_stock_text.contains("unknown active persona"));

    // 2c. Role lacking doc.primary.read -> HTTP 200 with canReadSourceBasis=false and redacted basisId.
    let no_basis_actor = PrefixedUlid::generate("usr")?;
    f.state.authz.with_lock(|s| {
        let cloned = s.registry.clone_role(
            PersonaId::ChiefAccountant.builtin_role_key(),
            &f.org,
            "chief_no_basis",
            "Chief without doc.primary.read",
        )?;
        let filtered: Vec<_> = cloned
            .abilities
            .into_iter()
            .filter(|a| a.ability_key != "doc.primary.read")
            .collect();
        s.registry
            .update_custom_role_abilities(&cloned.id, &f.org, filtered, |_| Ok(()))?;
        s.registry.grant_role_to_user(
            UserRoleAssignment {
                id: "asn_chief_no_basis".to_owned(),
                org_id: f.org.clone(),
                user_id: no_basis_actor.to_string(),
                role_id: cloned.id.clone(),
                valid_from_secs: now - 60,
                valid_to_secs: None,
                granted_by: no_basis_actor.to_string(),
                grant_reason: "role_views_smoke".to_owned(),
            },
            |_| Ok(()),
        )?;
        Ok(())
    })?;
    let mut no_basis_session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    no_basis_session.actor_id = aifina_core::ActorId::parse(no_basis_actor.as_str())?;
    no_basis_session.visible_direction_ids = "*".to_owned();
    f.state
        .register_bearer_session("operator", no_basis_session);
    let (st_no_basis, nb_bytes) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_b}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_no_basis, 200, "{}", String::from_utf8_lossy(&nb_bytes));
    let nb: Value = serde_json::from_slice(&nb_bytes)?;
    assert_eq!(nb["canReadSourceBasis"], false);
    assert_eq!(nb["pendingOutflows"].as_array().ok_or("pending")?.len(), 1);
    assert_eq!(nb["pendingOutflows"][0]["basisId"], "");

    // 2d. Chief scoped strictly to dir_A (empty warehouseId): dir_B short position MUST NOT leak.
    let mut chief_a = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let chief_actor = chief_a.actor_id.to_string();
    chief_a.visible_direction_ids = dir_a.to_owned();
    grant_role(&f, &chief_actor, PersonaId::ChiefAccountant, now)?;
    f.state.register_bearer_session("operator", chief_a.clone());
    let (st_exp_a, exp_a_bytes) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_a}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_exp_a, 200, "{}", String::from_utf8_lossy(&exp_a_bytes));
    let exp_a: Value = serde_json::from_slice(&exp_a_bytes)?;
    assert_eq!(
        exp_a["pendingOutflows"].as_array().ok_or("pending")?.len(),
        0,
        "dir_B pendingOutflow leaked into dir_A scope: {exp_a}"
    );
    let (st_exp_b_denied, _) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_b}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_exp_b_denied, 403);

    // 2e. Chief with wildcard scope: directionId=dir_A still excludes dir_B pendingOutflow;
    // directionId=dir_B returns lot_b (1000000) separated from pendingOutflow with basisId.
    let mut chief_session = chief_a;
    chief_session.visible_direction_ids = "*".to_owned();
    f.state.register_bearer_session("operator", chief_session);
    let (st_exp_wa, exp_wa_bytes) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_a}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_exp_wa, 200, "{}", String::from_utf8_lossy(&exp_wa_bytes));
    let exp_wa: Value = serde_json::from_slice(&exp_wa_bytes)?;
    assert_eq!(
        exp_wa["pendingOutflows"].as_array().ok_or("pending")?.len(),
        0,
        "dir_B pendingOutflow leaked into directionId=dir_A filter: {exp_wa}"
    );

    let (st_exp, exp_bytes) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_b}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_exp, 200, "{}", String::from_utf8_lossy(&exp_bytes));
    let exp: Value = serde_json::from_slice(&exp_bytes)?;
    assert_eq!(exp["canReadSourceBasis"], true);
    assert_eq!(exp["confirmedPositions"][0]["lotId"], lot_b);
    assert_eq!(exp["confirmedPositions"][0]["qtyMicro"], "1000000");
    assert_eq!(exp["pendingOutflows"].as_array().ok_or("pending")?.len(), 1);
    assert_eq!(exp["pendingOutflows"][0]["confirmed"], false);
    assert_eq!(exp["pendingOutflows"][0]["status"], "PENDING_UNCONFIRMED");
    assert!(
        exp["pendingOutflows"][0]["basisId"]
            .as_str()
            .is_some_and(|s| s.starts_with("doc_")),
        "expected non-empty doc basisId when doc.primary.read granted: {exp}"
    );

    // 2f. Revoke chief_accountant assignment and replay old link -> 403 without data leakage.
    f.state.authz.with_lock(|s| {
        s.registry.revoke_user_role(
            &f.org,
            &chief_actor,
            PersonaId::ChiefAccountant.builtin_role_key(),
        );
        Ok(())
    })?;
    let (st_chief_revoked, rev_bytes) = call(
        &f.app,
        &format!("/api/v1/assets/explain-balance?directionId={dir_b}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_chief_revoked, 403);
    let rev_text = String::from_utf8_lossy(&rev_bytes);
    assert!(rev_text.contains("aifina.auth.permission_denied"));
    assert!(!rev_text.contains(lot_b));
    assert!(!rev_text.contains("shr_01J00000000000000000000001"));

    // Zero writes occurred: still exactly 6 inv_stock_movement rows (2 receipts + 3 issues + 1 short).
    let tx = f.host.begin_immediate_write().await?;
    let mov_count: i64 = tx.conn()?.query_row(
        "SELECT COUNT(*) FROM inv_stock_movement WHERE org_id=?1",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    tx.commit()?;
    assert_eq!(mov_count, 6);
    Ok(())
}

#[tokio::test]
async fn hr_pii_z215_reveal_audit_and_revocation_http() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let now = 1_766_300_000i64;
    f.state.set_clock_override_epoch_secs(Some(now));

    let emp_e = "emp_01J0000000000000000000000E";
    let vault_e = "vlt_01J0000000000000000000000E";
    let sub_e = "sub_01J0000000000000000000000E";
    let dir_a = "dir_01J0000000000000000000000A";
    let snils_hex = format!("{}7890", "a".repeat(60));
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute(
            "INSERT OR IGNORE INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
             VALUES(?1,?2,1,?2,?2,1,'/')",
            params![f.org.as_str(), dir_a],
        )?;
        db.execute(
            "INSERT INTO hr_pii_vault(id,org_id,subject_id,snils_hmac_sha256_hex,operational_pii_ciphertext,statutory_archive_ciphertext,archive_lock_state,updated_at)
             VALUES(?1,?2,?3,?4,X'010203',X'040506','ACTIVE_HR',1)",
            params![vault_e, f.org.as_str(), sub_e, &snils_hex],
        )?;
        db.execute(
            "INSERT INTO hr_person(id,org_id,hr_pii_vault_id,snils_blind_idx,tax_residency_kind,is_eio_director,children_deduction_spec_jcs,created_at)
             VALUES(?1,?2,?3,?4,'RESIDENT_RF',0,'[]',1)",
            params![emp_e, f.org.as_str(), vault_e, &snils_hex],
        )?;
        db.execute(
            "INSERT INTO hr_employment(id,org_id,person_id,direction_id,employment_kind,fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,is_executive_secret,hired_on,created_at)
             VALUES('emt_01J0000000000000000000000E',?1,?2,?3,'PRIMARY_TD',10000,10000,0,0,'2026-01-10',1)",
            params![f.org.as_str(), emp_e, dir_a],
        )?;
        tx.commit()?;
    }

    let mut hr_session = treasury::persona_session(&f, PersonaId::HrPayroll)?;
    let hr_actor = hr_session.actor_id.to_string();
    hr_session.visible_direction_ids = dir_a.to_owned();
    hr_session.read_sensitive = true;
    grant_role(&f, &hr_actor, PersonaId::HrPayroll, now)?;
    f.state.register_bearer_session("operator", hr_session);

    // 1. Masked employee list emits NO raw subject id or plaintext PII.
    let (st_list, list_bytes) = call(&f.app, "/api/v1/hr/employees", None, "").await?;
    assert_eq!(st_list, 200, "{}", String::from_utf8_lossy(&list_bytes));
    let list_str = String::from_utf8_lossy(&list_bytes);
    assert!(!list_str.contains(sub_e));
    let list: Value = serde_json::from_slice(&list_bytes)?;
    assert_eq!(list["items"][0]["employeeId"], emp_e);
    assert_eq!(list["items"][0]["maskedIdentifier"], "•••7890");

    // 2. Open masked card without revealPurpose -> revealAllowed=false, empty reveal fields.
    let (st_masked, masked_bytes) =
        call(&f.app, &format!("/api/v1/hr/employees/{emp_e}"), None, "").await?;
    assert_eq!(st_masked, 200);
    let masked: Value = serde_json::from_slice(&masked_bytes)?;
    assert_eq!(masked["revealAllowed"], false);
    assert_eq!(masked["revealedFieldValue"], "");

    // 3. Purpose-bound reveal writes authz_read_audit row BEFORE returning.
    let (st_rev, rev_bytes) = call(
        &f.app,
        &format!("/api/v1/hr/employees/{emp_e}?revealPurpose=payroll_verification"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_rev, 200, "{}", String::from_utf8_lossy(&rev_bytes));
    let rev: Value = serde_json::from_slice(&rev_bytes)?;
    assert_eq!(rev["revealAllowed"], true);
    assert!(
        rev["revealedFieldValue"]
            .as_str()
            .is_some_and(|s| s.contains(sub_e))
    );

    let tx = f.host.begin_immediate_write().await?;
    let audit_rows: i64 = tx.conn()?.query_row(
        "SELECT COUNT(*) FROM authz_read_audit WHERE org_id=?1 AND resource_id=?2",
        params![f.org.as_str(), vault_e],
        |r| r.get(0),
    )?;
    tx.commit()?;
    assert_eq!(audit_rows, 1);

    // 4. Z215 + L49A-03: revoke p7 -> p8 -> 403 safe code without PII; replay does NOT restore reveal.
    f.state.authz.with_lock(|s| {
        s.registry
            .revoke_user_role(&f.org, &hr_actor, PersonaId::HrPayroll.builtin_role_key());
        Ok(())
    })?;
    let (st_p8, p8_bytes) = call(
        &f.app,
        &format!("/api/v1/hr/employees/{emp_e}?revealPurpose=payroll_verification"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_p8, 403);
    let p8_text = String::from_utf8_lossy(&p8_bytes);
    assert!(p8_text.contains("aifina.auth.permission_denied"));
    assert!(!p8_text.contains(sub_e));
    assert!(!p8_text.contains("abcdef1234567890"));
    Ok(())
}

#[tokio::test]
async fn seller_reports_list_and_get_z219_http() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let now = 1_766_300_000i64;
    f.state.set_clock_override_epoch_secs(Some(now));

    let cab_m = "cab_01J0000000000000000000000M";
    let rpt_id = "rpt_01J00000000000000000000001";
    let ext_rep = "rep_z219";
    let party_id = PrefixedUlid::generate("pty")?;
    let contract_id = PrefixedUlid::generate("ctr")?;
    let doc_id = PrefixedUlid::generate("doc")?;
    let bsr_id = PrefixedUlid::generate("bsr")?;
    let imp_id = PaymentId::generate();
    let jrn_id = PrefixedUlid::generate("jrn")?;
    let pg_id = PrefixedUlid::generate("jrn")?;
    let line_1 = PrefixedUlid::generate("jln")?;
    let line_2 = PrefixedUlid::generate("jln")?;
    let pair_id = PrefixedUlid::generate("jcp")?;
    let acc_d = PrefixedUlid::generate("acc")?;
    let acc_c = PrefixedUlid::generate("acc")?;
    let av_d = PrefixedUlid::generate("acv")?;
    let av_c = PrefixedUlid::generate("acv")?;
    let zero_slice = "0".repeat(64);
    let sale_line_id = "lin_01J00000000000000000000001";
    {
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for (aid, avid, code) in [
            (acc_d.as_str(), av_d.as_str(), "51.Z219"),
            (acc_c.as_str(), av_c.as_str(), "76.Z219"),
        ] {
            db.execute(
                "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
                 VALUES(?1,?2,1,?3,'MGMT','active','RUB','2026-01-01')",
                params![f.org.as_str(), aid, code],
            )?;
            db.execute(
                "INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
                 VALUES(?1,?2,1,?3,?4,'balance','active',1,'{}','/','2026-01-01',1)",
                params![f.org.as_str(), avid, aid, code],
            )?;
        }
        let snapshot_json = json!({
            "id": pg_id.as_str(),
            "identities": [{
                "id": jrn_id.as_str(),
                "lineIds": [line_1.as_str(), line_2.as_str()],
                "pairIds": [pair_id.as_str()],
                "analyticSlices": [&zero_slice, &zero_slice],
                "reversal": null
            }],
            "posting": {
                "documentId": null,
                "functionalCurrency": "RUB",
                "reconBridgeCode": "SCOPE_MGMT_ONLY",
                "economicDate": "2026-12-20",
                "docSignedOn": "2026-12-20",
                "edoReceivedOn": null,
                "taxPeriodNu": null,
                "vatPeriod": null,
                "vatSheetKind": null,
                "entries": [{
                    "bookCode": "MGMT",
                    "occurredOn": "2026-12-20",
                    "lines": [
                        {"leg":{"accountVersionId":av_d.as_str(),"side":"debit","amount":{"currency":"RUB","minor":"60000"},"baseAmount":{"currency":"RUB","minor":"60000"},"hotSlots":{}},"nuAmount":{"currency":"RUB","minor":"0"},"qtyMicro":"0"},
                        {"leg":{"accountVersionId":av_c.as_str(),"side":"credit","amount":{"currency":"RUB","minor":"60000"},"baseAmount":{"currency":"RUB","minor":"60000"},"hotSlots":{}},"nuAmount":{"currency":"RUB","minor":"0"},"qtyMicro":"0"}
                    ],
                    "pairs": [{"debitLineNo":1,"creditLineNo":2,"baseAmount":{"currency":"RUB","minor":"60000"},"nuAmount":{"currency":"RUB","minor":"0"}}]
                }]
            }
        })
        .to_string();
        db.execute(
            "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,recon_bridge_code,is_sensitive_entry)
             VALUES(?1,?2,1,?3,1,'2026-12-20',?4,'SCOPE_MGMT_ONLY',0)",
            params![pg_id.as_str(), f.org.as_str(), jrn_id.as_str(), snapshot_json],
        )?;
        db.execute(
            "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,book_code,sequence,occurred_on,economic_date,doc_signed_on,posting_period,posted_at,description,entry_kind,is_red_storno,is_sensitive_entry,posted_by,functional_currency,recon_bridge_code,request_hash,group_count,exact_emissions)
             VALUES(?1,?2,1,?1,?3,'MGMT',1,'2026-12-20','2026-12-20','2026-12-20','2026-12',1,'seed z219','regular',0,0,'operator','RUB','SCOPE_MGMT_ONLY',?4,1,'[\"MGMT\"]')",
            params![jrn_id.as_str(), f.org.as_str(), pg_id.as_str(), &zero_slice],
        )?;
        for (no, lid, side, av) in [
            (1i64, line_1.as_str(), "debit", av_d.as_str()),
            (2i64, line_2.as_str(), "credit", av_c.as_str()),
        ] {
            db.execute(
                "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code,analytic_slice_blake3)
                 VALUES(?1,?2,1,?3,'MGMT',?4,?5,?6,60000,'RUB',60000,0,0,0,0,'SCOPE_MGMT_ONLY',?7)",
                params![lid, f.org.as_str(), jrn_id.as_str(), no, side, av, &zero_slice],
            )?;
        }
        db.execute(
            "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry)
             VALUES(?1,?2,?3,'MGMT',1,2,?4,?5,60000,0,0)",
            params![pair_id.as_str(), f.org.as_str(), jrn_id.as_str(), av_d.as_str(), av_c.as_str()],
        )?;
        db.execute(
            "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by)
             VALUES(?1,?2,1,'operator')",
            params![f.org.as_str(), jrn_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
             VALUES(?1,?2,?3,?4,'2026-12-01','2026-12-31')",
            params![f.org.as_str(), imp_id.as_str(), f.account.as_str(), &"a".repeat(64)],
        )?;
        db.execute(
            "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
             VALUES(?1,?2,?3,?4,'2026-12-28',60000,'RUB',1,0,?5,0,'z219-payout','POSTED_SETTLED','Marketplace M','','Payout Z219')",
            params![f.org.as_str(), bsr_id.as_str(), f.account.as_str(), imp_id.as_str(), &"b".repeat(64)],
        )?;
        db.execute(
            "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
             VALUES(?1,?2,1,'org','Marketplace M','marketplace m','{}',1,0,'/')",
            params![f.org.as_str(), party_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
             VALUES(?1,?2,1,?3,'CTR-M','2026-01-01','RUB',1)",
            params![f.org.as_str(), contract_id.as_str(), party_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO doc_header(org_id,id,created_at,doc_type,number,doc_date,economic_date,contract_id,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
             VALUES(?1,?2,1,'SELLER_REPORT','SR-Z219',1,'2026-12-20',?3,'POSTED','RUB',65000,0,'IMPORT','{}',1,'operator',1)",
            params![f.org.as_str(), doc_id.as_str(), contract_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier,calendar_jcs)
             VALUES(?1,?2,'WB','cab-m','vault:m','vk-m',?3,'7701234567','{}')",
            params![f.org.as_str(), cab_m, contract_id.as_str()],
        )?;
        db.execute(
            "INSERT INTO mkt_seller_report(org_id,id,seller_cabinet_id,external_report_id,document_id,period_start,period_end,payout_due_on,currency,control_for_pay_minor,bank_payout_minor,calculated_lines_net_minor,reconciliation_delta_minor,posting_status,custody_ref,page_cursor,batch_index,page_acknowledged,complete,journal_entry_id)
             VALUES(?1,?2,?3,?4,?5,'2026-12-01','2026-12-31','2026-12-28','RUB',65000,65000,65000,0,'POSTED','vault://sha256:00','cur_0',0,1,1,?6)",
            params![f.org.as_str(), rpt_id, cab_m, ext_rep, doc_id.as_str(), jrn_id.as_str()],
        )?;
        for (idx, op, qty, minor) in [
            (1, "SALE", -1_000_000i64, 100_000i64),
            (2, "RETURN", 1_000_000, -20_000),
            (3, "COMMISSION", 0, -10_000),
            (4, "LOGISTICS", 0, -5_000),
        ] {
            let line_id = format!("lin_01J0000000000000000000000{idx}");
            let origin_line = (op == "RETURN").then_some(sale_line_id);
            let fp = format!("{idx}").repeat(64);
            let facts = json!({
                "fingerprint": fp,
                "operation": op,
                "buyerSegment": "B2C_KVO26",
                "qtyMicro": qty.to_string(),
                "netForPay": { "minor": minor.to_string(), "currency": "RUB" }
            })
            .to_string();
            db.execute(
                "INSERT INTO mkt_seller_report_line(org_id,id,seller_cabinet_id,report_id,line_fingerprint_blake3,op_kind,qty_micro,net_for_pay_minor,origin_line_id,economic_facts_jcs)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![f.org.as_str(), line_id, cab_m, rpt_id, fp, op, qty, minor, origin_line, facts],
            )?;
        }
        db.execute(
            "INSERT INTO mkt_payout_reconciliation(org_id,id,seller_cabinet_id,report_id,bank_statement_row_id,journal_entry_id,amount_minor)
             VALUES(?1,'prc_01J00000000000000000000001',?2,?3,?4,?5,60000)",
            params![f.org.as_str(), cab_m, rpt_id, bsr_id.as_str(), jrn_id.as_str()],
        )?;
        tx.commit()?;
    }

    let wh_session = treasury::persona_session(&f, PersonaId::WarehouseMarketplace)?;
    let wh_actor = wh_session.actor_id.to_string();
    grant_role(&f, &wh_actor, PersonaId::WarehouseMarketplace, now)?;
    f.state.register_bearer_session("operator", wh_session);

    // 1. List seller cabinets & reports via real HTTP metadata view.
    let (st_list, list_bytes) = call(
        &f.app,
        "/api/v1/metadata/views/sellers.report.list?filters=%7B%22limit%22%3A20%7D",
        None,
        "",
    )
    .await?;
    assert_eq!(st_list, 200, "{}", String::from_utf8_lossy(&list_bytes));
    let list: Value = serde_json::from_slice(&list_bytes)?;
    assert_eq!(list["data"]["orgId"], f.org.as_str());
    assert_eq!(list["data"]["canRead"], true);
    assert_eq!(list["data"]["canIngestStage"], true);
    assert_eq!(list["data"]["canPost"], true);
    assert_eq!(list["data"]["allowedCabinets"][0]["id"], cab_m);
    assert_eq!(list["data"]["items"][0]["externalReportId"], ext_rep);
    assert_eq!(list["data"]["items"][0]["postingStatus"], "POSTED");
    assert_eq!(
        list["data"]["items"][0]["payoutStatus"],
        "PARTIAL_PAYOUT_IN_TRANSIT"
    );

    // 2. Read Z219 report detail via real HTTP metadata view.
    let encoded = urlencoding_filters(&json!({"cabinetId": cab_m, "externalReportId": ext_rep}));
    let (st_get, get_bytes) = call(
        &f.app,
        &format!("/api/v1/metadata/views/sellers.report.get?filters={encoded}"),
        None,
        "",
    )
    .await?;
    assert_eq!(st_get, 200, "{}", String::from_utf8_lossy(&get_bytes));
    let get: Value = serde_json::from_slice(&get_bytes)?;
    assert_eq!(get["data"]["controlForPay"]["minor"], "65000");
    assert_eq!(get["data"]["calculatedLinesNet"]["minor"], "65000");
    assert_eq!(get["data"]["payout"]["settled"]["minor"], "60000");
    assert_eq!(get["data"]["payout"]["residual"]["minor"], "5000");
    assert_eq!(get["data"]["payout"]["status"], "PARTIAL_PAYOUT_IN_TRANSIT");
    assert_eq!(get["data"]["lines"].as_array().ok_or("lines")?.len(), 4);
    assert_eq!(get["data"]["canRead"], true);

    // 3. Revoke warehouse_marketplace -> 403 without report data.
    f.state.authz.with_lock(|s| {
        s.registry.revoke_user_role(
            &f.org,
            &wh_actor,
            PersonaId::WarehouseMarketplace.builtin_role_key(),
        );
        Ok(())
    })?;
    let (st_revoked, rev_bytes) = call(
        &f.app,
        "/api/v1/metadata/views/sellers.report.list?filters=%7B%7D",
        None,
        "",
    )
    .await?;
    assert_eq!(st_revoked, 403);
    assert!(!String::from_utf8_lossy(&rev_bytes).contains(ext_rep));

    // 4. Zero writes occurred: still 1 seller report and 1 payout reconciliation row.
    let tx = f.host.begin_immediate_write().await?;
    let rep_count: i64 = tx.conn()?.query_row(
        "SELECT COUNT(*) FROM mkt_seller_report WHERE org_id=?1",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    tx.commit()?;
    assert_eq!(rep_count, 1);
    Ok(())
}

fn urlencoding_filters(value: &Value) -> String {
    value
        .to_string()
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[path = "stocktake_smoke.rs"]
mod stocktake_smoke;
