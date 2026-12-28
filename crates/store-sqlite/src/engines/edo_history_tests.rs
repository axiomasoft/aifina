//! Real file-backed SQLite integration tests for B63b operator event history reconstruction,
//! monotonic state progression (late replay never overwrites rejection/annulment),
//! ambiguous-order conflict refusal, restart readback, and access revocation (Z149, Z153, Z154).
use super::*;
use crate::adapters::tax::transaction::Transaction;
use crate::engines::edo_commands::{self, Change, Envelope};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, OrgId, PrefixedUlid, SessionId, TenantCtx,
    TenantId,
};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use std::time::Instant;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn make_ctx(org: OrgId, tenant: TenantId, epoch: u64, dirs: &str) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: tenant,
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "chief_accountant".into(),
        staff_epoch: 1,
        policy_epoch: epoch,
        visible_direction_ids: dirs.into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn init_file_db(path: &std::path::Path, ctx: &TenantCtx, doc_id: &DocumentId) -> Res<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    let rub_id = PrefixedUlid::generate("cur")?.to_string();
    conn.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
         VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        [rub_id],
    )?;
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [ctx.org_id.as_str(), ctx.tenant_id.as_str()],
    )?;
    conn.execute(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) \
         VALUES(?1,?2,1000,'UPD_503',1000,'2026-12-01','DRAFT','RUB',125000,0,'NATIVE','{}',1)",
        [doc_id.as_str(), ctx.org_id.as_str()],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,'UPD_503','2026-12-01','2026-12-01','RUB',2,125000,0,125000)",
        [ctx.org_id.as_str(), doc_id.as_str()],
    )?;
    Ok(conn)
}

fn event_json_at(
    doc_id: &DocumentId,
    message_id: &str,
    entity_id: &str,
    state: &str,
    refs: &[&str],
    occurred_at: &str,
) -> Res<Envelope> {
    Ok(serde_json::from_value(json!({
        "documentId": doc_id,
        "participant": "2BM-supplier",
        "messageId": message_id,
        "entityId": entity_id,
        "state": state,
        "custodyRefs": refs,
        "occurredAt": occurred_at,
    }))?)
}

fn event_json(
    doc_id: &DocumentId,
    message_id: &str,
    entity_id: &str,
    state: &str,
    refs: &[&str],
) -> Res<Envelope> {
    event_json_at(
        doc_id,
        message_id,
        entity_id,
        state,
        refs,
        "2026-12-01T10:00:00Z",
    )
}

fn count_rows(conn: &Connection, table: &str, org_id: &str) -> Res<i64> {
    let sql = format!("SELECT count(*) FROM {table} WHERE org_id=?1");
    Ok(conn.query_row(&sql, [org_id], |r| r.get(0))?)
}

async fn apply_batch(
    conn: &mut Connection,
    ctx: &TenantCtx,
    key: &str,
    events: Vec<Envelope>,
) -> Result<(), ProblemDetails> {
    let mut caller = ctx.clone();
    caller.correlation_id = CommandReceiptId::generate();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(edo_commands::invalid)?;
    {
        let mut db = Transaction(&tx);
        edo_commands::enqueue(
            &mut db,
            &caller,
            edo_commands::SYNC,
            &json!({"operatorCode": "DIADOC", "boxId": "box-a"}),
            key,
        )
        .await?;
        edo_commands::transition(
            &mut db,
            &caller,
            key,
            Change::Finish {
                expected: None,
                next: None,
                events,
                more: false,
            },
        )
        .await?;
    }
    tx.commit().map_err(edo_commands::invalid)?;
    Ok(())
}

#[tokio::test]
async fn z149_z153_z154_history_monotonic_replay_ambiguous_conflict_and_restart() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("edo_history.sqlite");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx_p7 = make_ctx(org.clone(), tenant.clone(), 7, "*");
    let doc_id = DocumentId::generate();
    let mut conn = init_file_db(&db_path, &ctx_p7, &doc_id)?;

    // Z149: original received, repeated identically, then distinct operator event; zero ledger writes.
    let raw_ref = "vault://sha256/01";
    let accept_ref = "vault://sha256/02";
    apply_batch(
        &mut conn,
        &ctx_p7,
        "z149-sync-1",
        vec![
            event_json_at(
                &doc_id,
                "msg-1",
                "title-1",
                "IN_RECEIVED_RAW",
                &[raw_ref],
                "2026-12-01T10:00:00Z",
            )?,
            event_json_at(
                &doc_id,
                "msg-1",
                "title-1",
                "IN_RECEIVED_RAW",
                &[raw_ref],
                "2026-12-01T10:01:00Z",
            )?,
            event_json_at(
                &doc_id,
                "msg-1",
                "accept-1",
                "OPERATOR_ACCEPTED",
                &[accept_ref],
                "2026-12-01T10:02:00Z",
            )?,
        ],
    )
    .await?;
    assert_eq!(count_rows(&conn, "doc_edo_envelope", org.as_str())?, 2);
    assert_eq!(count_rows(&conn, "fin_journal_entry", org.as_str())?, 0);

    // Z153: final rejection saved separately from operator acceptance on same document.
    let reject_ref = "vault://sha256/03";
    apply_batch(
        &mut conn,
        &ctx_p7,
        "z153-sync-2",
        vec![
            event_json_at(
                &doc_id,
                "msg-1",
                "accept-1",
                "OPERATOR_ACCEPTED",
                &[accept_ref],
                "2026-12-01T10:02:00Z",
            )?,
            event_json_at(
                &doc_id,
                "msg-1",
                "reject-1",
                "FINAL_REJECTED",
                &[reject_ref],
                "2026-12-01T10:03:00Z",
            )?,
        ],
    )
    .await?;
    assert_eq!(count_rows(&conn, "doc_edo_envelope", org.as_str())?, 3);
    assert_eq!(count_rows(&conn, "fin_journal_entry", org.as_str())?, 0);

    // Z154: delivery confirmation -> discrepancy -> annulment on entity "title-1",
    // then late replay of DELIVERY_CONFIRMED & IN_RECEIVED_RAW MUST NOT revert status!
    let disc_ref = "vault://sha256/04";
    let annul_ref = "vault://sha256/05";
    apply_batch(
        &mut conn,
        &ctx_p7,
        "z154-progress",
        vec![
            event_json_at(
                &doc_id,
                "msg-1",
                "title-1",
                "DELIVERY_CONFIRMED",
                &[raw_ref],
                "2026-12-01T10:04:00Z",
            )?,
            event_json_at(
                &doc_id,
                "msg-1",
                "title-1",
                "DISCREPANCY",
                &[disc_ref],
                "2026-12-01T10:05:00Z",
            )?,
            event_json_at(
                &doc_id,
                "msg-1",
                "title-1",
                "ANNULLED",
                &[annul_ref],
                "2026-12-01T10:06:00Z",
            )?,
            // Late out-of-order replays of earlier states:
            event_json_at(
                &doc_id,
                "msg-1",
                "title-1",
                "DELIVERY_CONFIRMED",
                &[raw_ref],
                "2026-12-01T10:07:00Z",
            )?,
            event_json_at(
                &doc_id,
                "msg-1",
                "title-1",
                "IN_RECEIVED_RAW",
                &[raw_ref],
                "2026-12-01T10:08:00Z",
            )?,
        ],
    )
    .await?;
    let state_after_replay: String = conn.query_row(
        "SELECT a.edo_state FROM doc_edo_envelope e JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id WHERE e.org_id=?1 AND e.entity_id='title-1'",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(state_after_replay, "ANNULLED");

    // Equal-rank conflicting outcome on the SAME entity MUST fail closed with 409 ambiguous_order!
    let err = apply_batch(
        &mut conn,
        &ctx_p7,
        "z154-conflict",
        vec![event_json(
            &doc_id,
            "msg-1",
            "title-1",
            "FINAL_REJECTED",
            &[reject_ref],
        )?],
    )
    .await
    .expect_err("equal-rank conflict must stop");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.edo.ambiguous_order");
    // Unknown state MUST also fail closed with 409 ambiguous_order.
    let unknown_err = apply_batch(
        &mut conn,
        &ctx_p7,
        "z154-unknown",
        vec![event_json(
            &doc_id,
            "msg-1",
            "title-1",
            "MYSTERY_STATE",
            &[raw_ref],
        )?],
    )
    .await
    .expect_err("unknown state must stop");
    assert_eq!(unknown_err.status, 409);
    assert_eq!(unknown_err.code, "aifina.edo.ambiguous_order");
    // Conflicted batches rolled back completely (no extra delivery rows committed).
    let deliveries_before = count_rows(&conn, "doc_edo_delivery", org.as_str())?;
    assert_eq!(deliveries_before, 3);
    assert_eq!(count_rows(&conn, "fin_journal_entry", org.as_str())?, 0);

    // Close and re-open SQLite file to verify durable history reconstruction after restart!
    drop(conn);
    let started = Instant::now();
    let conn2 = Connection::open(&db_path)?;
    conn2.execute_batch("PRAGMA foreign_keys=ON;")?;
    let page = {
        let mut db = Transaction(&conn2);
        reconstruct(&mut db, &ctx_p7, &json!({"documentId": doc_id})).await?
    };
    let recovery_secs = started.elapsed().as_secs_f64();
    eprintln!("B63B_RECOVERY_SECS={recovery_secs:.6}");
    let view: Value = page.data;
    assert_eq!(view["documentId"], doc_id.as_str());
    assert_eq!(view["recipient"], "2BM-supplier");
    // Across the document chain, title-1=ANNULLED and reject-1=FINAL_REJECTED (both rank 3) -> ambiguous!
    assert_eq!(view["requiresReconciliation"], true);
    assert!(view["effectiveState"].is_null());
    assert_eq!(view["ledgerEffectsFromNotifications"], 0);
    assert_eq!(view["postingRequiresSeparateCommand"], true);
    let receipts = view["receipts"].as_array().ok_or("receipts array")?;
    assert_eq!(receipts.len(), 3);
    let accept_rec = receipts
        .iter()
        .find(|r| r["entityId"] == "accept-1")
        .ok_or("accept-1")?;
    assert_eq!(accept_rec["state"], "OPERATOR_ACCEPTED");
    assert_eq!(accept_rec["kind"], "accepted");
    assert_eq!(accept_rec["occurredAt"], "2026-12-01T10:02:00Z");
    let reject_rec = receipts
        .iter()
        .find(|r| r["entityId"] == "reject-1")
        .ok_or("reject-1")?;
    assert_eq!(reject_rec["state"], "FINAL_REJECTED");
    assert_eq!(reject_rec["kind"], "rejected");
    assert_eq!(reject_rec["occurredAt"], "2026-12-01T10:03:00Z");
    let title_rec = receipts
        .iter()
        .find(|r| r["entityId"] == "title-1")
        .ok_or("title-1")?;
    assert_eq!(title_rec["state"], "ANNULLED");
    assert_eq!(title_rec["kind"], "annulled");
    assert_eq!(title_rec["occurredAt"], "2026-12-01T10:08:00Z");
    let title_hist = title_rec["eventHistory"]
        .as_array()
        .ok_or("title eventHistory")?;
    assert_eq!(title_hist.len(), 7);
    assert_eq!(title_hist[0]["occurredAt"], "2026-12-01T10:00:00Z");
    assert_eq!(title_hist[6]["occurredAt"], "2026-12-01T10:08:00Z");
    assert!(
        view["titles"]
            .as_array()
            .ok_or("titles")?
            .iter()
            .all(|t| t["occurredAt"].as_str().is_some())
    );

    // Verify all 3 custody refs preserved on title-1 (raw + disc + annul).
    let title_refs = title_rec["custodyRefs"].as_array().ok_or("title refs")?;
    assert_eq!(title_refs.len(), 3);

    // Revoked / narrowed direction scope MUST withhold all titles and receipts (403).
    let ctx_narrow = make_ctx(org.clone(), tenant.clone(), 8, "dir_other");
    let denied = {
        let mut db = Transaction(&conn2);
        reconstruct(&mut db, &ctx_narrow, &json!({"documentId": doc_id}))
            .await
            .expect_err("narrowed scope denied")
    };
    assert_eq!(denied.status, 403);
    assert_eq!(denied.code, "aifina.authz.access_denied");

    // Clean foreign-org read sees zero rows (no leakage).
    let ctx_other_org = make_ctx(OrgId::generate(), tenant, 7, "*");
    let other_err = {
        let mut db = Transaction(&conn2);
        reconstruct(&mut db, &ctx_other_org, &json!({"documentId": doc_id}))
            .await
            .expect_err("unknown org rejected")
    };
    assert_eq!(other_err.status, 403);

    assert_eq!(count_rows(&conn2, "doc_edo_delivery", org.as_str())?, 3);
    assert_eq!(count_rows(&conn2, "fin_journal_entry", org.as_str())?, 0);
    Ok(())
}

#[tokio::test]
async fn unknown_state_is_not_cleared_by_higher_rank_row() -> Res {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("edo_unknown_sticky.sqlite");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let ctx = make_ctx(org.clone(), tenant, 7, "*");
    let doc_id = DocumentId::generate();
    let conn = init_file_db(&db_path, &ctx, &doc_id)?;

    // Deterministic 30-char envelope IDs so the unknown row is scanned BEFORE the higher-rank ANNULLED row.
    let env_unknown = "doc_01J00000000000000000000001";
    let env_annulled = "doc_01J00000000000000000000002";
    conn.execute(
        "INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id) \
         VALUES(?1,?2,'DIADOC','box-a',?3,'2BM-supplier','msg-u','ent-u')",
        [org.as_str(), env_unknown, doc_id.as_str()],
    )?;
    conn.execute(
        "INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) \
         VALUES(?1,?2,'LEGACY_UNKNOWN_CODE','[\"vault://sha256/aa\"]')",
        [org.as_str(), env_unknown],
    )?;
    conn.execute(
        "INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id) \
         VALUES(?1,?2,'DIADOC','box-a',?3,'2BM-supplier','msg-u','ent-a')",
        [org.as_str(), env_annulled, doc_id.as_str()],
    )?;
    conn.execute(
        "INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) \
         VALUES(?1,?2,'ANNULLED','[\"vault://sha256/bb\"]')",
        [org.as_str(), env_annulled],
    )?;

    let page = {
        let mut db = Transaction(&conn);
        reconstruct(&mut db, &ctx, &json!({"documentId": doc_id})).await?
    };
    assert_eq!(page.data["requiresReconciliation"], true);
    assert!(page.data["effectiveState"].is_null());
    let receipts = page.data["receipts"].as_array().ok_or("receipts")?;
    assert_eq!(receipts.len(), 2);
    assert!(
        receipts
            .iter()
            .any(|r| r["state"] == "LEGACY_UNKNOWN_CODE" && r["kind"] == "unknown")
    );
    assert!(
        receipts
            .iter()
            .any(|r| r["state"] == "ANNULLED" && r["kind"] == "annulled")
    );
    Ok(())
}

#[tokio::test]
async fn z149_scan_original_print_separate_posting_and_resync() -> Res {
    use crate::engines::ocr::{self, Facts};
    use aifina_core::PartyId;

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("z149_full.sqlite");
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let ctx = make_ctx(org.clone(), tenant, 7, "*");
    let scan_doc = DocumentId::generate();
    let edo_doc = DocumentId::generate();
    let mut conn = init_file_db(&db_path, &ctx, &scan_doc)?;
    conn.execute(
        "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
         VALUES(?1,?2,1,'LEGAL_ENTITY','Supplier S','supplier s','{}',1,0,'/')",
        [supplier.as_str(), org.as_str()],
    )?;
    let ext = json!({"supplierPartyId": supplier.as_str(), "sellerTitle": {"number": "UPD-149"}})
        .to_string();
    for doc in [&scan_doc, &edo_doc] {
        conn.execute(
            "UPDATE doc_header SET party_id=?3, economic_date='2026-12-20', ext=?4 WHERE org_id=?1 AND id=?2",
            rusqlite::params![org.as_str(), doc.as_str(), supplier.as_str(), ext],
        )
        .or_else(|_| Ok::<usize, rusqlite::Error>(0))?;
    }
    conn.execute(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,party_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) \
         VALUES(?1,?2,1000,'UPD_503',1000,'2026-12-20',?3,'DRAFT','RUB',125000,0,'EDO',?4,1)",
        rusqlite::params![edo_doc.as_str(), org.as_str(), supplier.as_str(), ext],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,'UPD_503','2026-12-20','2026-12-20','RUB',2,125000,0,125000)",
        [org.as_str(), edo_doc.as_str()],
    )?;
    conn.execute(
        "UPDATE doc_primary_header SET economic_date='2026-12-20', doc_signed_on='2026-12-20' WHERE org_id=?1 AND id=?2",
        [org.as_str(), scan_doc.as_str()],
    )?;
    for doc in [&scan_doc, &edo_doc] {
        let line_id = PrefixedUlid::generate("lin")?.to_string();
        conn.execute(
            "INSERT INTO doc_primary_line(id,org_id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) \
             VALUES(?1,?2,?3,1,'100000000000','125000',0,100,'HALF_UP',125000,0,125000)",
            [line_id.as_str(), org.as_str(), doc.as_str()],
        )?;
    }

    // 1. Register confirmed OCR scan draft and its separate scan attachment.
    let scan_blob =
        "vault://sha256/1111111111111111111111111111111111111111111111111111111111111111";
    let orig_blob =
        "vault://sha256/2222222222222222222222222222222222222222222222222222222222222222";
    let print_blob =
        "vault://sha256/3333333333333333333333333333333333333333333333333333333333333333";
    let facts: Facts = serde_json::from_value(json!({
        "blobRef": scan_blob,
        "supplierPartyId": supplier.as_str(),
        "evidence": { "qr": "ST00012|Sum=125000" },
        "suppressedSpans": 0,
        "scannerVersion": [1, 5, 5],
        "sanitizedPages": 1
    }))?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Transaction(&tx);
        let (matched, _) = ocr::storage::identify(&mut db, &ctx, &scan_doc, Some(&facts), None)
            .await?
            .ok_or("scan indexed")?;
        assert_eq!(matched, scan_doc);
        tx.execute(
            "INSERT INTO doc_attachment(id,org_id,created_at,document_id,draft_id,s3_key,sha256,ocr_result,litigation_hold) \
             VALUES(?1,?2,1,?3,NULL,?4,?5,'{}',0)",
            rusqlite::params![
                PrefixedUlid::generate("att")?.to_string(),
                org.as_str(),
                scan_doc.as_str(),
                scan_blob,
                scan_blob.strip_prefix("vault://sha256/").unwrap_or_default()
            ],
        )?;
        tx.commit()?;
    }

    // 2. Receive exact EDO original (attaches to scan_doc), replay it identically, then receive second distinct event with printed view.
    let ev_orig = event_json_at(
        &edo_doc,
        "msg-149-1",
        "ent-149-orig",
        "IN_RECEIVED_RAW",
        &[orig_blob],
        "2026-12-20T09:00:00Z",
    )?;
    apply_batch(&mut conn, &ctx, "z149-orig", vec![ev_orig.clone()]).await?;
    apply_batch(&mut conn, &ctx, "z149-replay", vec![ev_orig.clone()]).await?;
    let ev_print = event_json_at(
        &scan_doc,
        "msg-149-2",
        "ent-149-print",
        "OPERATOR_ACCEPTED",
        &[print_blob],
        "2026-12-20T09:05:00Z",
    )?;
    apply_batch(&mut conn, &ctx, "z149-print", vec![ev_print]).await?;
    assert_eq!(count_rows(&conn, "doc_primary_dedup_idx", org.as_str())?, 1);
    assert_eq!(count_rows(&conn, "doc_edo_envelope", org.as_str())?, 2);
    assert_eq!(count_rows(&conn, "fin_journal_entry", org.as_str())?, 0);

    // 3. Separate authorized posting command writes exactly 1 confirmed sealed journal group.
    let entry_id = PrefixedUlid::generate("jrn")?.to_string();
    let group_id = entry_id.clone();
    let acc_dr = PrefixedUlid::generate("acc")?.to_string();
    let acc_cr = PrefixedUlid::generate("acc")?.to_string();
    let av_dr = PrefixedUlid::generate("acv")?.to_string();
    let av_cr = PrefixedUlid::generate("acv")?.to_string();
    let line_dr = PrefixedUlid::generate("jln")?.to_string();
    let line_cr = PrefixedUlid::generate("jln")?.to_string();
    let pair_id = PrefixedUlid::generate("jcp")?.to_string();
    let zero_slice = "0".repeat(64);
    let snapshot = json!({
        "id": group_id,
        "identities": [{
            "id": entry_id,
            "lineIds": [line_dr, line_cr],
            "pairIds": [pair_id],
            "analyticSlices": [zero_slice, zero_slice],
            "reversal": null
        }],
        "posting": {
            "documentId": scan_doc.as_str(),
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
                    {
                        "leg": {
                            "accountVersionId": av_dr,
                            "side": "debit",
                            "amount": {"currency": "RUB", "minor": "125000"},
                            "baseAmount": {"currency": "RUB", "minor": "125000"},
                            "hotSlots": {}
                        },
                        "nuAmount": {"currency": "RUB", "minor": "0"},
                        "qtyMicro": "0"
                    },
                    {
                        "leg": {
                            "accountVersionId": av_cr,
                            "side": "credit",
                            "amount": {"currency": "RUB", "minor": "125000"},
                            "baseAmount": {"currency": "RUB", "minor": "125000"},
                            "hotSlots": {}
                        },
                        "nuAmount": {"currency": "RUB", "minor": "0"},
                        "qtyMicro": "0"
                    }
                ],
                "pairs": [{
                    "debitLineNo": 1,
                    "creditLineNo": 2,
                    "baseAmount": {"currency": "RUB", "minor": "125000"},
                    "nuAmount": {"currency": "RUB", "minor": "0"}
                }]
            }]
        }
    })
    .to_string();
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) VALUES(?1,?2,1,'26','active','RUB','2026-01-01','SHARED')",
            [acc_dr.as_str(), org.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) VALUES(?1,?2,1,'60','passive','RUB','2026-01-01','SHARED')",
            [acc_cr.as_str(), org.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,'26','balance','active',1,'{\"en\":\"Expense\"}','/','2026-01-01',1)",
            [av_dr.as_str(), org.as_str(), acc_dr.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,'60','balance','passive',1,'{\"en\":\"Payable\"}','/','2026-01-01',1)",
            [av_cr.as_str(), org.as_str(), acc_cr.as_str()],
        )?;
        tx.execute(
            "UPDATE doc_header SET status='POSTED', number='1', posted_at=10, posted_by=?3 WHERE org_id=?1 AND id=?2",
            [org.as_str(), scan_doc.as_str(), ctx.actor_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,source_document_id,recon_bridge_code,is_sensitive_entry) VALUES(?1,?2,10,?3,1,'2026-12-20',?5,?4,'SCOPE_MGMT_ONLY',0)",
            [group_id.as_str(), org.as_str(), entry_id.as_str(), scan_doc.as_str(), snapshot.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,document_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,posting_group_id,recon_bridge_code,economic_date,doc_signed_on,sequence,group_count,request_hash,exact_emissions,is_sensitive_entry) VALUES(?1,?2,10,?1,?3,'MGMT','2026-12-20','2026-12',10,'Z149 posting','regular',0,?4,'RUB',?5,'SCOPE_MGMT_ONLY','2026-12-20','2026-12-20',1,1,'req_z149_1','[\"MGMT\"]',0)",
            [entry_id.as_str(), org.as_str(), scan_doc.as_str(), ctx.actor_id.as_str(), group_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,recon_bridge_code,analytic_slice_blake3) VALUES(?1,?2,10,?3,'MGMT',1,'debit',?4,125000,'RUB',125000,0,0,0,'SCOPE_MGMT_ONLY',?5)",
            [line_dr.as_str(), org.as_str(), entry_id.as_str(), av_dr.as_str(), zero_slice.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,recon_bridge_code,analytic_slice_blake3) VALUES(?1,?2,10,?3,'MGMT',2,'credit',?4,125000,'RUB',125000,0,0,0,'SCOPE_MGMT_ONLY',?5)",
            [line_cr.as_str(), org.as_str(), entry_id.as_str(), av_cr.as_str(), zero_slice.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry) VALUES(?1,?2,?3,'MGMT',1,2,?4,?5,125000,0,0)",
            [pair_id.as_str(), org.as_str(), entry_id.as_str(), av_dr.as_str(), av_cr.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,10,?3)",
            [org.as_str(), entry_id.as_str(), ctx.actor_id.as_str()],
        )?;
        tx.commit()?;
    }

    // 4. Re-sync after posting MUST NOT create duplicate envelopes or alter the posted ledger group.
    apply_batch(&mut conn, &ctx, "z149-resync-after-post", vec![ev_orig]).await?;
    assert_eq!(count_rows(&conn, "fin_posting_group", org.as_str())?, 1);
    assert_eq!(count_rows(&conn, "fin_journal_entry", org.as_str())?, 1);
    assert_eq!(count_rows(&conn, "doc_edo_envelope", org.as_str())?, 2);

    // 5. Verify scan attachment, original XML, and printed view stay distinct on the single document.
    let saved_scan: String = conn.query_row(
        "SELECT s3_key FROM doc_attachment WHERE org_id=?1 AND document_id=?2",
        [org.as_str(), scan_doc.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(saved_scan, scan_blob);
    let page = {
        let mut db = Transaction(&conn);
        reconstruct(&mut db, &ctx, &json!({"documentId": scan_doc})).await?
    };
    assert_eq!(page.data["requiresReconciliation"], false);
    assert_eq!(page.data["effectiveState"], "OPERATOR_ACCEPTED");
    let receipts = page.data["receipts"].as_array().ok_or("receipts")?;
    assert_eq!(receipts.len(), 2);
    let orig_rec = receipts
        .iter()
        .find(|r| r["entityId"] == "ent-149-orig")
        .ok_or("orig")?;
    let print_rec = receipts
        .iter()
        .find(|r| r["entityId"] == "ent-149-print")
        .ok_or("print")?;
    assert_eq!(orig_rec["custodyRefs"], json!([orig_blob]));
    assert_eq!(print_rec["custodyRefs"], json!([print_blob]));
    assert_eq!(print_rec["occurredAt"], "2026-12-20T09:05:00Z");
    assert_eq!(orig_rec["eventHistory"].as_array().map(Vec::len), Some(3));
    let expected_print_ref = format!("/api/v1/docs/primary/{scan_doc}/render-pdf");
    assert_eq!(page.data["originalRef"], json!(orig_blob));
    assert_eq!(page.data["scanRef"], json!(scan_blob));
    assert_eq!(page.data["printedViewRef"], json!(expected_print_ref));
    assert_ne!(page.data["originalRef"], page.data["scanRef"]);
    assert_ne!(page.data["originalRef"], page.data["printedViewRef"]);
    assert_ne!(page.data["scanRef"], page.data["printedViewRef"]);
    Ok(())
}
