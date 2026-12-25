//! Transactional K5/K9 two-line (340.50 RUB) intent recovery and rollback verification on SQLite3MC.
#![forbid(unsafe_code)]
#[expect(
    unused_macros,
    reason = "Typed receipts and repository reads retain the full error contract"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
include!("support/primary_sqlite.rs");
use aifina_core::CommandReceiptId;
use aifina_docs::workbench::{Edit, IntentScope, PendingPosts};
use aifina_ports::{CommandReceipt, QueryRequest, SemanticQuery};

const K_DOC: &str = "doc_00000000000000000000000051";
const K_LINE_1: &str = "lin_00000000000000000000000051";
const K_LINE_2: &str = "lin_00000000000000000000000052";
const K_DIR: &str = "dir_00000000000000000000000006";
const WH_1: &str = "whs_00000000000000000000000007";
const WH_2: &str = "whs_00000000000000000000000017";
const SKU_1: &str = "sku_00000000000000000000000008";
const SKU_2: &str = "sku_00000000000000000000000018";
const DENIED_DIR: &str = "dir_00000000000000000000000099";
const CREATE_KEY: &str = "intent-create-34050-k5";

#[derive(Debug, PartialEq, Eq)]
struct DbSnapshot {
    doc_state: Vec<(String, i64, i64)>,
    economic_date: String,
    number: String,
    lines: Vec<(i64, String, i64)>,
    resources: Value,
    receipts: Vec<(String, String)>,
    moves: Vec<(String, String, i64)>,
}

fn read_snapshot(conn: &Connection, org: &str) -> Res<DbSnapshot> {
    let doc_state: Vec<(String, i64, i64)> = conn
        .prepare(
            "SELECT status, draft_revision, total_minor FROM doc_header
             WHERE org_id = ?1 AND id = ?2",
        )?
        .query_map([org, K_DOC], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let (economic_date, ext_raw): (String, String) = conn.query_row(
        "SELECT economic_date, CAST(ext AS TEXT) FROM doc_header WHERE org_id = ?1 AND id = ?2",
        [org, K_DOC],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let ext: Value = serde_json::from_str(&ext_raw)?;
    let number = ext
        .pointer("/sellerTitle/number")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let resources = ext["resources"].clone();
    let lines: Vec<(i64, String, i64)> = conn
        .prepare(
            "SELECT line_no, id, gross_minor FROM doc_primary_line
             WHERE org_id = ?1 AND document_id = ?2 ORDER BY line_no",
        )?
        .query_map([org, K_DOC], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let receipts: Vec<(String, String)> = conn
        .prepare(
            "SELECT command_type, idempotency_key FROM local_cmd_receipt
             WHERE org_id = ?1 AND command_type LIKE 'docs.%' ORDER BY command_type",
        )?
        .query_map([org], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let moves: Vec<(String, String, i64)> = conn
        .prepare(
            "SELECT warehouse_id, item_variant_id, amount_minor
             FROM accum_generic_movement
             WHERE org_id = ?1 AND recorder_doc_id = ?2 ORDER BY warehouse_id",
        )?
        .query_map([org, K_DOC], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    Ok(DbSnapshot {
        doc_state,
        economic_date,
        number,
        lines,
        resources,
        receipts,
        moves,
    })
}

async fn capture_snapshot(h: &Native) -> Res<DbSnapshot> {
    let (host, _, _, _) = h.handle().settlement_ports();
    let tx = host.begin_immediate_write().await?;
    let snap = read_snapshot(tx.conn()?, h.org.as_str())?;
    tx.commit()?;
    Ok(snap)
}

fn two_line_resources() -> Value {
    json!({
        (K_LINE_1): {"scopeKind": "STOCK_SKU", "warehouseId": WH_1, "itemVariantId": SKU_1},
        (K_LINE_2): {"scopeKind": "STOCK_SKU", "warehouseId": WH_2, "itemVariantId": SKU_2}
    })
}

fn two_line_create_payload() -> Value {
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
                "totals": amounts(34_050)
            },
            "lines": [line(K_LINE_1, 10_000), line(K_LINE_2, 24_050)],
            "advance_invoices": []
        },
        "renderData": {
            "sellerTitle": {"number": "K5K9-340"},
            "ocr_bbox_json": [
                {"field": K_LINE_1, "lineId": K_LINE_1, "bounds": [10, 10, 90, 30]},
                {"field": K_LINE_2, "lineId": K_LINE_2, "bounds": [10, 40, 90, 60]}
            ],
            "resources": two_line_resources()
        }
    })
}

async fn start_isolated(tag: &str) -> Res<(tempfile::TempDir, Native, IntentScope)> {
    let (root, dir, seal, org, init) = initialize().await?;
    let native = Native {
        org: org.clone(),
        core: Some(init.core),
        dir,
        seal,
    };
    let (host, _, _, ctx) = native.handle().settlement_ports();
    let tx = host.begin_immediate_write().await?;
    organization(tx.conn()?, &native.org, &ctx?.tenant_id)?;
    tx.conn()?.execute_batch(&seed(&native.org))?;
    tx.conn()?.execute_batch(&format!(
        "INSERT INTO inv_availability_slot VALUES ('{}','STOCK_SKU','{WH_2}','{SKU_2}',0,0);",
        native.org
    ))?;
    tx.commit()?;
    let scope = IntentScope::new(
        "desktop-sqlite",
        format!("sqlite-{tag}"),
        org,
        "usr_chief_1",
    )?;
    Ok((root, native, scope))
}

async fn read_draft_page(h: &Native) -> Res<Value> {
    let (_, _, reads, ctx) = h.handle().settlement_ports();
    let page = reads
        .execute(
            &ctx?,
            QueryRequest {
                view_key: "docs.workbench.drafts".into(),
                filters: json!({"id": format!("={K_DOC}")}),
                cursor: None,
                limit: 3,
            },
        )
        .await?
        .data;
    Ok(page["items"][0].clone())
}

async fn freeze_post_intent(
    h: &Native,
    scope: &IntentScope,
    path: &std::path::Path,
) -> Res<(DocumentId, String)> {
    let id = DocumentId::parse(K_DOC)?;
    let mut item = read_draft_page(h).await?;
    assert_eq!(item["id"], K_DOC);
    assert_eq!(item["number"], "K5K9-340");
    assert_eq!(item["revision"], 1);
    assert_eq!(item["resources"], two_line_resources());
    item["resources"] = two_line_resources();
    let mut q = PendingPosts::new_scoped(scope.clone())?;
    assert!(q.submit(Edit::capture(item, Some(1), [0, 4]))?);
    let cp = q.checkpoint()?;
    std::fs::write(path, &cp)?;
    let post_key = q.command(&id)?.idempotency_key;
    Ok((id, post_key))
}

async fn assert_draft_zero_moves(h: &Native) -> Res {
    let snap = capture_snapshot(h).await?;
    assert_eq!(snap.doc_state, [("DRAFT".into(), 1, 34_050)]);
    assert_eq!(snap.economic_date, "2026-04-15");
    assert_eq!(snap.number, "K5K9-340");
    assert_eq!(
        snap.lines,
        [(1, K_LINE_1.into(), 10_000), (2, K_LINE_2.into(), 24_050)]
    );
    assert_eq!(snap.resources, two_line_resources());
    assert_eq!(
        snap.receipts
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>(),
        ["docs.create_primary"]
    );
    assert!(snap.moves.is_empty());
    Ok(())
}

async fn assert_posted_once(h: &Native) -> Res {
    assert_eq!(
        h.rows(&format!(
            "SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='{K_DOC}'"
        ))
        .await?,
        ["POSTED|1|34050"]
    );
    assert_eq!(
        h.rows(&format!(
            "SELECT warehouse_id||'|'||item_variant_id||'|'||amount_minor FROM accum_generic_movement WHERE org_id=$1 AND recorder_doc_id='{K_DOC}' ORDER BY warehouse_id"
        ))
        .await?,
        [format!("{WH_1}|{SKU_1}|10000"), format!("{WH_2}|{SKU_2}|24050")]
    );
    assert_eq!(
        h.rows("SELECT command_type FROM local_cmd_receipt WHERE org_id=$1 AND command_type LIKE 'docs.%' ORDER BY command_type")
            .await?,
        ["docs.create_primary", "docs.post_primary"]
    );
    Ok(())
}

fn foreign_receipt(org: &aifina_core::OrgId) -> CommandReceipt {
    CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({
            "orgId": org,
            "aggregateId": "doc_00000000000000000000000099",
            "revision": 1,
            "requestDigest": "0000000000000000000000000000000000000000000000000000000000000000"
        }),
        idempotency_replayed: false,
    }
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

async fn open_copy(dir: &std::path::Path, org: &aifina_core::OrgId, seal: &str) -> Res<Native> {
    let dir_str = dir.to_string_lossy().into_owned();
    let core = open_local_core(
        dir_str.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.to_owned(),
    )
    .await?;
    Ok(Native {
        org: org.clone(),
        core: Some(core),
        dir: dir_str,
        seal: seal.to_owned(),
    })
}

// Exact SQL from 59a8f6a10b2022e6145418895e97506b6830d5a4:crates/aifina-docs/src/workbench.rs:39-48.
const SQL_59A8F6A1_DRAFTS: &str = "SELECT d.id,d.economic_date,CAST(d.draft_revision AS TEXT) AS revision,CAST(d.ext AS TEXT) AS ext
      FROM doc_header d JOIN doc_primary_header h ON h.org_id=d.org_id AND h.id=d.id
      WHERE d.org_id=?1 AND d.status='DRAFT' AND (?2='*' OR replace(',' || ?2 || ',', ',' || d.direction_id || ',', '') <> ',' || ?2 || ',')
        AND d.id >= ?3 ORDER BY d.id LIMIT 3";

// Exact SQL from 59a8f6a10b2022e6145418895e97506b6830d5a4:crates/aifina-docs/src/workbench.rs:95-99.
const SQL_59A8F6A1_JOURNAL: &str = "SELECT e.id FROM doc_header d JOIN fin_journal_entry e ON e.org_id=d.org_id AND e.document_id=d.id
      JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
      WHERE d.org_id=?1 AND d.id=?2 AND d.status='POSTED' AND ?3='*' AND (NOT e.is_sensitive_entry OR ?4=1)
      ORDER BY e.id LIMIT 1";

// Exact SQL from 59a8f6a10b2022e6145418895e97506b6830d5a4:crates/aifina-docs/src/workbench.rs:109-111.
const SQL_59A8F6A1_DIMENSIONS: &str = "SELECT DISTINCT warehouse_id AS warehouse,item_variant_id AS variant FROM inv_availability_slot
        WHERE org_id=?1 AND scope_kind='STOCK_SKU' AND ?2='*' ORDER BY warehouse_id,item_variant_id LIMIT 50";

async fn verify_prefix_59a8f6a1_reader_fenced(
    copy: &Native,
    expect_posted: bool,
) -> Res<DbSnapshot> {
    // Enforce stop boundary for new operations via SQLite query_only; never toggle OFF
    // before dropping so WAL checkpoint cannot write to the rollback copy.
    let (host, _, _, ctx) = copy.handle().settlement_ports();
    let ctx = ctx?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute_batch("PRAGMA query_only = ON;")?;
    assert!(
        conn.execute(
            "UPDATE doc_header SET draft_revision = 99 WHERE org_id = ?1 AND id = ?2",
            [copy.org.as_str(), K_DOC],
        )
        .is_err(),
        "rollback copy must reject UPDATE under PRAGMA query_only = ON"
    );
    assert!(
        conn.execute(
            "INSERT INTO local_cmd_receipt (org_id, cmd_receipt_id, command_type, idempotency_key, request_hash, status_code, response_json, created_at)
             VALUES (?1, 'cmd_00000000000000000000000099', 'docs.post_primary', 'blocked-key', '00', 200, '{}', 1)",
            [copy.org.as_str()],
        )
        .is_err(),
        "rollback copy must reject INSERT under PRAGMA query_only = ON"
    );

    let read_drafts = |dirs: &str| -> Res<Vec<(String, String, String, String)>> {
        Ok(conn
            .prepare(SQL_59A8F6A1_DRAFTS)?
            .query_map([copy.org.as_str(), dirs, K_DOC], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?)
    };
    let read_dimensions = |dirs: &str| -> Res<Vec<(String, String)>> {
        Ok(conn
            .prepare(SQL_59A8F6A1_DIMENSIONS)?
            .query_map([copy.org.as_str(), dirs], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?)
    };
    let read_journal = |dirs: &str, read_sensitive: i64| -> Res<Vec<String>> {
        Ok(conn
            .prepare(SQL_59A8F6A1_JOURNAL)?
            .query_map(
                rusqlite::params![copy.org.as_str(), K_DOC, dirs, read_sensitive],
                |r| r.get(0),
            )?
            .collect::<Result<_, _>>()?)
    };

    // Direction filter MUST hide drafts and dimensions for unauthorized directions.
    assert!(read_drafts(DENIED_DIR)?.is_empty());
    assert!(read_dimensions(DENIED_DIR)?.is_empty());
    assert!(read_journal(DENIED_DIR, 1)?.is_empty());

    let dims = read_dimensions(ctx.visible_direction_ids.as_str())?;
    assert!(dims.contains(&(WH_1.into(), SKU_1.into())));
    assert!(dims.contains(&(WH_2.into(), SKU_2.into())));

    let draft_rows_star = read_drafts(ctx.visible_direction_ids.as_str())?;
    let draft_rows_dir = read_drafts(K_DIR)?;
    assert_eq!(draft_rows_star, draft_rows_dir);

    let journal_entries = read_journal(
        ctx.visible_direction_ids.as_str(),
        i64::from(ctx.read_sensitive),
    )?;
    // Operational fixture seeds stock movements without a GL contributor hook.
    assert!(journal_entries.is_empty());

    let snap = read_snapshot(conn, copy.org.as_str())?;
    assert_eq!(snap.economic_date, "2026-04-15");
    assert_eq!(snap.number, "K5K9-340");
    assert_eq!(
        snap.lines,
        [(1, K_LINE_1.into(), 10_000), (2, K_LINE_2.into(), 24_050)]
    );
    assert_eq!(snap.resources, two_line_resources());
    if expect_posted {
        assert_eq!(snap.doc_state, [("POSTED".into(), 1, 34_050)]);
        assert!(draft_rows_star.is_empty());
        assert_eq!(
            snap.receipts
                .iter()
                .map(|(t, _)| t.as_str())
                .collect::<Vec<_>>(),
            ["docs.create_primary", "docs.post_primary"]
        );
        assert_eq!(
            snap.moves,
            [
                (WH_1.into(), SKU_1.into(), 10_000),
                (WH_2.into(), SKU_2.into(), 24_050),
            ]
        );
    } else {
        assert_eq!(snap.doc_state, [("DRAFT".into(), 1, 34_050)]);
        assert_eq!(draft_rows_star.len(), 1);
        let (id, date, rev, ext_raw) = &draft_rows_star[0];
        let ext: Value = serde_json::from_str(ext_raw)?;
        assert_eq!(id, K_DOC);
        assert_eq!(date, "2026-04-15");
        assert_eq!(rev, "1");
        assert_eq!(ext.pointer("/sellerTitle/number"), Some(&json!("K5K9-340")));
        assert_eq!(ext["ocr_bbox_json"].as_array().map(Vec::len), Some(2));
        assert_eq!(ext["resources"], two_line_resources());
        assert_eq!(
            snap.receipts
                .iter()
                .map(|(t, _)| t.as_str())
                .collect::<Vec<_>>(),
            ["docs.create_primary"]
        );
        assert!(snap.moves.is_empty());
    }
    Ok(snap)
}

#[tokio::test]
async fn k5_first_save_intent_recovers_after_response_loss_on_sqlite3mc() -> Res {
    let (root, mut h, scope) = start_isolated("k5").await?;
    let id = DocumentId::parse(K_DOC)?;
    let cp_path = root.path().join("k5-checkpoint.jcs");

    // 1. Freeze first-save (docs.create_primary) intent BEFORE sending.
    let mut q = PendingPosts::new_scoped(scope.clone())?;
    assert!(q.submit_create(CREATE_KEY, &two_line_create_payload(), Some(0), [0, 3])?);
    std::fs::write(&cp_path, q.checkpoint()?)?;
    let cmd = q.create_command(&id)?;

    // 2. Send and commit on SQLite3MC via real CommandBus, then simulate dropped response.
    assert_eq!(cmd.command_key, "docs.create_primary");
    let first_rcpt = {
        let (_, bus, _, ctx) = h.handle().settlement_ports();
        bus.dispatch(&ctx?, cmd).await?
    };
    assert!(!first_rcpt.idempotency_replayed);
    assert_eq!(first_rcpt.data["aggregateId"], K_DOC);
    assert_eq!(first_rcpt.data["orgId"], h.org.as_str());
    assert!(first_rcpt.data.get("requestDigest").is_some());
    drop(q);

    // 3. Close and reopen host; deny wrong actor/missing scope/mutated scope inside same org.
    h.reopen().await?;
    let raw = std::fs::read_to_string(&cp_path)?;
    let wrong_actor = IntentScope::new("desktop-sqlite", "sqlite-k5", h.org.clone(), "usr_other")?;
    assert_eq!(
        PendingPosts::resume_scoped(&wrong_actor, &raw)
            .err()
            .ok_or("wrong actor")?
            .status,
        403
    );
    let mut missing_scope: Value = serde_json::from_str(&raw)?;
    missing_scope.as_object_mut().ok_or("cp")?.remove("scope");
    assert_eq!(
        PendingPosts::resume_scoped(&scope, &serde_json::to_string(&missing_scope)?)
            .err()
            .ok_or("missing scope")?
            .status,
        403
    );
    let mut forged_scope_val: Value = serde_json::from_str(&raw)?;
    forged_scope_val["scope"]["actorId"] = json!("usr_other");
    assert_eq!(
        PendingPosts::resume_scoped(&wrong_actor, &serde_json::to_string(&forged_scope_val)?)
            .err()
            .ok_or("forged scope")?
            .status,
        409
    );
    let mut resumed = PendingPosts::resume_scoped(&scope, &raw)?;
    assert_eq!(resumed.pending_creates().count(), 1);
    let replay_cmd = resumed.create_command(&id)?;
    assert_eq!(replay_cmd.idempotency_key, CREATE_KEY);

    // 4. Replay exact frozen command via real CommandBus -> idempotency_replayed == true, same receipt.
    assert_eq!(replay_cmd.command_key, "docs.create_primary");
    let replay_rcpt = {
        let (_, bus, _, ctx) = h.handle().settlement_ports();
        bus.dispatch(&ctx?, replay_cmd).await?
    };
    assert!(replay_rcpt.idempotency_replayed);
    assert_eq!(replay_rcpt.cmd_receipt_id, first_rcpt.cmd_receipt_id);
    assert_eq!(replay_rcpt.data["aggregateId"], K_DOC);

    // F04-06: foreign doc, shortened receipts, and a different operation on the SAME document
    // MUST NOT clear the pending create intent.
    assert!(!resumed.acknowledge_create(&id, &foreign_receipt(&h.org)));
    let shortened_only_id = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({"aggregateId": K_DOC}),
        idempotency_replayed: false,
    };
    let shortened_no_digest = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({"aggregateId": K_DOC, "orgId": h.org}),
        idempotency_replayed: false,
    };
    let same_doc_other_attempt = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: json!({
            "aggregateId": K_DOC,
            "orgId": h.org,
            "requestDigest": "1111111111111111111111111111111111111111111111111111111111111111"
        }),
        idempotency_replayed: false,
    };
    for bad in [
        shortened_only_id,
        shortened_no_digest,
        same_doc_other_attempt,
    ] {
        assert!(!resumed.acknowledge_create(&id, &bad));
    }
    assert_eq!(resumed.pending_creates().count(), 1);

    // Only the real receipt from CommandBus carrying (aggregateId, orgId, requestDigest) confirms.
    assert!(resumed.acknowledge_create(&id, &replay_rcpt));
    assert_eq!(resumed.pending_creates().count(), 0);

    // 5. Find by number and independently verify 1 DRAFT 34050, 2 lines, 2 warehouses, 0 movements.
    let (_, _, reads, ctx) = h.handle().settlement_ports();
    let search = reads
        .execute(
            &ctx?,
            QueryRequest {
                view_key: "docs.workbench.search".into(),
                filters: json!({"id": "K5K9-340"}),
                cursor: None,
                limit: 3,
            },
        )
        .await?
        .data;
    assert_eq!(search["items"], json!([{"id": K_DOC, "label": "K5K9-340"}]));
    drop(reads);
    assert_draft_zero_moves(&h).await?;
    h.close().await?;
    Ok(())
}

#[tokio::test]
async fn k9_separate_databases_before_commit_after_commit_and_rollback_copies() -> Res {
    // --- Database A: interrupt BEFORE post commit ---
    let (root_a, mut db_a, scope_a) = start_isolated("k9-before").await?;
    let cp_a = root_a.path().join("k9-before.jcs");
    db_a.send(Call::new(
        "docs.create_primary",
        CREATE_KEY,
        two_line_create_payload(),
    ))
    .await
    .map_err(|e| format!("{e:?}"))?;
    let (id, post_key_a) = freeze_post_intent(&db_a, &scope_a, &cp_a).await?;
    let q_a = PendingPosts::resume_scoped(&scope_a, &std::fs::read_to_string(&cp_a)?)?;
    let post_cmd_a = q_a.command(&id)?;
    db_a.interrupt(Call {
        key: "docs.post_primary",
        body: post_cmd_a.payload.clone(),
        idempotency: post_cmd_a.idempotency_key.clone(),
    })
    .await?;
    drop(q_a);
    db_a.reopen().await?;
    assert_draft_zero_moves(&db_a).await?;

    // Copy database AND its external authority seal BEFORE write for rollback proof
    // (stop boundary query_only=ON + pre-fix 59a8f6a1 SQL).
    let pre_write_snapshot = capture_snapshot(&db_a).await?;
    db_a.close().await?;
    let pre_write_copy = root_a.path().join("rollback-before-write");
    let pre_write_seal = root_a.path().join("seal-before-write");
    copy_dir_all(std::path::Path::new(&db_a.dir), &pre_write_copy)?;
    copy_dir_all(std::path::Path::new(&db_a.seal), &pre_write_seal)?;
    let carry_over_dir = root_a.path().join("carry-over-target");
    let carry_over_seal = root_a.path().join("seal-carry-over");
    copy_dir_all(std::path::Path::new(&db_a.dir), &carry_over_dir)?;
    copy_dir_all(std::path::Path::new(&db_a.seal), &carry_over_seal)?;
    let pre_write_seal_str = pre_write_seal.to_string_lossy().into_owned();
    let carry_over_seal_str = carry_over_seal.to_string_lossy().into_owned();
    let reader_before = open_copy(&pre_write_copy, &db_a.org, &pre_write_seal_str)
        .await
        .map_err(|e| format!("open reader_before: {e:?}"))?;
    let before_reader_snapshot = verify_prefix_59a8f6a1_reader_fenced(&reader_before, false)
        .await
        .map_err(|e| format!("verify reader_before: {e:?}"))?;
    assert_eq!(before_reader_snapshot, pre_write_snapshot);
    // Drop read-only handle without toggling query_only OFF.
    drop(reader_before);
    db_a = open_copy(std::path::Path::new(&db_a.dir), &db_a.org, &db_a.seal)
        .await
        .map_err(|e| format!("reopen db_a: {e:?}"))?;

    // Pending doc stays visible; foreign receipt cannot clear it; retry same frozen request succeeds once.
    let mut resumed_a = PendingPosts::resume_scoped(&scope_a, &std::fs::read_to_string(&cp_a)?)?;
    assert_eq!(resumed_a.pending().count(), 1);
    assert!(!resumed_a.acknowledge(&id, &foreign_receipt(&db_a.org)));
    let retry_cmd_a = resumed_a.command(&id)?;
    assert_eq!(retry_cmd_a.idempotency_key, post_key_a);
    let (_, bus_a, _, ctx_a) = db_a.handle().settlement_ports();
    let mut ctx_a = ctx_a?;
    ctx_a.correlation_id =
        CommandReceiptId::parse(post_key_a.strip_prefix("post-").ok_or("post prefix")?)?;
    let ok_a = bus_a.dispatch(&ctx_a, retry_cmd_a).await?;
    assert!(!ok_a.idempotency_replayed);
    assert!(resumed_a.acknowledge(&id, &ok_a));
    assert_posted_once(&db_a).await?;
    db_a.close().await?;

    // --- Database B (independent DB): commit post, lose response AFTER commit ---
    let (root_b, mut db_b, scope_b) = start_isolated("k9-after").await?;
    let cp_b = root_b.path().join("k9-after.jcs");
    db_b.send(Call::new(
        "docs.create_primary",
        CREATE_KEY,
        two_line_create_payload(),
    ))
    .await
    .map_err(|e| format!("{e:?}"))?;
    let (_, post_key_b) = freeze_post_intent(&db_b, &scope_b, &cp_b).await?;
    let q_b = PendingPosts::resume_scoped(&scope_b, &std::fs::read_to_string(&cp_b)?)?;
    let post_cmd_b = q_b.command(&id)?;
    let (_, bus_b, _, ctx_b) = db_b.handle().settlement_ports();
    let mut ctx_b = ctx_b?;
    ctx_b.correlation_id =
        CommandReceiptId::parse(post_key_b.strip_prefix("post-").ok_or("post prefix")?)?;
    let committed = bus_b.dispatch(&ctx_b, post_cmd_b).await?;
    assert!(!committed.idempotency_replayed);
    drop((q_b, committed, bus_b));

    // Close & reopen DB B before acknowledging -> pending still visible until reconciled.
    db_b.reopen().await?;
    let mut resumed_b = PendingPosts::resume_scoped(&scope_b, &std::fs::read_to_string(&cp_b)?)?;
    assert_eq!(resumed_b.pending().count(), 1);
    assert!(!resumed_b.acknowledge(&id, &foreign_receipt(&db_b.org)));
    let replay_cmd_b = resumed_b.command(&id)?;
    assert_eq!(replay_cmd_b.idempotency_key, post_key_b);
    let (_, bus_b2, _, ctx_b2) = db_b.handle().settlement_ports();
    let replay = bus_b2.dispatch(&ctx_b2?, replay_cmd_b).await?;
    assert!(replay.idempotency_replayed);
    assert!(resumed_b.acknowledge(&id, &replay));
    assert!(!resumed_b.acknowledge(&id, &replay));
    assert_posted_once(&db_b).await?;

    // Copy database AFTER write for rollback proof (query_only=ON fence + pre-fix 59a8f6a1 SQL confirms accepted 34050).
    let post_write_snapshot = capture_snapshot(&db_b).await?;
    let post_cmd_b =
        PendingPosts::resume_scoped(&scope_b, &std::fs::read_to_string(&cp_b)?)?.command(&id)?;
    db_b.close().await?;
    let post_write_copy = root_b.path().join("rollback-after-write");
    let post_write_seal = root_b.path().join("seal-after-write");
    copy_dir_all(std::path::Path::new(&db_b.dir), &post_write_copy)?;
    copy_dir_all(std::path::Path::new(&db_b.seal), &post_write_seal)?;
    let post_write_seal_str = post_write_seal.to_string_lossy().into_owned();
    let reader_after = open_copy(&post_write_copy, &db_b.org, &post_write_seal_str)
        .await
        .map_err(|e| format!("open reader_after: {e:?}"))?;
    let after_reader_snapshot = verify_prefix_59a8f6a1_reader_fenced(&reader_after, true)
        .await
        .map_err(|e| format!("verify reader_after: {e:?}"))?;
    assert_eq!(after_reader_snapshot, post_write_snapshot);
    // Drop read-only handle without toggling query_only OFF.
    drop(reader_after);

    // Switch back to pre-write DB copy and carry forward the accepted POSTED change before serving reads.
    let reader_target_before = open_copy(&carry_over_dir, &db_a.org, &carry_over_seal_str)
        .await
        .map_err(|e| format!("open reader_target_before: {e:?}"))?;
    let initial_target = verify_prefix_59a8f6a1_reader_fenced(&reader_target_before, false)
        .await
        .map_err(|e| format!("verify reader_target_before: {e:?}"))?;
    assert_eq!(initial_target, pre_write_snapshot);
    drop(reader_target_before);

    let mut carry_over = open_copy(&carry_over_dir, &db_a.org, &carry_over_seal_str)
        .await
        .map_err(|e| format!("open carry_over: {e:?}"))?;
    {
        let (_, bus_co, _, ctx_co) = carry_over.handle().settlement_ports();
        let mut ctx_co = ctx_co?;
        ctx_co.correlation_id =
            CommandReceiptId::parse(post_key_b.strip_prefix("post-").ok_or("post prefix")?)?;
        let carried = bus_co
            .dispatch(&ctx_co, post_cmd_b)
            .await
            .map_err(|e| format!("dispatch carry_over: {e:?}"))?;
        assert!(!carried.idempotency_replayed);
    }
    carry_over
        .reopen()
        .await
        .map_err(|e| format!("reopen carry_over: {e:?}"))?;
    let carried_snapshot = verify_prefix_59a8f6a1_reader_fenced(&carry_over, true)
        .await
        .map_err(|e| format!("verify carry_over: {e:?}"))?;
    assert_eq!(carried_snapshot.doc_state, post_write_snapshot.doc_state);
    assert_eq!(
        carried_snapshot.economic_date,
        post_write_snapshot.economic_date
    );
    assert_eq!(carried_snapshot.number, post_write_snapshot.number);
    assert_eq!(carried_snapshot.lines, post_write_snapshot.lines);
    assert_eq!(carried_snapshot.resources, post_write_snapshot.resources);
    assert_eq!(carried_snapshot.moves, post_write_snapshot.moves);
    assert_eq!(
        carried_snapshot
            .receipts
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>(),
        ["docs.create_primary", "docs.post_primary"]
    );
    assert_eq!(carried_snapshot.receipts[1].1, post_key_b);
    drop(carry_over);
    Ok(())
}

#[tokio::test]
async fn reader_59a8f6a1_enforces_direction_and_sensitive_journal_filters() -> Res {
    use aifina_testkit::journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    };
    let (_root, h, _scope) = start_isolated("59a8f6a1-journal-access").await?;
    let id = DocumentId::parse(K_DOC)?;
    h.send(Call::new(
        "docs.create_primary",
        CREATE_KEY,
        two_line_create_payload(),
    ))
    .await
    .map_err(|e| format!("{e:?}"))?;
    let item = read_draft_page(&h).await?;
    let post_key = item["idempotencyKey"]
        .as_str()
        .ok_or("post key")?
        .to_owned();
    let post_cmd = aifina_ports::CommandEnvelope {
        command_key: "docs.post_primary".into(),
        idempotency_key: post_key.clone(),
        payload: json!({"docId": K_DOC, "expectedDraftRevision": 1, "resources": two_line_resources()}),
    };
    let entry_id = "jrn_00000000000000000000000051";
    {
        let (host, bus, _, ctx) = h.handle().settlement_ports();
        let mut ctx = ctx?;
        ctx.correlation_id =
            CommandReceiptId::parse(post_key.strip_prefix("post-").ok_or("post prefix")?)?;
        bus.dispatch(&ctx, post_cmd).await?;
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch(&cash_and_receivable_accounts(h.org.as_str(), "RUB"))?;
        let mut fx = JournalFixture::new(
            h.org.as_str(),
            "usr_chief_1",
            entry_id,
            "2026-04-15",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        fx.document = Some(id);
        fx.amount = 34_050;
        fx.sensitive = true;
        conn.execute_batch(&fx.sql()?.complete())?;
        tx.commit()?;
    }

    let (host, _, reads, ctx) = h.handle().settlement_ports();
    let base_ctx = ctx?;
    let req = QueryRequest {
        view_key: "docs.workbench.journal".into(),
        filters: json!({"id": K_DOC}),
        cursor: None,
        limit: 1,
    };

    // Live SemanticQuery parity with 59a8f6a1 SQL access gates.
    let mut denied_dir_ctx = base_ctx.clone();
    denied_dir_ctx.visible_direction_ids = DENIED_DIR.into();
    denied_dir_ctx.read_sensitive = true;
    assert_eq!(
        reads.execute(&denied_dir_ctx, req.clone()).await?.data,
        json!({"journalEntryId": null})
    );
    let mut non_sensitive_ctx = base_ctx.clone();
    non_sensitive_ctx.read_sensitive = false;
    assert_eq!(
        reads.execute(&non_sensitive_ctx, req.clone()).await?.data,
        json!({"journalEntryId": null})
    );
    let mut allowed_ctx = base_ctx.clone();
    allowed_ctx.read_sensitive = true;
    assert_eq!(
        reads.execute(&allowed_ctx, req).await?.data,
        json!({"journalEntryId": entry_id})
    );

    // Exact 59a8f6a1 SQL under PRAGMA query_only = ON enforces identical gates.
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute_batch("PRAGMA query_only = ON;")?;
    let query = |dirs: &str, sensitive: i64| -> Res<Vec<String>> {
        Ok(conn
            .prepare(SQL_59A8F6A1_JOURNAL)?
            .query_map(
                rusqlite::params![h.org.as_str(), K_DOC, dirs, sensitive],
                |r| r.get(0),
            )?
            .collect::<Result<_, _>>()?)
    };
    assert!(query(DENIED_DIR, 1)?.is_empty());
    assert!(query("*", 0)?.is_empty());
    assert_eq!(query("*", 1)?, [entry_id]);
    Ok(())
}
