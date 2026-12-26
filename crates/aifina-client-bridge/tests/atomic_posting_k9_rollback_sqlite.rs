//! Native SQLite3MC K9/K10/K11 atomic posting, PendingPosts foreign-receipt rejection,
//! resource-map conflict, and pre/post-commit rollback copy carry-over verification.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
include!("support/primary_sqlite.rs");

use aifina_core::{CommandReceiptId, canonicalize_jcs_string};
use aifina_docs::workbench::{Edit, IntentScope, PendingPosts};
use aifina_ports::{CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};

const K_DOC: &str = "doc_00000000000000000000000071";
const K_LINE_1: &str = "lin_00000000000000000000000071";
const K_LINE_2: &str = "lin_00000000000000000000000072";
const K_DIR: &str = "dir_00000000000000000000000006";
const K_WH_1: &str = "whs_00000000000000000000000007";
const K_WH_2: &str = "whs_00000000000000000000000017";
const K_SKU_1: &str = "sku_00000000000000000000000008";
const K_SKU_2: &str = "sku_00000000000000000000000018";
const ACC_STOCK: &str = "acc_01J00000000000000000000041";
const ACC_PAYABLE: &str = "acc_01J00000000000000000000060";
const ACV_STOCK: &str = "acv_01J00000000000000000000041";
const ACV_PAYABLE: &str = "acv_01J00000000000000000000060";

#[derive(Debug, Clone, PartialEq, Eq)]
struct RollbackSnapshot {
    status: String,
    has_number: bool,
    movements: i64,
    move_amount: i64,
    move_qty_micro: i64,
    journal_entries: i64,
    sealed_entries: i64,
    rsbu_debit: i64,
    rsbu_credit: i64,
    post_receipts: i64,
}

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

async fn open_copy(dir: &std::path::Path, org: &OrgId, seal: &str) -> Res<Native> {
    let dir_s = dir.to_string_lossy().into_owned();
    let core = open_local_core(
        dir_s.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.to_owned(),
    )
    .await?;
    Ok(Native {
        org: org.clone(),
        core: Some(core),
        dir: dir_s,
        seal: seal.to_owned(),
    })
}

async fn start_mandatory_native(tag: &str) -> Res<(tempfile::TempDir, Native, IntentScope)> {
    let (root, dir, seal, org, init) = initialize().await?;
    let native = Native {
        org,
        core: Some(init.core),
        dir,
        seal,
    };
    let settings = canonicalize_jcs_string(&json!({
        "primaryPostingPolicy": {
            "mode": "mandatory",
            "mandatoryBooks": ["RSBU", "MGMT"],
            "rules": {
                "stockDebitAccountId": ACC_STOCK,
                "payableCreditAccountId": ACC_PAYABLE
            }
        }
    }))?;
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let ctx = ctx?;
    let tx = host.begin_immediate_write().await?;
    organization(tx.conn()?, &native.org, &ctx.tenant_id)?;
    tx.conn()?.execute(
        "UPDATE core_organization SET settings=?1 WHERE id=?2",
        [settings.as_str(), native.org.as_str()],
    )?;
    tx.conn()?.execute_batch(&seed(&native.org))?;
    tx.conn()?.execute_batch(&format!(
        "INSERT INTO inv_availability_slot VALUES ('{}','STOCK_SKU','{K_WH_2}','{K_SKU_2}',0,0);
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES
         ('{}','RSBU','2026-04','OPEN',1,'fixture',0),
         ('{}','MGMT','2026-04','OPEN',1,'fixture',0);
         INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES
         ('{}','{ACC_STOCK}',1000,'STK','SHARED','active','RUB','2026-01-01'),
         ('{}','{ACC_PAYABLE}',1000,'PAY','SHARED','active_passive','RUB','2026-01-01');
         INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES
         ('{}','{ACV_STOCK}',1000,'{ACC_STOCK}','STK','balance','active',TRUE,'{{\"en\":\"Stock\"}}','/','2026-01-01',1000),
         ('{}','{ACV_PAYABLE}',1000,'{ACC_PAYABLE}','PAY','balance','active_passive',TRUE,'{{\"en\":\"Payable\"}}','/','2026-01-01',1000);",
        native.org, native.org, native.org, native.org, native.org, native.org, native.org
    ))?;
    tx.commit()?;
    let scope = IntentScope::new(
        "desktop-sqlite",
        format!("sqlite-{tag}"),
        native.org.clone(),
        ctx.actor_id.as_str(),
    )?;
    Ok((root, native, scope))
}

fn create_340_call() -> Call {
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
        "k9-atomic-create",
        json!({
            "directionId": K_DIR,
            "document": {
                "header": {
                    "id": K_DOC,
                    "kind": "UPD_503",
                    "economic_date": "2026-04-15",
                    "doc_signed_on": "2026-04-15",
                    "edo_received_on": null,
                    "accepted_on": null,
                    "buyer_accept_code": null,
                    "minor_exponent": 2,
                    "totals": amt(34_050)
                },
                "lines": [line(K_LINE_1, 10_000), line(K_LINE_2, 24_050)],
                "advance_invoices": []
            },
            "renderData": {
                "sellerTitle": {"number": "K9-340"},
                "resources": {
                    (K_LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": K_WH_1, "itemVariantId": K_SKU_1},
                    (K_LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": K_WH_2, "itemVariantId": K_SKU_2}
                }
            }
        }),
    )
}

async fn freeze_post_intent(
    h: &Native,
    scope: &IntentScope,
    cp_path: &std::path::Path,
) -> Res<(DocumentId, String)> {
    let (_, _, reads, ctx) = h.handle().settlement_ports();
    let page = reads
        .execute(
            &ctx?,
            QueryRequest {
                view_key: "docs.workbench.drafts".into(),
                filters: json!({"id": ""}),
                cursor: None,
                limit: 3,
            },
        )
        .await?
        .data;
    let draft = page["items"][0].clone();
    let id = DocumentId::parse(draft["id"].as_str().ok_or("draft id")?)?;
    let mut pending = PendingPosts::new_scoped(scope.clone())?;
    assert!(pending.submit(Edit::capture(draft, None, [0, 0]))?);
    let key = pending.command(&id)?.idempotency_key;
    std::fs::write(cp_path, pending.checkpoint()?)?;
    Ok((id, key))
}

fn foreign_receipt(org: &OrgId) -> CommandReceipt {
    CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({
            "aggregateId": "doc_00000000000000000000000099",
            "orgId": org,
            "revision": 1,
            "requestDigest": "0000000000000000000000000000000000000000000000000000000000000000"
        }),
        idempotency_replayed: false,
    }
}

/// Fenced read-only compatible-reader inspection (`PRAGMA query_only = ON`) covering
/// document header, register movements, sealed journal group, and posting receipt.
async fn read_fenced_snapshot(h: &Native) -> Res<RollbackSnapshot> {
    let tx = h
        .handle()
        .settlement_ports()
        .0
        .begin_immediate_write()
        .await?;
    let conn = tx.conn()?;
    conn.execute_batch("PRAGMA query_only = ON;")?;
    let snap = conn.query_row(
        "SELECT
            (SELECT status FROM doc_header WHERE org_id=?1 AND id=?2),
            (SELECT number IS NOT NULL FROM doc_header WHERE org_id=?1 AND id=?2),
            (SELECT COUNT(*) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2),
            (SELECT COALESCE(SUM(amount_minor),0) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2),
            (SELECT COALESCE(SUM(qty_micro),0) FROM accum_generic_movement WHERE org_id=?1 AND recorder_doc_id=?2),
            (SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND document_id=?2),
            (SELECT COUNT(*) FROM fin_entry_seal s JOIN fin_journal_entry e ON e.org_id=s.org_id AND e.id=s.entry_id WHERE e.org_id=?1 AND e.document_id=?2),
            (SELECT COALESCE(SUM(CASE WHEN l.side='debit' THEN l.amount_minor ELSE 0 END),0)
             FROM fin_journal_line l JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             WHERE e.org_id=?1 AND e.document_id=?2 AND e.book_code='RSBU'),
            (SELECT COALESCE(SUM(CASE WHEN l.side='credit' THEN l.amount_minor ELSE 0 END),0)
             FROM fin_journal_line l JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
             WHERE e.org_id=?1 AND e.document_id=?2 AND e.book_code='RSBU'),
            (SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type='docs.post_primary')",
        [h.org.as_str(), K_DOC],
        |r| {
            Ok(RollbackSnapshot {
                status: r.get(0)?,
                has_number: r.get(1)?,
                movements: r.get(2)?,
                move_amount: r.get(3)?,
                move_qty_micro: r.get(4)?,
                journal_entries: r.get(5)?,
                sealed_entries: r.get(6)?,
                rsbu_debit: r.get(7)?,
                rsbu_credit: r.get(8)?,
                post_receipts: r.get(9)?,
            })
        },
    )?;
    // Verify writes are fenced while query_only = ON.
    assert!(
        conn.execute(
            "UPDATE doc_header SET status='DRAFT' WHERE org_id=?1 AND id=?2",
            [h.org.as_str(), K_DOC]
        )
        .is_err()
    );
    drop(tx);
    Ok(snap)
}

#[tokio::test]
async fn k9_atomic_posting_with_sealed_group_foreign_receipt_and_rollback_carry_over() -> Res {
    let expected_draft = RollbackSnapshot {
        status: "DRAFT".into(),
        has_number: false,
        movements: 0,
        move_amount: 0,
        move_qty_micro: 0,
        journal_entries: 0,
        sealed_entries: 0,
        rsbu_debit: 0,
        rsbu_credit: 0,
        post_receipts: 0,
    };
    let expected_posted = RollbackSnapshot {
        status: "POSTED".into(),
        has_number: true,
        movements: 2,
        move_amount: 34_050,
        move_qty_micro: 2_000_000,
        journal_entries: 2,
        sealed_entries: 2,
        rsbu_debit: 34_050,
        rsbu_credit: 34_050,
        post_receipts: 1,
    };

    // --- Database A: interrupt BEFORE commit, pre-write rollback copy, foreign receipt rejected, retry succeeds ---
    let (root_a, mut db_a, scope_a) = start_mandatory_native("k9-before").await?;
    let cp_a = root_a.path().join("cp_a.jcs");
    db_a.send(create_340_call())
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (id, post_key_a) = freeze_post_intent(&db_a, &scope_a, &cp_a).await?;
    let q_a = PendingPosts::resume_scoped(&scope_a, &std::fs::read_to_string(&cp_a)?)?;
    let cmd_a = q_a.command(&id)?;
    db_a.interrupt(Call {
        key: "docs.post_primary",
        body: cmd_a.payload.clone(),
        idempotency: cmd_a.idempotency_key.clone(),
    })
    .await?;
    drop(q_a);
    db_a.reopen().await?;

    // Save pre-write rollback copy + carry-over target copy before posting.
    db_a.close().await?;
    let pre_dir = root_a.path().join("rollback_pre");
    let pre_seal = root_a.path().join("seal_pre");
    let carry_dir = root_a.path().join("carry_over");
    let carry_seal = root_a.path().join("seal_carry");
    copy_dir_all(std::path::Path::new(&db_a.dir), &pre_dir)?;
    copy_dir_all(std::path::Path::new(&db_a.seal), &pre_seal)?;
    copy_dir_all(std::path::Path::new(&db_a.dir), &carry_dir)?;
    copy_dir_all(std::path::Path::new(&db_a.seal), &carry_seal)?;
    let pre_reader = open_copy(&pre_dir, &db_a.org, &pre_seal.to_string_lossy()).await?;
    assert_eq!(read_fenced_snapshot(&pre_reader).await?, expected_draft);
    drop(pre_reader);

    // Reopen DB A, reject foreign receipt, then retry the same frozen request -> succeeds once.
    db_a = open_copy(std::path::Path::new(&db_a.dir), &db_a.org, &db_a.seal).await?;
    let mut resumed_a = PendingPosts::resume_scoped(&scope_a, &std::fs::read_to_string(&cp_a)?)?;
    assert_eq!(resumed_a.pending().count(), 1);
    assert!(!resumed_a.acknowledge(&id, &foreign_receipt(&db_a.org)));
    let retry_a = resumed_a.command(&id)?;
    assert_eq!(retry_a.idempotency_key, post_key_a);
    let (_, bus_a, _, ctx_a) = db_a.handle().settlement_ports();
    let mut ctx_a = ctx_a?;
    ctx_a.correlation_id =
        CommandReceiptId::parse(post_key_a.strip_prefix("post-").ok_or("post prefix")?)?;
    let ok_a = bus_a.dispatch(&ctx_a, retry_a).await?;
    assert!(!ok_a.idempotency_replayed);
    assert!(resumed_a.acknowledge(&id, &ok_a));
    db_a.reopen().await?;
    assert_eq!(read_fenced_snapshot(&db_a).await?, expected_posted);
    let org_a = db_a.org.clone();
    drop(db_a);

    // --- Database B (separate DB): lose response AFTER commit, foreign receipt rejected, replay idempotent ---
    let (root_b, mut db_b, scope_b) = start_mandatory_native("k9-after").await?;
    let cp_b = root_b.path().join("cp_b.jcs");
    db_b.send(create_340_call())
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (_, post_key_b) = freeze_post_intent(&db_b, &scope_b, &cp_b).await?;
    let q_b = PendingPosts::resume_scoped(&scope_b, &std::fs::read_to_string(&cp_b)?)?;
    let cmd_b = q_b.command(&id)?;
    let (_, bus_b, _, ctx_b) = db_b.handle().settlement_ports();
    let mut ctx_b = ctx_b?;
    ctx_b.correlation_id =
        CommandReceiptId::parse(post_key_b.strip_prefix("post-").ok_or("post prefix")?)?;
    let first_b = bus_b.dispatch(&ctx_b, cmd_b.clone()).await?;
    assert!(!first_b.idempotency_replayed);
    let first_id = first_b.cmd_receipt_id.clone();
    drop((q_b, first_b, bus_b));

    // Reopen DB B without acknowledging -> foreign receipt rejected, replay returns identical receipt.
    db_b.reopen().await?;
    let mut resumed_b = PendingPosts::resume_scoped(&scope_b, &std::fs::read_to_string(&cp_b)?)?;
    assert_eq!(resumed_b.pending().count(), 1);
    assert!(!resumed_b.acknowledge(&id, &foreign_receipt(&db_b.org)));
    let replay_cmd = resumed_b.command(&id)?;
    assert_eq!(replay_cmd.idempotency_key, post_key_b);
    let (_, bus_b2, _, ctx_b2) = db_b.handle().settlement_ports();
    let ctx_b2 = ctx_b2?;
    let replay_b = bus_b2.dispatch(&ctx_b2, replay_cmd).await?;
    assert!(replay_b.idempotency_replayed);
    assert_eq!(replay_b.cmd_receipt_id, first_id);
    assert!(resumed_b.acknowledge(&id, &replay_b));
    assert!(!resumed_b.acknowledge(&id, &replay_b));

    // Resource map conflict on the same key must fail with 409 payload_mismatch without changing state.
    let conflict = bus_b2
        .dispatch(
            &ctx_b2,
            CommandEnvelope {
                command_key: "docs.post_primary".into(),
                idempotency_key: post_key_b.clone(),
                payload: json!({
                    "docId": K_DOC,
                    "expectedDraftRevision": 1,
                    "resources": {
                        (K_LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": K_WH_2, "itemVariantId": K_SKU_2},
                        (K_LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": K_WH_1, "itemVariantId": K_SKU_1}
                    }
                }),
            },
        )
        .await
        .err()
        .ok_or("resource conflict")?;
    assert_eq!(
        (conflict.status, conflict.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Post-write rollback copy: stop new operations, verify journal & movements via fenced compatible reader.
    db_b.close().await?;
    let post_dir = root_b.path().join("rollback_post");
    let post_seal = root_b.path().join("seal_post");
    copy_dir_all(std::path::Path::new(&db_b.dir), &post_dir)?;
    copy_dir_all(std::path::Path::new(&db_b.seal), &post_seal)?;
    let post_reader = open_copy(&post_dir, &db_b.org, &post_seal.to_string_lossy()).await?;
    {
        let (_, _, reads, ctx) = post_reader.handle().settlement_ports();
        let journal = reads
            .execute(
                &ctx?,
                QueryRequest {
                    view_key: "docs.workbench.journal".into(),
                    filters: json!({"id": K_DOC}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await?
            .data;
        assert!(journal["journalEntryId"].as_str().is_some());
    }
    assert_eq!(read_fenced_snapshot(&post_reader).await?, expected_posted);
    drop(post_reader);

    // Carry forward the accepted posting onto the pre-write copy without re-posting DB B.
    let mut carry = open_copy(&carry_dir, &org_a, &carry_seal.to_string_lossy()).await?;
    {
        let (_, bus_co, _, ctx_co) = carry.handle().settlement_ports();
        let mut ctx_co = ctx_co?;
        ctx_co.correlation_id =
            CommandReceiptId::parse(post_key_b.strip_prefix("post-").ok_or("post prefix")?)?;
        let carried = bus_co.dispatch(&ctx_co, cmd_b).await?;
        assert!(!carried.idempotency_replayed);
    }
    carry.reopen().await?;
    assert_eq!(read_fenced_snapshot(&carry).await?, expected_posted);
    drop(carry);
    Ok(())
}
