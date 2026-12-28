//! SQLite3MC regression tests for read-only draft posting previews, invalidation on
//! document/resource/policy/period/access changes (K8), cash preview purity, and rollback parity.
#![forbid(unsafe_code)]

use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use serde_json::{Value, json};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    rusqlite::Connection,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use zeroize::Zeroizing;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DOC_STOCK: &str = "doc_00000000000000000000000081";
const DOC_ROLLBACK: &str = "doc_00000000000000000000000082";
const DOC_CASH: &str = "doc_00000000000000000000000083";
const DOC_CASH_OVER: &str = "doc_00000000000000000000000084";
const LINE_1: &str = "lin_00000000000000000000000081";
const LINE_2: &str = "lin_00000000000000000000000082";
const LINE_OVER_1: &str = "lin_00000000000000000000000083";
const LINE_OVER_2: &str = "lin_00000000000000000000000084";
const LINE_RB_1: &str = "lin_00000000000000000000000085";
const LINE_RB_2: &str = "lin_00000000000000000000000086";
const DIR_ALLOWED: &str = "dir_00000000000000000000000006";
const DIR_OTHER: &str = "dir_00000000000000000000000009";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const CONTRACT_CASH: &str = "ctr_00000000000000000000000050";
const ACC_STOCK: &str = "acc_00000000000000000000000041";
const ACC_PAYABLE: &str = "acc_00000000000000000000000060";
const ACC_STOCK_VER: &str = "acv_00000000000000000000000041";
const ACC_PAYABLE_VER: &str = "acv_00000000000000000000000060";
const NOW_MS: i64 = 1_776_211_200_000;

fn role_ctx(
    org: OrgId,
    tenant: TenantId,
    actor_id: ActorId,
    role: &str,
    directions: &str,
    policy_epoch: u64,
    staff_epoch: u64,
) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant,
        org_id: org,
        actor_id,
        actor_kind: ActorKind::Human,
        correlation_id: CommandReceiptId::generate(),
        session_id: SessionId::generate(),
        active_role_id: role.into(),
        visible_direction_ids: directions.into(),
        read_sensitive: true,
        policy_epoch,
        staff_epoch,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn policy_json(require_preview: bool, allowed_extra: &[&str]) -> String {
    let mut allowed = vec![ACC_STOCK, ACC_PAYABLE];
    allowed.extend_from_slice(allowed_extra);
    json!({
        "primaryPostingPolicy": {
            "mode": "mandatory",
            "mandatoryBooks": ["RSBU"],
            "rules": {
                "stockDebitAccountId": ACC_STOCK,
                "payableCreditAccountId": ACC_PAYABLE
            },
            "allowedAccountIds": allowed,
            "requirePostingPreview": require_preview
        }
    })
    .to_string()
}

fn open_db(path: &std::path::Path) -> Res<SqliteLifecycleHost> {
    let key = Zeroizing::new([42u8; 32]);
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &key,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn seed_org(conn: &Connection, org: &OrgId, tenant: &TenantId, settings: &str) -> Res {
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'PreviewCo','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE',?3) ON CONFLICT(id) DO NOTHING",
        [org.as_str(), tenant.as_str(), settings],
    )?;
    conn.execute_batch(&format!(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_ALLOWED}',0,'Main','main',TRUE,'/') ON CONFLICT DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_OTHER}',0,'Other','other',TRUE,'/') ON CONFLICT DO NOTHING;
         INSERT INTO inv_availability_slot VALUES('{org}','STOCK_SKU','{WH_1}','{SKU_1}',0,0) ON CONFLICT DO NOTHING;
         INSERT INTO inv_availability_slot VALUES('{org}','STOCK_SKU','{WH_2}','{SKU_2}',0,0) ON CONFLICT DO NOTHING;
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
         VALUES('{org}','REGISTER','2026-04','OPEN',1,'fixture',0) ON CONFLICT DO NOTHING;
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
         VALUES('{org}','RSBU','2026-04','OPEN',1,'fixture',0) ON CONFLICT DO NOTHING;
         INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES
         ('{org}','{ACC_STOCK}',1000,'INV','SHARED','active','RUB','2026-01-01'),
         ('{org}','{ACC_PAYABLE}',1000,'AP','SHARED','active_passive','RUB','2026-01-01') ON CONFLICT DO NOTHING;
         INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES
         ('{org}','{ACC_STOCK_VER}',1000,'{ACC_STOCK}','INV','balance','active',TRUE,'{{\"en\":\"Inventory\"}}','/','2026-01-01',1000),
         ('{org}','{ACC_PAYABLE_VER}',1000,'{ACC_PAYABLE}','AP','balance','active_passive',TRUE,'{{\"en\":\"Payables\"}}','/','2026-01-01',1000) ON CONFLICT DO NOTHING;
         CREATE TABLE IF NOT EXISTS _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
         INSERT INTO _aifina_authority_state(id,active_lineage_id) VALUES(1,'NODE_A') ON CONFLICT(id) DO NOTHING;
         CREATE TABLE IF NOT EXISTS sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;"
    ))?;
    Ok(())
}

fn seed_cash_contract(conn: &Connection, org: &OrgId) -> Res {
    conn.execute_batch(&format!(
        "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
         VALUES('{org}','pty_00000000000000000000000050',0,'LEGAL_ENTITY','Supplier','supplier','{{}}',TRUE,FALSE,'/') ON CONFLICT DO NOTHING;
         INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
         VALUES('{org}','{CONTRACT_CASH}',0,'pty_00000000000000000000000050','CASH-1','2026-01-01','RUB',TRUE) ON CONFLICT DO NOTHING;"
    ))?;
    Ok(())
}

fn primary_doc(doc_id: &str, first_minor: i64, second_minor: i64) -> Value {
    primary_doc_lines(doc_id, LINE_1, LINE_2, first_minor, second_minor)
}

fn primary_doc_lines(
    doc_id: &str,
    line_1: &str,
    line_2: &str,
    first_minor: i64,
    second_minor: i64,
) -> Value {
    let total = first_minor + second_minor;
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let amounts = |m: i64| json!({"net": money(m), "vat": money(0), "gross": money(m)});
    let line = |id: &str, m: i64| {
        json!({
            "id": id,
            "qty_scaled_11": "100000000000",
            "price_scaled_11": (m * 1_000_000_000).to_string(),
            "accepted_qty_scaled_11": null,
            "vat_rate": {"num": 0, "den": 1},
            "rounding": "HALF_UP",
            "totals": amounts(m),
            "traces": []
        })
    };
    json!({
        "header": {
            "id": doc_id,
            "kind": "UPD_503",
            "economic_date": "2026-04-15",
            "doc_signed_on": "2026-04-15",
            "edo_received_on": null,
            "accepted_on": null,
            "buyer_accept_code": null,
            "minor_exponent": 2,
            "totals": amounts(total)
        },
        "lines": [line(line_1, first_minor), line(line_2, second_minor)],
        "advance_invoices": []
    })
}

fn stock_resources() -> Value {
    json!({
        (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
        (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
    })
}

fn swapped_stock_resources() -> Value {
    json!({
        (LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2},
        (LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1}
    })
}

fn count_i64(conn: &Connection, sql: &str, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(sql, [org.as_str()], |r| r.get(0))?)
}

fn run_cmd(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
) -> Result<String, aifina_core::ProblemDetails> {
    let mut fresh = ctx.clone();
    fresh.correlation_id = CommandReceiptId::generate();
    tax::command(conn, &fresh, key, payload, idempotency, NOW_MS)
}

fn assert_zero_effects(conn: &Connection, org: &OrgId, doc_id: &str) -> Res {
    assert_eq!(
        count_i64(
            conn,
            &format!(
                "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{doc_id}'"
            ),
            org,
        )?,
        0
    );
    assert_eq!(
        count_i64(
            conn,
            &format!(
                "SELECT count(*) FROM fin_journal_entry WHERE org_id=?1 AND document_id='{doc_id}'"
            ),
            org,
        )?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn draft_preview_invalidation_k8_and_rollback_parity() -> Res {
    let dir = tempfile::tempdir()?;
    let host = open_db(&dir.path().join("preview_k8.db"))?;
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let peer_org = OrgId::generate();
    let peer_tenant = TenantId::generate();
    let actor = ActorId::generate();
    let other_actor = ActorId::generate();

    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    apply_data_plane_migrations(conn)?;
    seed_org(conn, &org, &tenant, &policy_json(true, &[]))?;
    seed_org(conn, &peer_org, &peer_tenant, &policy_json(true, &[]))?;

    let ctx = role_ctx(
        org.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        "*",
        1,
        1,
    );
    let create = json!({
        "directionId": DIR_ALLOWED,
        "document": primary_doc(DOC_STOCK, 10_000, 24_050),
        "renderData": {"sellerTitle": {"number": "PT-801"}, "resources": stock_resources()}
    });
    run_cmd(conn, &ctx, "docs.create_primary", &create, "k8-create-1")?;

    // 1. Read-only preview on saved DRAFT (100.00 + 240.50 = 340.50 RUB) with zero writes.
    let rsbu = tax::query(
        conn,
        &ctx,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_STOCK}),
        NOW_MS,
    )?
    .data;
    let mgmt = tax::query(
        conn,
        &ctx,
        "studio.posting_preview.mgmt",
        &json!({"id": DOC_STOCK}),
        NOW_MS,
    )?
    .data;
    assert_eq!(rsbu["documentStatus"], "DRAFT");
    assert_eq!(rsbu["draftRevision"], 1);
    assert_eq!(rsbu["directionId"], DIR_ALLOWED);
    assert_eq!(
        rsbu["totals"]["gross"],
        json!({"minor": "34050", "currency": "RUB"})
    );
    assert_eq!(rsbu["lines"].as_array().map(Vec::len), Some(2));
    assert_eq!(rsbu["lines"][0]["qtyScaled11"], "100000000000");
    assert_eq!(
        rsbu["lines"][1]["totals"]["gross"],
        json!({"minor": "24050", "currency": "RUB"})
    );
    assert_eq!(
        rsbu["preliminaryMovements"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(rsbu["preliminaryMovements"][0]["qtyMicro"], "1000000");
    assert_eq!(
        rsbu["preliminaryMovements"][0]["amount"],
        json!({"minor": "10000", "currency": "RUB"})
    );
    assert_eq!(
        rsbu["preliminaryMovements"][1]["amount"],
        json!({"minor": "24050", "currency": "RUB"})
    );
    assert_eq!(
        rsbu["items"],
        json!([{"debit_account": "INV", "credit_account": "AP", "amount": {"minor": "34050", "currency": "RUB"}}])
    );
    assert_eq!(mgmt["items"], rsbu["items"]);
    assert_eq!(rsbu["periodLock"], json!({"status": "OPEN", "epoch": 1}));
    assert_eq!(rsbu["postAllowed"], true);
    assert_eq!(rsbu["requirePostingPreview"], true);
    let token_r1 = rsbu["previewToken"]
        .as_str()
        .ok_or("previewToken")?
        .to_owned();
    assert_eq!(token_r1.len(), 64);
    assert_eq!(rsbu["previewToken"], mgmt["previewToken"]);
    assert_zero_effects(conn, &org, DOC_STOCK)?;

    // 2. Foreign org, restricted direction, and non-sensitive context reveal nothing.
    let peer_ctx = role_ctx(
        peer_org.clone(),
        peer_tenant.clone(),
        actor.clone(),
        "chief_accountant",
        "*",
        1,
        1,
    );
    let restricted_ctx = role_ctx(
        org.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        DIR_OTHER,
        1,
        1,
    );
    let mut non_sensitive = ctx.clone();
    non_sensitive.read_sensitive = false;
    for denied in [&peer_ctx, &restricted_ctx, &non_sensitive] {
        let hidden = tax::query(
            conn,
            denied,
            "studio.posting_preview.rsbu",
            &json!({"id": DOC_STOCK}),
            NOW_MS,
        )?
        .data;
        assert_eq!(hidden, json!({"items": []}));
    }

    // 3. Missing or forged previewToken is rejected with 0 effects.
    let base_post = json!({
        "docId": DOC_STOCK,
        "expectedDraftRevision": 1,
        "resources": stock_resources()
    });
    let err_missing = run_cmd(
        conn,
        &ctx,
        "docs.post_primary",
        &base_post,
        "k8-missing-tok",
    )
    .expect_err("missing previewToken must fail");
    assert_eq!(
        (err_missing.status, err_missing.code.as_str()),
        (409, "aifina.ledger.preview_required")
    );

    let mut forged = base_post.clone();
    forged["previewToken"] = json!("0".repeat(64));
    let err_forged = run_cmd(conn, &ctx, "docs.post_primary", &forged, "k8-forged-tok")
        .expect_err("forged previewToken must fail");
    assert_eq!(
        (err_forged.status, err_forged.code.as_str()),
        (409, "aifina.ledger.preview_stale")
    );

    // 4. Another actor cannot reuse the preview token.
    let other_ctx = role_ctx(
        org.clone(),
        tenant.clone(),
        other_actor,
        "chief_accountant",
        "*",
        1,
        1,
    );
    let mut post_r1 = base_post.clone();
    post_r1["previewToken"] = json!(token_r1);
    assert_eq!(
        run_cmd(
            conn,
            &other_ctx,
            "docs.post_primary",
            &post_r1,
            "k8-other-actor"
        )
        .expect_err("different actor must review separately")
        .code,
        "aifina.ledger.preview_stale"
    );

    // 5. Revoke doc.primary.post (403) and restore with bumped policy_epoch (1 -> 3).
    let no_post = role_ctx(
        org.clone(),
        tenant.clone(),
        actor.clone(),
        "external_auditor",
        "*",
        2,
        1,
    );
    assert_eq!(
        run_cmd(conn, &no_post, "docs.post_primary", &post_r1, "k8-no-post")
            .expect_err("missing post permission")
            .status,
        403
    );
    let restored_policy = role_ctx(
        org.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        "*",
        3,
        1,
    );
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &post_r1,
            "k8-stale-policy-epoch"
        )
        .expect_err("restored access requires fresh preview")
        .code,
        "aifina.ledger.preview_stale"
    );
    let staff_bumped = role_ctx(
        org.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        "*",
        1,
        2,
    );
    assert_eq!(
        run_cmd(
            conn,
            &staff_bumped,
            "docs.post_primary",
            &post_r1,
            "k8-stale-staff-epoch"
        )
        .expect_err("staff_epoch change requires fresh preview")
        .code,
        "aifina.ledger.preview_stale"
    );
    assert_zero_effects(conn, &org, DOC_STOCK)?;

    // 6. Close period (SOFT_CLOSED, epoch=2) -> 409 period_locked; reopen (OPEN, epoch=3) -> stale token.
    conn.execute(
        "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=2 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
        [org.as_str()],
    )?;
    let closed_pre = tax::query(
        conn,
        &restored_policy,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_STOCK}),
        NOW_MS,
    )?
    .data;
    assert_eq!(
        closed_pre["periodLock"],
        json!({"status": "SOFT_CLOSED", "epoch": 2})
    );
    assert_eq!(closed_pre["postAllowed"], false);
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &post_r1,
            "k8-closed-period"
        )
        .expect_err("closed period must block posting")
        .code,
        "aifina.ledger.period_locked"
    );
    conn.execute(
        "UPDATE fin_period_lock SET lock_status='OPEN', lock_epoch=3 WHERE org_id=?1 AND book_code='REGISTER' AND period_id='2026-04'",
        [org.as_str()],
    )?;
    let after_reopen = tax::query(
        conn,
        &restored_policy,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_STOCK}),
        NOW_MS,
    )?
    .data;
    let token_reopen = after_reopen["previewToken"]
        .as_str()
        .ok_or("reopen token")?
        .to_owned();
    assert_ne!(token_reopen, token_r1);
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &post_r1,
            "k8-old-period-epoch"
        )
        .expect_err("reopened period invalidates old token")
        .code,
        "aifina.ledger.preview_stale"
    );

    // 7. Changing posting rules invalidates the previous token.
    conn.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        [
            org.as_str(),
            &policy_json(true, &["acc_00000000000000000000000099"]),
        ],
    )?;
    let mut post_reopen = base_post.clone();
    post_reopen["previewToken"] = json!(token_reopen);
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &post_reopen,
            "k8-stale-rules"
        )
        .expect_err("policy rule change invalidates token")
        .code,
        "aifina.ledger.preview_stale"
    );

    // 8. Editing resources or document revision invalidates the previous token.
    let pre_after_rule = tax::query(
        conn,
        &restored_policy,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_STOCK}),
        NOW_MS,
    )?
    .data;
    let token_after_rule = pre_after_rule["previewToken"]
        .as_str()
        .ok_or("rule token")?
        .to_owned();
    let mut post_swapped_res = json!({
        "docId": DOC_STOCK,
        "expectedDraftRevision": 1,
        "resources": swapped_stock_resources(),
        "previewToken": token_after_rule
    });
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &post_swapped_res,
            "k8-swapped-res"
        )
        .expect_err("changed resources invalidate token")
        .code,
        "aifina.ledger.preview_stale"
    );
    let save_r2 = json!({
        "expectedDraftRevision": 1,
        "document": primary_doc(DOC_STOCK, 10_000, 23_550)
    });
    run_cmd(
        conn,
        &restored_policy,
        "docs.save_primary",
        &save_r2,
        "k8-save-r2",
    )?;
    post_swapped_res["resources"] = stock_resources();
    post_swapped_res["expectedDraftRevision"] = json!(2);
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &post_swapped_res,
            "k8-stale-doc-rev"
        )
        .expect_err("document edit invalidates token")
        .code,
        "aifina.ledger.preview_stale"
    );
    assert_zero_effects(conn, &org, DOC_STOCK)?;

    // 9. Fresh review after all changes succeeds; POSTED preview preserves legacy shape.
    let fresh_pre = tax::query(
        conn,
        &restored_policy,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_STOCK}),
        NOW_MS,
    )?
    .data;
    assert_eq!(fresh_pre["draftRevision"], 2);
    assert_eq!(
        fresh_pre["totals"]["gross"],
        json!({"minor": "33550", "currency": "RUB"})
    );
    let fresh_token = fresh_pre["previewToken"]
        .as_str()
        .ok_or("fresh token")?
        .to_owned();
    assert_ne!(fresh_token, token_after_rule);
    let post_ok = json!({
        "docId": DOC_STOCK,
        "expectedDraftRevision": 2,
        "resources": stock_resources(),
        "previewToken": fresh_token
    });
    run_cmd(
        conn,
        &restored_policy,
        "docs.post_primary",
        &post_ok,
        "k8-post-fresh-ok",
    )?;
    assert_eq!(
        count_i64(
            conn,
            &format!(
                "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{DOC_STOCK}'"
            ),
            &org,
        )?,
        2
    );
    let posted_pre = tax::query(
        conn,
        &restored_policy,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_STOCK}),
        NOW_MS,
    )?
    .data;
    assert_eq!(
        posted_pre,
        json!({"items": [{"debit_account": "INV", "credit_account": "AP", "amount": {"minor": "33550", "currency": "RUB"}}]})
    );

    // 10. Rollback parity in the same profile: toggle requirePostingPreview true -> false.
    let rb_resources = json!({
        (LINE_RB_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
        (LINE_RB_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
    });
    let create_rb = json!({
        "directionId": DIR_ALLOWED,
        "document": primary_doc_lines(DOC_ROLLBACK, LINE_RB_1, LINE_RB_2, 10_000, 24_050),
        "renderData": {"sellerTitle": {"number": "PT-802"}, "resources": rb_resources}
    });
    run_cmd(
        conn,
        &restored_policy,
        "docs.create_primary",
        &create_rb,
        "k8-create-rb",
    )?;
    let rb_legacy = json!({
        "docId": DOC_ROLLBACK,
        "expectedDraftRevision": 1,
        "resources": rb_resources
    });
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &rb_legacy,
            "k8-rb-strict-deny"
        )
        .expect_err("strict branch rejects missing token")
        .code,
        "aifina.ledger.preview_required"
    );
    conn.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        [org.as_str(), &policy_json(false, &[])],
    )?;
    let mut rb_stale = rb_legacy.clone();
    rb_stale["previewToken"] = json!("f".repeat(64));
    assert_eq!(
        run_cmd(
            conn,
            &restored_policy,
            "docs.post_primary",
            &rb_stale,
            "k8-rb-stale-still-denied"
        )
        .expect_err("supplied stale token is rejected even in legacy mode")
        .code,
        "aifina.ledger.preview_stale"
    );
    run_cmd(
        conn,
        &restored_policy,
        "docs.post_primary",
        &rb_legacy,
        "k8-rb-compat-ok",
    )?;
    assert_eq!(
        count_i64(
            conn,
            &format!(
                "SELECT count(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id='{DOC_ROLLBACK}'"
            ),
            &org,
        )?,
        2
    );
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn cash_draft_preview_has_no_locks_or_paid_minor_writes() -> Res {
    let dir = tempfile::tempdir()?;
    let host = open_db(&dir.path().join("preview_cash.db"))?;
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = role_ctx(
        org.clone(),
        tenant.clone(),
        ActorId::generate(),
        "chief_accountant",
        "*",
        1,
        1,
    );

    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    apply_data_plane_migrations(conn)?;
    seed_org(conn, &org, &tenant, "{}")?;
    seed_cash_contract(conn, &org)?;

    let cash_resources = json!({
        (LINE_1): {"scopeKind": "CASH_DESK_50", "warehouseId": "csh_00000000000000000000000001", "itemVariantId": "cur_00000000000000000000000009"},
        (LINE_2): {"scopeKind": "CASH_DESK_50", "warehouseId": "csh_00000000000000000000000001", "itemVariantId": "cur_00000000000000000000000009"}
    });
    let create = json!({
        "directionId": DIR_ALLOWED,
        "agreementId": CONTRACT_CASH,
        "document": primary_doc(DOC_CASH, 10_000, 24_050),
        "renderData": {"sellerTitle": {"number": "CSH-1"}, "resources": cash_resources}
    });
    run_cmd(conn, &ctx, "docs.create_primary", &create, "cash-create-1")?;

    let preview = tax::query(
        conn,
        &ctx,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_CASH}),
        NOW_MS,
    )?
    .data;
    assert_eq!(preview["documentStatus"], "DRAFT");
    assert_eq!(preview["postAllowed"], true);
    assert_eq!(
        preview["preliminaryMovements"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        preview["preliminaryMovements"][0]["amount"],
        json!({"minor": "10000", "currency": "RUB"})
    );
    assert_eq!(
        preview["preliminaryMovements"][1]["amount"],
        json!({"minor": "24050", "currency": "RUB"})
    );
    assert_eq!(preview["previewToken"].as_str().map(str::len), Some(64));

    let paid_is_null: i64 = conn.query_row(
        "SELECT count(*) FROM doc_primary_cash WHERE org_id=?1 AND id=?2 AND paid_minor IS NULL",
        [org.as_str(), DOC_CASH],
        |r| r.get(0),
    )?;
    assert_eq!(
        paid_is_null, 1,
        "preview must never update doc_primary_cash.paid_minor"
    );
    assert_zero_effects(conn, &org, DOC_CASH)?;

    // Over-limit cash draft (100_000.01 RUB > 100_000.00 RUB) reports movementError without writes.
    let over_resources = json!({
        (LINE_OVER_1): {"scopeKind": "CASH_DESK_50", "warehouseId": "csh_00000000000000000000000001", "itemVariantId": "cur_00000000000000000000000009"},
        (LINE_OVER_2): {"scopeKind": "CASH_DESK_50", "warehouseId": "csh_00000000000000000000000001", "itemVariantId": "cur_00000000000000000000000009"}
    });
    let create_over = json!({
        "directionId": DIR_ALLOWED,
        "agreementId": CONTRACT_CASH,
        "document": primary_doc_lines(DOC_CASH_OVER, LINE_OVER_1, LINE_OVER_2, 5_000_000, 5_000_001),
        "renderData": {"sellerTitle": {"number": "CSH-2"}, "resources": over_resources}
    });
    run_cmd(
        conn,
        &ctx,
        "docs.create_primary",
        &create_over,
        "cash-create-over",
    )?;
    let over_pre = tax::query(
        conn,
        &ctx,
        "studio.posting_preview.rsbu",
        &json!({"id": DOC_CASH_OVER}),
        NOW_MS,
    )?
    .data;
    assert_eq!(over_pre["postAllowed"], false);
    assert!(over_pre["movementError"].as_str().is_some());
    assert_eq!(over_pre["preliminaryMovements"], json!([]));
    assert_zero_effects(conn, &org, DOC_CASH_OVER)?;

    tx.commit()?;
    Ok(())
}
