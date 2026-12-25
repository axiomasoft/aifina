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

fn event_json(
    doc_id: &DocumentId,
    message_id: &str,
    entity_id: &str,
    state: &str,
    refs: &[&str],
) -> Res<Envelope> {
    Ok(serde_json::from_value(json!({
        "documentId": doc_id,
        "participant": "2BM-supplier",
        "messageId": message_id,
        "entityId": entity_id,
        "state": state,
        "custodyRefs": refs,
    }))?)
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
            event_json(&doc_id, "msg-1", "title-1", "IN_RECEIVED_RAW", &[raw_ref])?,
            event_json(&doc_id, "msg-1", "title-1", "IN_RECEIVED_RAW", &[raw_ref])?,
            event_json(
                &doc_id,
                "msg-1",
                "accept-1",
                "OPERATOR_ACCEPTED",
                &[accept_ref],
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
            event_json(
                &doc_id,
                "msg-1",
                "accept-1",
                "OPERATOR_ACCEPTED",
                &[accept_ref],
            )?,
            event_json(
                &doc_id,
                "msg-1",
                "reject-1",
                "FINAL_REJECTED",
                &[reject_ref],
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
            event_json(
                &doc_id,
                "msg-1",
                "title-1",
                "DELIVERY_CONFIRMED",
                &[raw_ref],
            )?,
            event_json(&doc_id, "msg-1", "title-1", "DISCREPANCY", &[disc_ref])?,
            event_json(&doc_id, "msg-1", "title-1", "ANNULLED", &[annul_ref])?,
            // Late out-of-order replays of earlier states:
            event_json(
                &doc_id,
                "msg-1",
                "title-1",
                "DELIVERY_CONFIRMED",
                &[raw_ref],
            )?,
            event_json(&doc_id, "msg-1", "title-1", "IN_RECEIVED_RAW", &[raw_ref])?,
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
    assert!(receipts.iter().any(|r| r["entityId"] == "accept-1"
        && r["state"] == "OPERATOR_ACCEPTED"
        && r["kind"] == "accepted"));
    assert!(receipts.iter().any(|r| r["entityId"] == "reject-1"
        && r["state"] == "FINAL_REJECTED"
        && r["kind"] == "rejected"));
    assert!(receipts.iter().any(|r| r["entityId"] == "title-1"
        && r["state"] == "ANNULLED"
        && r["kind"] == "annulled"));

    // Verify all 3 custody refs preserved on title-1 (raw + disc + annul).
    let title_refs = receipts
        .iter()
        .find(|r| r["entityId"] == "title-1")
        .and_then(|r| r["custodyRefs"].as_array())
        .ok_or("title refs")?;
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
