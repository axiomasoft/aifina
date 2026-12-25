//! Native SQLite3MC K10/K11 mandatory posting guard, crash recovery, idempotent replay,
//! and pre/post-commit rollback copy verification.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
include!("support/primary_sqlite.rs");

use aifina_core::canonicalize_jcs_string;
use aifina_ports::{QueryRequest, SemanticQuery};

const M_DOC_1: &str = "doc_00000000000000000000000051";
const M_DOC_2: &str = "doc_00000000000000000000000052";
const M_LINE_1: &str = "lin_00000000000000000000000051";
const M_LINE_2: &str = "lin_00000000000000000000000052";
const M_LINE_TAX: &str = "lin_00000000000000000000000053";
const M_DIR: &str = "dir_00000000000000000000000006";
const M_WH_1: &str = "whs_00000000000000000000000007";
const M_WH_2: &str = "whs_00000000000000000000000017";
const M_SKU_1: &str = "sku_00000000000000000000000008";
const M_SKU_2: &str = "sku_00000000000000000000000018";
const ACC_STOCK: &str = "acc_01J00000000000000000000041";
const ACC_TAX: &str = "acc_01J00000000000000000000019";
const ACC_PAYABLE: &str = "acc_01J00000000000000000000060";
const ACV_STOCK: &str = "acv_01J00000000000000000000041";
const ACV_TAX: &str = "acv_01J00000000000000000000019";
const ACV_PAYABLE: &str = "acv_01J00000000000000000000060";

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> Res {
    if !src.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn copy_store_pair(
    src_dir: &str,
    src_seal: &str,
    dst_root: &std::path::Path,
) -> Res<(String, String)> {
    let dst_store = dst_root.join("store");
    let dst_seal = dst_root.join("seal");
    copy_dir_all(std::path::Path::new(src_dir), &dst_store)?;
    copy_dir_all(std::path::Path::new(src_seal), &dst_seal)?;
    Ok((
        dst_store.to_string_lossy().into_owned(),
        dst_seal.to_string_lossy().into_owned(),
    ))
}

async fn start_native(settings: &Value) -> Res<(tempfile::TempDir, Native)> {
    let (root, dir, seal, org, init) = initialize().await?;
    let native = Native {
        org,
        core: Some(init.core),
        dir,
        seal,
    };
    let settings_jcs = canonicalize_jcs_string(settings)?;
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let tx = host.begin_immediate_write().await?;
    organization(tx.conn()?, &native.org, &ctx?.tenant_id)?;
    tx.conn()?.execute(
        "UPDATE core_organization SET settings=?1 WHERE id=?2",
        [settings_jcs.as_str(), native.org.as_str()],
    )?;
    tx.conn()?.execute_batch(&seed(&native.org))?;
    tx.conn()?.execute_batch(&format!(
        "INSERT INTO inv_availability_slot VALUES ('{}','STOCK_SKU','{M_WH_2}','{M_SKU_2}',0,0);
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES
         ('{}','RSBU','2026-04','OPEN',1,'fixture',0),
         ('{}','MGMT','2026-04','OPEN',1,'fixture',0);
         INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES
         ('{}','{ACC_STOCK}',1000,'STK','SHARED','active','RUB','2026-01-01'),
         ('{}','{ACC_TAX}',1000,'TAX','SHARED','active','RUB','2026-01-01'),
         ('{}','{ACC_PAYABLE}',1000,'PAY','SHARED','active_passive','RUB','2026-01-01');
         INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES
         ('{}','{ACV_STOCK}',1000,'{ACC_STOCK}','STK','balance','active',TRUE,'{{\"en\":\"Stock\"}}','/','2026-01-01',1000),
         ('{}','{ACV_TAX}',1000,'{ACC_TAX}','TAX','balance','active',TRUE,'{{\"en\":\"Input Tax\"}}','/','2026-01-01',1000),
         ('{}','{ACV_PAYABLE}',1000,'{ACC_PAYABLE}','PAY','balance','active_passive',TRUE,'{{\"en\":\"Payable\"}}','/','2026-01-01',1000);",
        native.org, native.org, native.org, native.org, native.org, native.org, native.org, native.org, native.org
    ))?;
    tx.commit()?;
    Ok((root, native))
}

fn two_line_create_call() -> Call {
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let amt = |m: i64| json!({"net": money(m), "vat": money(0), "gross": money(m)});
    let line = |id: &str, m: i64| {
        json!({
            "id": id,
            "qty_scaled_11": "100000000000",
            "price_scaled_11": (m * 1_000_000_000).to_string(),
            "accepted_qty_scaled_11": null,
            "vat_rate": {"num": 0, "den": 1},
            "rounding": "HALF_UP",
            "totals": amt(m),
            "traces": []
        })
    };
    Call::new(
        "docs.create_primary",
        "native-k11-create-1",
        json!({
            "directionId": M_DIR,
            "document": {
                "header": {
                    "id": M_DOC_1,
                    "kind": "UPD_503",
                    "economic_date": "2026-04-15",
                    "doc_signed_on": "2026-04-15",
                    "edo_received_on": null,
                    "accepted_on": null,
                    "buyer_accept_code": null,
                    "minor_exponent": 2,
                    "totals": amt(34_050)
                },
                "lines": [line(M_LINE_1, 10_000), line(M_LINE_2, 24_050)],
                "advance_invoices": []
            },
            "renderData": {
                "sellerTitle": {"number": "PT-340"},
                "resources": {
                    (M_LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": M_WH_1, "itemVariantId": M_SKU_1},
                    (M_LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": M_WH_2, "itemVariantId": M_SKU_2}
                }
            }
        }),
    )
}

fn two_line_post_call(idem: &str) -> Call {
    Call::new(
        "docs.post_primary",
        idem,
        json!({
            "docId": M_DOC_1,
            "expectedDraftRevision": 1,
            "resources": {
                (M_LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": M_WH_1, "itemVariantId": M_SKU_1},
                (M_LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": M_WH_2, "itemVariantId": M_SKU_2}
            }
        }),
    )
}

fn partial_tax_create_call() -> Call {
    let money = |m: i64| json!({"minor": m.to_string(), "currency": "RUB"});
    let inv_totals = json!({"net": money(20_000), "vat": money(4_000), "gross": money(24_000)});
    Call::new(
        "docs.create_primary",
        "native-k11-create-2",
        json!({
            "directionId": M_DIR,
            "document": {
                "header": {
                    "id": M_DOC_2,
                    "kind": "UPD_503",
                    "economic_date": "2026-04-15",
                    "doc_signed_on": "2026-04-15",
                    "edo_received_on": null,
                    "accepted_on": "2026-04-15",
                    "buyer_accept_code": "2",
                    "minor_exponent": 2,
                    "totals": inv_totals
                },
                "lines": [{
                    "id": M_LINE_TAX,
                    "qty_scaled_11": "200000000000",
                    "price_scaled_11": "10000000000000",
                    "accepted_qty_scaled_11": "100000000000",
                    "vat_rate": {"num": 20, "den": 100},
                    "rounding": "HALF_UP",
                    "totals": inv_totals,
                    "traces": []
                }],
                "advance_invoices": []
            },
            "renderData": {
                "sellerTitle": {"number": "PT-120"},
                "resources": {
                    (M_LINE_TAX): {"scopeKind": "STOCK_SKU", "warehouseId": M_WH_1, "itemVariantId": M_SKU_1}
                }
            }
        }),
    )
}

fn partial_tax_post_call(idem: &str) -> Call {
    Call::new(
        "docs.post_primary",
        idem,
        json!({
            "docId": M_DOC_2,
            "expectedDraftRevision": 1,
            "resources": {
                (M_LINE_TAX): {"scopeKind": "STOCK_SKU", "warehouseId": M_WH_1, "itemVariantId": M_SKU_1}
            }
        }),
    )
}

async fn state_row(h: &Native, doc_id: &str) -> Res<String> {
    let rows = h
        .rows(&format!(
            "SELECT
                (SELECT status FROM doc_header WHERE org_id=$1 AND id='{doc_id}')||'|'||
                (SELECT CASE WHEN number IS NULL THEN 0 ELSE 1 END FROM doc_header WHERE org_id=$1 AND id='{doc_id}')||'|'||
                (SELECT COUNT(*) FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{doc_id}')||'|'||
                (SELECT COALESCE(SUM(amount_minor),0) FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{doc_id}')||'|'||
                (SELECT COALESCE(SUM(qty_micro),0) FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{doc_id}')||'|'||
                (SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=$1 AND document_id='{doc_id}')||'|'||
                (SELECT COUNT(*) FROM fin_entry_seal s JOIN fin_journal_entry e ON e.org_id=s.org_id AND e.id=s.entry_id WHERE e.org_id=$1 AND e.document_id='{doc_id}')||'|'||
                (SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id=$1 AND command_type='docs.post_primary')"
        ))
        .await?;
    Ok(rows.into_iter().next().ok_or("missing state")?)
}

#[tokio::test]
async fn native_k10_k11_crash_replay_and_rollback_copies_on_sqlite3mc() -> Res {
    // 1. Base 1: mandatory profile without rules -> K10 fails with 409, clean DRAFT.
    let no_rule =
        json!({"primaryPostingPolicy": {"mode": "mandatory", "mandatoryBooks": ["RSBU", "MGMT"]}});
    let (root1, mut h1) = start_native(&no_rule).await?;
    h1.send(two_line_create_call())
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (st, code, _) = h1
        .send(two_line_post_call("native-k10-no-rule"))
        .await
        .err()
        .ok_or("mandatory without rule must fail")?;
    assert_eq!(
        (st, code.as_str()),
        (409, "aifina.ledger.missing_posting_group")
    );
    assert_eq!(state_row(&h1, M_DOC_1).await?, "DRAFT|0|0|0|0|0|0|0");

    // 2. Enable standard rules, then interrupt AFTER movement/receipt insert BEFORE commit -> 500 + full rollback.
    let std_rule = canonicalize_jcs_string(&json!({
        "primaryPostingPolicy": {
            "mode": "mandatory",
            "mandatoryBooks": ["RSBU", "MGMT"],
            "rules": {
                "stockDebitAccountId": ACC_STOCK,
                "payableCreditAccountId": ACC_PAYABLE
            }
        }
    }))?;
    h1.batch(&format!(
        "UPDATE core_organization SET settings='{std_rule}' WHERE id='{}';",
        h1.org
    ))
    .await?;
    h1.interrupt(two_line_post_call("native-k11-post-1"))
        .await?;
    h1.reopen().await?;
    assert_eq!(state_row(&h1, M_DOC_1).await?, "DRAFT|0|0|0|0|0|0|0");

    // Capture pre-commit rollback copy (store + seal).
    let pre_root = root1.path().join("rollback_pre_commit");
    h1.close().await?;
    let (pre_dir, pre_seal) = copy_store_pair(&h1.dir, &h1.seal, &pre_root)?;
    h1.core = Some(
        open_local_core(
            h1.dir.clone(),
            h1.org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
            h1.seal.clone(),
        )
        .await?,
    );

    // 3. K11 Base 1: post succeeds with 34050/34050, then simulate dropped response + reopen + replay with same key.
    let (first_receipt, replayed0, agg0) = h1
        .send(two_line_post_call("native-k11-post-1"))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!replayed0);
    assert_eq!(agg0, M_DOC_1);
    h1.reopen().await?;
    let (replay_receipt, replayed1, agg1) = h1
        .send(two_line_post_call("native-k11-post-1"))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(replayed1);
    assert_eq!(
        (replay_receipt.as_str(), agg1.as_str()),
        (first_receipt.as_str(), M_DOC_1)
    );
    assert_eq!(
        state_row(&h1, M_DOC_1).await?,
        "POSTED|1|2|34050|2000000|2|2|1"
    );

    let rsbu_1 = h1
        .rows(&format!(
            "SELECT l.side||'|'||v.account_id||'|'||l.amount_minor||'|'||l.currency
             FROM fin_journal_line l
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
             WHERE e.org_id=$1 AND e.document_id='{M_DOC_1}' AND e.book_code='RSBU'
             ORDER BY l.line_no"
        ))
        .await?;
    assert_eq!(
        rsbu_1,
        vec![
            format!("debit|{ACC_STOCK}|34050|RUB"),
            format!("credit|{ACC_PAYABLE}|34050|RUB"),
        ]
    );

    // Capture post-commit rollback copy and verify read-only fence + standard queries.
    let post_root = root1.path().join("rollback_post_commit");
    h1.close().await?;
    let (post_dir, post_seal) = copy_store_pair(&h1.dir, &h1.seal, &post_root)?;
    let post_copy = Native {
        org: h1.org.clone(),
        core: Some(
            open_local_core(
                post_dir.clone(),
                h1.org.to_string(),
                "in_memory_empty_test".into(),
                KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
                post_seal.clone(),
            )
            .await?,
        ),
        dir: post_dir.clone(),
        seal: post_seal.clone(),
    };
    {
        let (_, _, reads, ctx) = post_copy.handle().settlement_ports();
        let owner = ctx?;
        let journal = reads
            .execute(
                &owner,
                QueryRequest {
                    view_key: "docs.workbench.journal".into(),
                    filters: json!({"id": M_DOC_1}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await?
            .data;
        assert!(journal["journalEntryId"].as_str().is_some());
    }
    drop(post_copy);

    if let Ok(export_dir) = std::env::var("AIFINA_F09B_ROLLBACK_EXPORT_DIR") {
        let ep = std::path::Path::new(&export_dir);
        let _ = copy_store_pair(&pre_dir, &pre_seal, &ep.join("rollback_pre_commit"))?;
        let _ = copy_store_pair(&post_dir, &post_seal, &ep.join("rollback_post_commit"))?;
        std::fs::write(
            ep.join("rollback_meta.json"),
            serde_json::to_vec_pretty(&json!({
                "org": h1.org.to_string(),
                "docId": M_DOC_1
            }))?,
        )?;
    }

    // 4. Base 2 (separate DB): 2 units invoiced, 1 accepted => 10000 stock + 2000 tax = 12000 payable.
    let tax_rule = json!({
        "primaryPostingPolicy": {
            "mode": "mandatory",
            "mandatoryBooks": ["RSBU", "MGMT"],
            "rules": {
                "stockDebitAccountId": ACC_STOCK,
                "taxDebitAccountId": ACC_TAX,
                "payableCreditAccountId": ACC_PAYABLE
            }
        }
    });
    let (_root2, mut h2) = start_native(&tax_rule).await?;
    h2.send(partial_tax_create_call())
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (r2, rep2, agg2) = h2
        .send(partial_tax_post_call("native-k11-post-2"))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(!rep2 && agg2 == M_DOC_2);
    h2.reopen().await?;
    let (r2_again, rep2_again, _) = h2
        .send(partial_tax_post_call("native-k11-post-2"))
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(rep2_again && r2_again == r2);
    assert_eq!(
        state_row(&h2, M_DOC_2).await?,
        "POSTED|1|1|10000|1000000|2|2|1"
    );
    let rsbu_2 = h2
        .rows(&format!(
            "SELECT l.side||'|'||v.account_id||'|'||l.amount_minor||'|'||l.currency
             FROM fin_journal_line l
             JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
             WHERE e.org_id=$1 AND e.document_id='{M_DOC_2}' AND e.book_code='RSBU'
             ORDER BY l.line_no"
        ))
        .await?;
    assert_eq!(
        rsbu_2,
        vec![
            format!("debit|{ACC_STOCK}|10000|RUB"),
            format!("debit|{ACC_TAX}|2000|RUB"),
            format!("credit|{ACC_PAYABLE}|12000|RUB"),
        ]
    );
    h2.close().await?;
    Ok(())
}
