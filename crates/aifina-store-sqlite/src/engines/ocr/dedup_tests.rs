//! Real SQLite integration tests for exact EDO attachment, event replay,
//! distinct event tracking, reversed order, and 1-kopek review links.

use super::identify;
use crate::adapters::tax::transaction::Transaction;
use crate::engines::edo_commands::{self, Change, Envelope};
use crate::engines::ocr::{Evidence, Facts};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, OrgId, PartyId, PrefixedUlid, SessionId,
    TenantCtx, TenantId,
};
use aifina_ports::CustodyBlobRef;
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn setup_db(ctx: &TenantCtx, supplier: &PartyId) -> Res<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    let rub_id = PrefixedUlid::generate("cur")?.to_string();
    conn.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
         VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) \
         ON CONFLICT(code) DO NOTHING",
        [rub_id],
    )?;
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Org A','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [ctx.org_id.as_str(), ctx.tenant_id.as_str()],
    )?;
    conn.execute(
        "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
         VALUES(?1,?2,1,'LEGAL_ENTITY','Supplier S','supplier s','{}',1,0,'/')",
        [supplier.as_str(), ctx.org_id.as_str()],
    )?;
    Ok(conn)
}

fn tenant_ctx(org: OrgId, tenant: TenantId, visible_direction_ids: &str) -> TenantCtx {
    TenantCtx {
        org_id: org,
        tenant_id: tenant,
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "chief_accountant".into(),
        staff_epoch: 1,
        policy_epoch: 7,
        visible_direction_ids: visible_direction_ids.into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn blob_ref(tag: &[u8]) -> String {
    format!("vault://sha256/{}", hex::encode(Sha256::digest(tag)))
}

fn seed_primary_doc(
    conn: &Connection,
    ctx: &TenantCtx,
    supplier: &PartyId,
    number: &str,
    date: &str,
    gross_minor: i64,
    direction_id: Option<&str>,
) -> Res<DocumentId> {
    let doc_id = DocumentId::generate();
    let line_id = PrefixedUlid::generate("lin")?.to_string();
    let ext = json!({
        "supplierPartyId": supplier.as_str(),
        "sellerTitle": { "number": number }
    })
    .to_string();
    conn.execute(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,party_id,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) \
         VALUES(?1,?2,1,'UPD_503',NULL,1797206400,?3,?4,?5,'DRAFT','RUB',?6,0,'EDO',?7,1)",
        rusqlite::params![
            doc_id.as_str(),
            ctx.org_id.as_str(),
            date,
            supplier.as_str(),
            direction_id,
            gross_minor,
            ext
        ],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_header(id,org_id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,'UPD_503',?3,?3,'RUB',2,?4,0,?4)",
        rusqlite::params![doc_id.as_str(), ctx.org_id.as_str(), date, gross_minor],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_line(id,org_id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) \
         VALUES(?1,?2,?3,1,'100000000000',?4,0,100,'HALF_UP',?5,0,?5)",
        rusqlite::params![
            line_id,
            ctx.org_id.as_str(),
            doc_id.as_str(),
            gross_minor.to_string(),
            gross_minor
        ],
    )?;
    Ok(doc_id)
}

fn scan_facts(supplier: &PartyId, scan_blob: &str) -> Facts {
    Facts {
        blob_ref: CustodyBlobRef(scan_blob.into()),
        supplier_party_id: Some(supplier.clone()),
        amount: None,
        payee_account: None,
        bic: None,
        evidence: Evidence::Qr("ST00012|Sum=125000".into()),
        suppressed_spans: 0,
        scanner_version: [1, 5, 5],
        sanitized_pages: 1,
        confirmation: None,
    }
}

fn count_rows(conn: &Connection, sql: &str, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(sql, [org.as_str()], |r| r.get(0))?)
}

async fn enqueue_and_finish(
    conn: &mut Connection,
    ctx: &TenantCtx,
    delivery_key: &str,
    expected: Option<String>,
    next: Option<String>,
    events: Vec<Envelope>,
) -> Result<(), aifina_core::ProblemDetails> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .expect("immediate tx");
    let mut db = Transaction(&tx);
    let payload = json!({
        "operatorCode": "DIADOC",
        "boxId": "box_org_a_01"
    });
    edo_commands::enqueue(&mut db, ctx, edo_commands::SYNC, &payload, delivery_key).await?;
    edo_commands::transition(
        &mut db,
        ctx,
        delivery_key,
        Change::Finish {
            expected,
            next,
            events,
            more: false,
        },
    )
    .await?;
    tx.commit().expect("commit");
    Ok(())
}

#[tokio::test]
async fn exact_edo_attaches_once_replays_and_separates_events() -> Res {
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let ctx = tenant_ctx(org.clone(), tenant.clone(), "*");
    let mut conn = setup_db(&ctx, &supplier)?;

    let scan_doc = seed_primary_doc(
        &conn,
        &ctx,
        &supplier,
        "UPD-149",
        "2026-12-20",
        125_000,
        None,
    )?;
    let edo_doc = seed_primary_doc(
        &conn,
        &ctx,
        &supplier,
        "UPD-149",
        "2026-12-20",
        125_000,
        None,
    )?;
    let scan_blob = blob_ref(b"scan-pdf-d-125000");
    let orig_blob = blob_ref(b"edo-xml-original-125000");
    let print_blob = blob_ref(b"edo-printed-representation-125000");
    let facts = scan_facts(&supplier, &scan_blob);

    // 1. Register confirmed scan document and attach scan blob separately.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Transaction(&tx);
    let (identified, _) = identify(&mut db, &ctx, &scan_doc, Some(&facts), None)
        .await?
        .ok_or("scan must be indexed")?;
    assert_eq!(identified, scan_doc);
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

    // 2. Receive exact incoming EDO original (event 1) pointing at edo_doc -> attaches to scan_doc.
    let event_1 = Envelope {
        document_id: Some(edo_doc.clone()),
        participant: "2BM-supplier-s".into(),
        message_id: "msg-001".into(),
        entity_id: "ent-001".into(),
        state: "IN_RECEIVED_RAW".into(),
        custody_refs: vec![orig_blob.clone()],
        occurred_at: None,
    };
    enqueue_and_finish(
        &mut conn,
        &ctx,
        "dlv_01_initial",
        None,
        Some("cur-1".into()),
        vec![event_1.clone()],
    )
    .await?;

    let src: String = conn.query_row(
        "SELECT original_source FROM doc_primary_dedup_idx WHERE org_id=?1 AND id=?2",
        [org.as_str(), scan_doc.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(src, "EDO");
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1",
            &org
        )?,
        1
    );
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1",
            &org
        )?,
        1
    );
    let bound_doc: String = conn.query_row(
        "SELECT document_id FROM doc_edo_envelope WHERE org_id=?1 AND message_id='msg-001'",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(bound_doc, scan_doc.as_str());

    // 3. Replay exact same event_1 -> still 1 envelope, 1 dedup row, 1 custody ref, 0 journals.
    let ctx_replay = tenant_ctx(org.clone(), tenant.clone(), "*");
    enqueue_and_finish(
        &mut conn,
        &ctx_replay,
        "dlv_02_replay",
        Some("cur-1".into()),
        Some("cur-2".into()),
        vec![event_1.clone()],
    )
    .await?;
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1",
            &org
        )?,
        1
    );
    let refs_1: String = conn.query_row(
        "SELECT a.custody_refs_jcs FROM doc_edo_artifact a JOIN doc_edo_envelope e ON e.org_id=a.org_id AND e.id=a.id WHERE a.org_id=?1 AND e.message_id='msg-001'",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&refs_1)?,
        vec![orig_blob.clone()]
    );

    // 4. Receive second distinct event (msg-002, ent-002) for the same document with printed view.
    let ctx_ev2 = tenant_ctx(org.clone(), tenant.clone(), "*");
    let event_2 = Envelope {
        document_id: Some(scan_doc.clone()),
        participant: "2BM-supplier-s".into(),
        message_id: "msg-002".into(),
        entity_id: "ent-002".into(),
        state: "IN_RECEIVED_RAW".into(),
        custody_refs: vec![print_blob.clone()],
        occurred_at: None,
    };
    enqueue_and_finish(
        &mut conn,
        &ctx_ev2,
        "dlv_03_second_event",
        Some("cur-2".into()),
        Some("cur-3".into()),
        vec![event_2],
    )
    .await?;
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1",
            &org
        )?,
        1
    );
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1",
            &org
        )?,
        2
    );
    let refs_2: String = conn.query_row(
        "SELECT a.custody_refs_jcs FROM doc_edo_artifact a JOIN doc_edo_envelope e ON e.org_id=a.org_id AND e.id=a.id WHERE a.org_id=?1 AND e.message_id='msg-002'",
        [org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&refs_2)?,
        vec![print_blob]
    );
    // Scan attachment remains independently readable.
    let att_key: String = conn.query_row(
        "SELECT s3_key FROM doc_attachment WHERE org_id=?1 AND document_id=?2",
        [org.as_str(), scan_doc.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(att_key, scan_blob);

    // 5. Post document with a balanced sealed journal entry and re-sync event_1 -> book unchanged.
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
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) \
         VALUES(?1,?2,1,'26','active','RUB','2026-01-01','SHARED')",
        [acc_dr.as_str(), org.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) \
         VALUES(?1,?2,1,'60','passive','RUB','2026-01-01','SHARED')",
        [acc_cr.as_str(), org.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) \
         VALUES(?1,?2,1,?3,'26','balance','active',1,'{\"en\":\"Expense\"}','/','2026-01-01',1)",
        [av_dr.as_str(), org.as_str(), acc_dr.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) \
         VALUES(?1,?2,1,?3,'60','balance','passive',1,'{\"en\":\"Payable\"}','/','2026-01-01',1)",
        [av_cr.as_str(), org.as_str(), acc_cr.as_str()],
    )?;
    tx.execute(
        "UPDATE doc_header SET status='POSTED', number='1', posted_at=10, posted_by=?3 WHERE org_id=?1 AND id=?2",
        [org.as_str(), scan_doc.as_str(), ctx.actor_id.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,source_document_id,recon_bridge_code,is_sensitive_entry) \
         VALUES(?1,?2,10,?3,1,'2026-12-20',?5,?4,'SCOPE_MGMT_ONLY',0)",
        [
            group_id.as_str(),
            org.as_str(),
            entry_id.as_str(),
            scan_doc.as_str(),
            snapshot.as_str(),
        ],
    )?;
    tx.execute(
        "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,document_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,posting_group_id,recon_bridge_code,economic_date,doc_signed_on,sequence,group_count,request_hash,exact_emissions,is_sensitive_entry) \
         VALUES(?1,?2,10,?1,?3,'MGMT','2026-12-20','2026-12',10,'Test posting','regular',0,?4,'RUB',?5,'SCOPE_MGMT_ONLY','2026-12-20','2026-12-20',1,1,'req_hash_1','[\"MGMT\"]',0)",
        [
            entry_id.as_str(),
            org.as_str(),
            scan_doc.as_str(),
            ctx.actor_id.as_str(),
            group_id.as_str(),
        ],
    )?;
    tx.execute(
        "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,recon_bridge_code,analytic_slice_blake3) \
         VALUES(?1,?2,10,?3,'MGMT',1,'debit',?4,125000,'RUB',125000,0,0,0,'SCOPE_MGMT_ONLY',?5)",
        [line_dr.as_str(), org.as_str(), entry_id.as_str(), av_dr.as_str(), zero_slice.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,recon_bridge_code,analytic_slice_blake3) \
         VALUES(?1,?2,10,?3,'MGMT',2,'credit',?4,125000,'RUB',125000,0,0,0,'SCOPE_MGMT_ONLY',?5)",
        [line_cr.as_str(), org.as_str(), entry_id.as_str(), av_cr.as_str(), zero_slice.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry) \
         VALUES(?1,?2,?3,'MGMT',1,2,?4,?5,125000,0,0)",
        [
            pair_id.as_str(),
            org.as_str(),
            entry_id.as_str(),
            av_dr.as_str(),
            av_cr.as_str(),
        ],
    )?;
    tx.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,10,?3)",
        [org.as_str(), entry_id.as_str(), ctx.actor_id.as_str()],
    )?;
    tx.commit()?;
    let ctx_resync = tenant_ctx(org.clone(), tenant.clone(), "*");
    enqueue_and_finish(
        &mut conn,
        &ctx_resync,
        "dlv_04_resync_after_post",
        Some("cur-3".into()),
        Some("cur-4".into()),
        vec![event_1],
    )
    .await?;
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1",
            &org
        )?,
        1
    );
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1",
            &org
        )?,
        2
    );

    // 6. Stale cursor fails 409 without mutating cursor or envelopes.
    let ctx_stale = tenant_ctx(org.clone(), tenant.clone(), "*");
    let stale_err = enqueue_and_finish(
        &mut conn,
        &ctx_stale,
        "dlv_05_stale_cursor",
        Some("cur-1".into()),
        Some("cur-5".into()),
        vec![Envelope {
            document_id: Some(scan_doc.clone()),
            participant: "2BM-supplier-s".into(),
            message_id: "msg-003".into(),
            entity_id: "ent-003".into(),
            state: "IN_RECEIVED_RAW".into(),
            custody_refs: vec![blob_ref(b"stale")],
            occurred_at: None,
        }],
    )
    .await
    .expect_err("stale cursor must fail");
    assert_eq!(stale_err.status, 409);
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1",
            &org
        )?,
        2
    );

    // 7. Rebinding existing mailbox entity to a different document fails 422.
    let other_doc = seed_primary_doc(
        &conn,
        &ctx,
        &supplier,
        "UPD-999",
        "2026-12-20",
        500_000,
        None,
    )?;
    let ctx_rebind = tenant_ctx(org.clone(), tenant.clone(), "*");
    let rebind_err = enqueue_and_finish(
        &mut conn,
        &ctx_rebind,
        "dlv_06_rebind",
        Some("cur-4".into()),
        Some("cur-6".into()),
        vec![Envelope {
            document_id: Some(other_doc),
            participant: "2BM-supplier-s".into(),
            message_id: "msg-001".into(),
            entity_id: "ent-001".into(),
            state: "IN_RECEIVED_RAW".into(),
            custody_refs: vec![orig_blob],
            occurred_at: None,
        }],
    )
    .await
    .expect_err("rebind must fail");
    assert_eq!(rebind_err.status, 422);
    Ok(())
}

#[tokio::test]
async fn reversed_order_and_one_kopek_diff_block_with_review_ref() -> Res {
    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let ctx = tenant_ctx(org.clone(), tenant.clone(), "*");

    // Case A: EDO arrives FIRST, then scan -> 409 with review link and both sources.
    let mut rev_conn = setup_db(&ctx, &supplier)?;
    let doc_r = seed_primary_doc(
        &rev_conn,
        &ctx,
        &supplier,
        "UPD-150-REV",
        "2026-12-20",
        125_000,
        None,
    )?;
    enqueue_and_finish(
        &mut rev_conn,
        &ctx,
        "dlv_rev_01",
        None,
        Some("cur-1".into()),
        vec![Envelope {
            document_id: Some(doc_r.clone()),
            participant: "2BM-supplier-s".into(),
            message_id: "msg-rev-1".into(),
            entity_id: "ent-rev-1".into(),
            state: "IN_RECEIVED_RAW".into(),
            custody_refs: vec![blob_ref(b"edo-first")],
            occurred_at: None,
        }],
    )
    .await?;
    let scan_rev = scan_facts(&supplier, &blob_ref(b"scan-second"));
    let tx = rev_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Transaction(&tx);
    let rev_err = identify(&mut db, &ctx, &doc_r, Some(&scan_rev), None)
        .await
        .expect_err("scan after EDO must block");
    assert_eq!(rev_err.status, 409);
    assert_eq!(rev_err.code, "aifina.ocr.possible_duplicate");
    let rev_info: Value =
        serde_json::from_str(rev_err.instance.as_deref().ok_or("missing review ref")?)?;
    assert_eq!(rev_info["existingSource"], "EDO");
    assert_eq!(rev_info["incomingSource"], "SCAN");
    assert_eq!(rev_info["existingDocumentId"], doc_r.as_str());
    assert_eq!(rev_info["candidateDocumentId"], doc_r.as_str());
    assert_eq!(rev_info["existingRevision"], 1);
    assert_eq!(rev_info["candidateRevision"], 1);
    assert_eq!(rev_info["attemptKey"], ctx.correlation_id.as_str());
    assert!(rev_info["existingEnvelopeId"].is_string());
    assert!(
        rev_info["reviewPath"]
            .as_str()
            .is_some_and(|p| p.contains("/documents/compare?"))
    );
    drop(tx);

    // Case A2: EDO arrives FIRST on doc_e (rev 3), then SCAN arrives on a DISTINCT doc_s (rev 2).
    let doc_e = seed_primary_doc(
        &rev_conn,
        &ctx,
        &supplier,
        "UPD-150-REV2",
        "2026-12-20",
        125_000,
        None,
    )?;
    let doc_s = seed_primary_doc(
        &rev_conn,
        &ctx,
        &supplier,
        "UPD-150-REV2",
        "2026-12-20",
        125_000,
        None,
    )?;
    rev_conn.execute(
        "UPDATE doc_header SET draft_revision=3 WHERE org_id=?1 AND id=?2",
        rusqlite::params![ctx.org_id.as_str(), doc_e.as_str()],
    )?;
    rev_conn.execute(
        "UPDATE doc_header SET draft_revision=2 WHERE org_id=?1 AND id=?2",
        rusqlite::params![ctx.org_id.as_str(), doc_s.as_str()],
    )?;
    let ctx_rev2 = tenant_ctx(org.clone(), tenant.clone(), "*");
    enqueue_and_finish(
        &mut rev_conn,
        &ctx_rev2,
        "dlv_rev_02_edo_first",
        Some("cur-1".into()),
        Some("cur-2".into()),
        vec![Envelope {
            document_id: Some(doc_e.clone()),
            participant: "2BM-supplier-s".into(),
            message_id: "msg-rev-2".into(),
            entity_id: "ent-rev-2".into(),
            state: "IN_RECEIVED_RAW".into(),
            custody_refs: vec![blob_ref(b"edo-first-distinct")],
            occurred_at: None,
        }],
    )
    .await?;
    let ctx_rev2_scan = tenant_ctx(org.clone(), tenant.clone(), "*");
    let tx = rev_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Transaction(&tx);
    let rev2_err = identify(
        &mut db,
        &ctx_rev2_scan,
        &doc_s,
        Some(&scan_facts(&supplier, &blob_ref(b"scan-second-distinct"))),
        None,
    )
    .await
    .expect_err("scan on distinct doc_s after EDO on doc_e must block");
    assert_eq!(rev2_err.status, 409);
    assert_eq!(rev2_err.code, "aifina.ocr.possible_duplicate");
    let rev2_info: Value =
        serde_json::from_str(rev2_err.instance.as_deref().ok_or("missing review ref")?)?;
    assert_eq!(rev2_info["existingSource"], "EDO");
    assert_eq!(rev2_info["incomingSource"], "SCAN");
    assert_eq!(rev2_info["existingDocumentId"], doc_e.as_str());
    assert_eq!(rev2_info["candidateDocumentId"], doc_s.as_str());
    assert_eq!(rev2_info["existingRevision"], 3);
    assert_eq!(rev2_info["candidateRevision"], 2);
    assert_eq!(
        rev2_info["attemptKey"],
        ctx_rev2_scan.correlation_id.as_str()
    );
    let rev2_path = rev2_info["reviewPath"].as_str().unwrap_or_default();
    assert!(rev2_path.contains(doc_e.as_str()) && rev2_path.contains(doc_s.as_str()));
    drop(tx);
    assert_eq!(
        count_rows(
            &rev_conn,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1 AND document_number='UPD-150-REV2'",
            &org
        )?,
        1
    );

    // Case B: Scan 125000 (1 line) first, then EDO 125001 (1 line) -> 409 with review link.
    let mut diff_conn = setup_db(&ctx, &supplier)?;
    let scan_125000 = seed_primary_doc(
        &diff_conn,
        &ctx,
        &supplier,
        "UPD-150-DIFF",
        "2026-12-20",
        125_000,
        None,
    )?;
    let edo_125001 = seed_primary_doc(
        &diff_conn,
        &ctx,
        &supplier,
        "UPD-150-DIFF",
        "2026-12-20",
        125_001,
        None,
    )?;
    let tx = diff_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Transaction(&tx);
    identify(
        &mut db,
        &ctx,
        &scan_125000,
        Some(&scan_facts(&supplier, &blob_ref(b"scan-125000"))),
        None,
    )
    .await?;
    tx.commit()?;

    let ctx_diff = tenant_ctx(org.clone(), tenant.clone(), "*");
    let diff_err = enqueue_and_finish(
        &mut diff_conn,
        &ctx_diff,
        "dlv_diff_01",
        None,
        Some("cur-1".into()),
        vec![Envelope {
            document_id: Some(edo_125001.clone()),
            participant: "2BM-supplier-s".into(),
            message_id: "msg-diff-1".into(),
            entity_id: "ent-diff-1".into(),
            state: "IN_RECEIVED_RAW".into(),
            custody_refs: vec![blob_ref(b"edo-125001")],
            occurred_at: None,
        }],
    )
    .await
    .expect_err("1-kopek drift must block auto-merge");
    assert_eq!(diff_err.status, 409);
    let diff_info: Value =
        serde_json::from_str(diff_err.instance.as_deref().ok_or("missing review ref")?)?;
    assert_eq!(diff_info["existingSource"], "SCAN");
    assert_eq!(diff_info["incomingSource"], "EDO");
    assert_eq!(diff_info["existingDocumentId"], scan_125000.as_str());
    assert_eq!(diff_info["candidateDocumentId"], edo_125001.as_str());
    assert_eq!(diff_info["existingRevision"], 1);
    assert_eq!(diff_info["candidateRevision"], 1);
    assert_eq!(
        diff_info["existingTotal"],
        json!({"currency":"RUB","minor":"125000"})
    );
    assert_eq!(
        diff_info["incomingTotal"],
        json!({"currency":"RUB","minor":"125001"})
    );
    assert_eq!(diff_info["lineCount"], 1);
    assert_eq!(diff_info["attemptKey"], ctx_diff.correlation_id.as_str());
    assert_eq!(
        count_rows(
            &diff_conn,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1",
            &org
        )?,
        1
    );
    assert_eq!(
        count_rows(
            &diff_conn,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1",
            &org
        )?,
        0
    );

    // Case C: Distinct new event carrying a separate exact primary record also blocks (no 2nd group).
    let edo_exact = seed_primary_doc(
        &diff_conn,
        &ctx,
        &supplier,
        "UPD-150-DIFF",
        "2026-12-20",
        125_000,
        None,
    )?;
    let edo_dup_doc = seed_primary_doc(
        &diff_conn,
        &ctx,
        &supplier,
        "UPD-150-DIFF",
        "2026-12-20",
        125_000,
        None,
    )?;
    let ctx_ok = tenant_ctx(org.clone(), tenant.clone(), "*");
    enqueue_and_finish(
        &mut diff_conn,
        &ctx_ok,
        "dlv_exact_attach",
        None,
        Some("cur-1".into()),
        vec![Envelope {
            document_id: Some(edo_exact),
            participant: "2BM-supplier-s".into(),
            message_id: "msg-exact-1".into(),
            entity_id: "ent-exact-1".into(),
            state: "IN_RECEIVED_RAW".into(),
            custody_refs: vec![blob_ref(b"edo-exact-125000")],
            occurred_at: None,
        }],
    )
    .await?;
    let ctx_dup = tenant_ctx(org.clone(), tenant.clone(), "*");
    let dup_err = enqueue_and_finish(
        &mut diff_conn,
        &ctx_dup,
        "dlv_second_group_blocked",
        Some("cur-1".into()),
        Some("cur-2".into()),
        vec![Envelope {
            document_id: Some(edo_dup_doc),
            participant: "2BM-supplier-s".into(),
            message_id: "msg-exact-2".into(),
            entity_id: "ent-exact-2".into(),
            state: "IN_RECEIVED_RAW".into(),
            custody_refs: vec![blob_ref(b"edo-dup-125000")],
            occurred_at: None,
        }],
    )
    .await
    .expect_err("separate primary record must not silently merge into second event");
    assert_eq!(dup_err.status, 409);
    assert_eq!(
        count_rows(
            &diff_conn,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1",
            &org
        )?,
        1
    );

    // Case D: Restricted direction visibility blocks mailbox access (403) and identify (404).
    let restricted = tenant_ctx(org, tenant, "dir_01J000000000000000000000000");
    let denied_mb = enqueue_and_finish(
        &mut diff_conn,
        &restricted,
        "dlv_denied",
        None,
        None,
        vec![],
    )
    .await
    .expect_err("restricted scope must be denied");
    assert_eq!(denied_mb.status, 403);
    let tx = diff_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Transaction(&tx);
    let denied_id = identify(&mut db, &restricted, &scan_125000, None, None)
        .await
        .expect_err("restricted identify must return 404");
    assert_eq!(denied_id.status, 404);
    Ok(())
}

#[tokio::test]
async fn z148_z149_z150_end_to_end_store_sqlite_trace() -> Res {
    use crate::adapters::tax;
    use crate::engines::ocr::{self, pair_resolution::PairResolutionRecord};

    let org = OrgId::generate();
    let tenant = TenantId::generate();
    let supplier = PartyId::generate();
    let ctx = tenant_ctx(org.clone(), tenant.clone(), "*");
    let mut conn = setup_db(&ctx, &supplier)?;
    conn.execute_batch(include_str!("../../../sql/sys_outbox.sql"))?;

    // Z148: bind PDF source (proposal 125900), replay under new name, confirm 125000,
    // record late re-OCR 125900 without overwriting verified value, read back via router.
    let pdf_bytes = b"%PDF-1.4\nZ148 trace invoice 125000\n%%EOF";
    let pdf_ref = blob_ref(pdf_bytes);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let bind_raw = tax::command(
        &tx,
        &ctx,
        ocr::BIND_SOURCE,
        &json!({
            "attemptKey": "att_z148_trace_01",
            "blobRef": pdf_ref,
            "mimeType": "application/pdf",
            "fileName": "invoice_d.pdf",
            "sizeBytes": pdf_bytes.len().to_string(),
            "supplierPartyId": supplier.as_str(),
            "proposedTotal": { "minor": "125900", "currency": "RUB" },
            "readable": true,
            "clientContractVersion": "1.0"
        }),
        "idem_z148_bind_01",
        1_797_243_000,
    )?;
    let bound: Value = serde_json::from_str(&bind_raw)?;
    let draft_id = bound["draftId"].as_str().ok_or("missing draftId")?;
    let mut ctx_rename = tenant_ctx(org.clone(), tenant.clone(), "*");
    let rename_raw = tax::command(
        &tx,
        &ctx_rename,
        ocr::BIND_SOURCE,
        &json!({
            "attemptKey": "att_z148_trace_02",
            "blobRef": pdf_ref,
            "mimeType": "application/pdf",
            "fileName": "invoice_d_renamed.pdf",
            "sizeBytes": pdf_bytes.len().to_string(),
            "supplierPartyId": supplier.as_str(),
            "proposedTotal": { "minor": "125900", "currency": "RUB" },
            "readable": true,
            "clientContractVersion": "1.0"
        }),
        "idem_z148_bind_02",
        1_797_243_005,
    )?;
    let renamed: Value = serde_json::from_str(&rename_raw)?;
    assert_eq!(renamed["sameBytesReplay"], true);
    assert_eq!(renamed["draftId"], draft_id);
    let confirm_raw = tax::command(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), "*"),
        ocr::CONFIRM_FIELD,
        &json!({
            "draftId": draft_id,
            "expectedRevision": 1,
            "fieldName": "gross_total",
            "page": 1,
            "proposedValue": "125900",
            "confirmedValue": "125000"
        }),
        "idem_z148_confirm_01",
        1_797_243_010,
    )?;
    let confirmed: Value = serde_json::from_str(&confirm_raw)?;
    assert_eq!(confirmed["revision"], 2);
    let reocr_raw = tax::command(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), "*"),
        ocr::RECORD_LATE_REOCR,
        &json!({
            "draftId": draft_id,
            "attemptKey": "att_z148_reocr_late",
            "proposedMinor": "125900",
            "currency": "RUB"
        }),
        "idem_z148_reocr_01",
        1_797_243_015,
    )?;
    let after_reocr: Value = serde_json::from_str(&reocr_raw)?;
    assert_eq!(
        after_reocr["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    ctx_rename.correlation_id = CommandReceiptId::generate();
    let draft_snap = tax::query(
        &tx,
        &ctx_rename,
        ocr::GET_VERIFIED_DRAFT,
        &json!({ "id": draft_id }),
        1_797_243_016,
    )?;
    assert_eq!(
        draft_snap.data["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    tx.commit()?;
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1",
            &org
        )?,
        0
    );

    // Z149: exact scan (125000, 1 line) -> exact incoming EDO attaches -> replay -> distinct 2nd event.
    let doc_149 = seed_primary_doc(
        &conn,
        &ctx,
        &supplier,
        "UPD-149",
        "2026-12-20",
        125_000,
        None,
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let arr_raw = tax::command(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), "*"),
        ocr::EVALUATE_SOURCE_ARRIVAL,
        &json!({
            "documentId": doc_149,
            "source": "SCAN",
            "blobRef": pdf_ref,
            "supplierPartyId": supplier.as_str()
        }),
        "idem_z149_scan",
        1_797_243_020,
    )?;
    let arr_val: Value = serde_json::from_str(&arr_raw)?;
    assert_eq!(arr_val["decision"], "distinct");
    tx.commit()?;

    let edo_orig_ref = blob_ref(b"edo-149-orig-xml");
    let edo_print_ref = blob_ref(b"edo-149-event-2");
    for (dlv, expected, next, msg_id, ent_id, blob) in [
        (
            "dlv_149_1",
            None,
            Some("c1"),
            "msg-149-1",
            "ent-149-1",
            &edo_orig_ref,
        ),
        (
            "dlv_149_r",
            Some("c1"),
            Some("c2"),
            "msg-149-1",
            "ent-149-1",
            &edo_orig_ref,
        ),
        (
            "dlv_149_2",
            Some("c2"),
            Some("c3"),
            "msg-149-2",
            "ent-149-2",
            &edo_print_ref,
        ),
    ] {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let c_ev = tenant_ctx(org.clone(), tenant.clone(), "*");
        tax::command(
            &tx,
            &c_ev,
            edo_commands::SYNC,
            &json!({"operatorCode":"DIADOC","boxId":"box-149"}),
            dlv,
            1_797_243_021,
        )?;
        let mut db = Transaction(&tx);
        edo_commands::transition(
            &mut db,
            &c_ev,
            dlv,
            Change::Finish {
                expected: expected.map(str::to_owned),
                next: next.map(str::to_owned),
                events: vec![Envelope {
                    document_id: Some(doc_149.clone()),
                    participant: "2BM-supplier-s".into(),
                    message_id: msg_id.into(),
                    entity_id: ent_id.into(),
                    state: "IN_RECEIVED_RAW".into(),
                    custody_refs: vec![blob.clone()],
                    occurred_at: None,
                }],
                more: false,
            },
        )
        .await?;
        tx.commit()?;
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let envs = tax::query(
        &tx,
        &ctx,
        edo_commands::ENVELOPES,
        &json!({}),
        1_797_243_030,
    )?;
    assert_eq!(envs.data.as_array().map(Vec::len), Some(2));
    drop(tx);
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1 AND document_number='UPD-149' AND original_source='EDO'",
            &org
        )?,
        1
    );
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1 AND document_id IN (SELECT id FROM doc_primary_dedup_idx WHERE org_id=?1 AND document_number='UPD-149')",
            &org
        )?,
        2
    );

    // Z150: reversed order across two distinct DocumentIds (doc_e rev=3, doc_s rev=2) -> 409,
    // manual resolution via router, confirmed-original override 409, swapped replay, p8 403.
    let doc_e = seed_primary_doc(
        &conn,
        &ctx,
        &supplier,
        "UPD-150-TR",
        "2026-12-20",
        125_000,
        None,
    )?;
    let doc_s = seed_primary_doc(
        &conn,
        &ctx,
        &supplier,
        "UPD-150-TR",
        "2026-12-20",
        125_000,
        None,
    )?;
    conn.execute(
        "UPDATE doc_header SET draft_revision=3 WHERE org_id=?1 AND id=?2",
        rusqlite::params![ctx.org_id.as_str(), doc_e.as_str()],
    )?;
    conn.execute(
        "UPDATE doc_header SET draft_revision=2 WHERE org_id=?1 AND id=?2",
        rusqlite::params![ctx.org_id.as_str(), doc_s.as_str()],
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let c_e = tenant_ctx(org.clone(), tenant.clone(), "*");
    tax::command(
        &tx,
        &c_e,
        edo_commands::SYNC,
        &json!({"operatorCode":"DIADOC","boxId":"box-149"}),
        "dlv_150_e",
        1_797_243_035,
    )?;
    let mut db = Transaction(&tx);
    edo_commands::transition(
        &mut db,
        &c_e,
        "dlv_150_e",
        Change::Finish {
            expected: Some("c3".into()),
            next: Some("c4".into()),
            events: vec![Envelope {
                document_id: Some(doc_e.clone()),
                participant: "2BM-supplier-s".into(),
                message_id: "msg-150-e".into(),
                entity_id: "ent-150-e".into(),
                state: "IN_RECEIVED_RAW".into(),
                custody_refs: vec![edo_orig_ref],
                occurred_at: None,
            }],
            more: false,
        },
    )
    .await?;
    tx.commit()?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let c_s = tenant_ctx(org.clone(), tenant.clone(), "*");
    let blocked_raw = tax::command(
        &tx,
        &c_s,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        &json!({
            "documentId": doc_s,
            "source": "SCAN",
            "blobRef": pdf_ref,
            "supplierPartyId": supplier.as_str()
        }),
        "idem_z150_scan_after_edo",
        1_797_243_040,
    )?;
    let b_info: Value = serde_json::from_str(&blocked_raw)?;
    assert_eq!(b_info["decision"], "autoMergeStopped");
    assert_eq!(b_info["reason"], "POSSIBLE_DUPLICATE_HARD_BLOCK");
    assert_eq!(b_info["existingSource"], "EDO");
    assert_eq!(b_info["incomingSource"], "SCAN");
    assert_eq!(b_info["existingTotalMinor"], "125000");
    assert_eq!(b_info["incomingTotalMinor"], "125000");
    let b_path = b_info["reviewPath"].as_str().unwrap_or_default();
    assert!(b_path.contains(doc_e.as_str()) && b_path.contains(doc_s.as_str()));
    drop(tx);

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let override_err = tax::command(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), "*"),
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_150_override_bad",
            "existingDocumentId": doc_e,
            "expectedExistingRevision": 3,
            "existingSource": "EDO",
            "candidateDocumentId": doc_s,
            "expectedCandidateRevision": 2,
            "candidateSource": "SCAN",
            "chosenDocumentId": doc_s,
            "justification": "Try overriding confirmed EDO original"
        }),
        "idem_150_override_bad",
        1_797_243_045,
    )
    .expect_err("overriding confirmed EDO original must fail 409");
    assert_eq!(override_err.status, 409);
    assert_eq!(override_err.code, "aifina.ocr.confirmed_original_locked");

    let resolved_raw = tax::command(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), "*"),
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_150_keep_edo",
            "existingDocumentId": doc_e,
            "expectedExistingRevision": 3,
            "existingSource": "EDO",
            "candidateDocumentId": doc_s,
            "expectedCandidateRevision": 2,
            "candidateSource": "SCAN",
            "chosenDocumentId": doc_e,
            "justification": "Confirmed EDO original remains authoritative basis"
        }),
        "idem_150_keep_edo",
        1_797_243_046,
    )?;
    tx.commit()?;
    let resolved: PairResolutionRecord = serde_json::from_str(&resolved_raw)?;
    assert_eq!(resolved.chosen_doc_id, doc_e);

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let replayed: PairResolutionRecord = serde_json::from_str(&tax::command(
        &tx,
        &tenant_ctx(org.clone(), tenant.clone(), "*"),
        ocr::RESOLVE_PAIR,
        &json!({
            "attemptKey": "att_150_keep_edo",
            "existingDocumentId": doc_s,
            "expectedExistingRevision": 2,
            "existingSource": "SCAN",
            "candidateDocumentId": doc_e,
            "expectedCandidateRevision": 3,
            "candidateSource": "EDO",
            "chosenDocumentId": doc_e,
            "justification": "Confirmed EDO original remains authoritative basis"
        }),
        "idem_150_keep_edo_replay",
        1_797_243_047,
    )?)?;
    assert!(replayed.replayed);
    assert_eq!(replayed.audit_id, resolved.audit_id);

    let mut revoked = tenant_ctx(org.clone(), tenant, "*");
    revoked.policy_epoch = 8;
    let revoked_err = tax::query(
        &tx,
        &revoked,
        ocr::GET_PAIR_RESOLUTION,
        &json!({ "existingDocumentId": doc_e, "candidateDocumentId": doc_s }),
        1_797_243_048,
    )
    .expect_err("revoked p8 must block pair resolution read");
    assert_eq!(revoked_err.status, 403);
    drop(tx);

    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_PAIR_RESOLVED'",
            &org
        )?,
        1
    );
    assert_eq!(
        count_rows(
            &conn,
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1",
            &org
        )?,
        0
    );
    Ok(())
}
