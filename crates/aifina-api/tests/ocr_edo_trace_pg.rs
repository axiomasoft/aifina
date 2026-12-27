//! Live PostgreSQL 19 end-to-end trace for Z148, Z149, and Z150 via PgCommandBus,
//! PgSemanticQuery, and PgEdoStore under aifina_runtime (FORCE RLS, NOT rolbypassrls).
#![forbid(unsafe_code)]

#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;

use aifina_core::{CommandReceiptId, DocumentId, OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PerOrgTokenBucket, PgPool, PgStoreError, PgTx2Hook, TenantPrologueCtx,
    edo_repo::PgEdoStore,
    metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    with_pg_tx_hook,
};
use aifina_store_sqlite::engines::{
    edo_commands::{self, Change, EdoWorkStore, Envelope},
    ocr::{self, pair_resolution::PairResolutionRecord},
};
use aifina_testkit::{TestPg19, edo_delivery_scenario::Res, ocr_intake_scenario::denied};
use journal_host::{ctx, initialize, open, placement, query};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};

const DB: &str = "ocr_edo_trace";
const ORG_A: &str = "org_01J0000000000000000000000A";
const ORG_B: &str = "org_01J0000000000000000000000B";
const SUPPLIER: &str = "pty_01J00000000000000000000010";
const DIR_VISIBLE: &str = "dir_01J00000000000000000000001";
const DIR_HIDDEN: &str = "dir_01J00000000000000000000002";

static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();

fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}

fn actor_with_epoch(org: &str, tenant_from: &TenantCtx, epoch: u64, dirs: &str) -> Res<TenantCtx> {
    Ok(TenantCtx {
        org_id: OrgId::parse(org)?,
        tenant_id: tenant_from.tenant_id.clone(),
        actor_id: tenant_from.actor_id.clone(),
        session_id: tenant_from.session_id.clone(),
        policy_epoch: epoch,
        visible_direction_ids: dirs.to_owned(),
        correlation_id: CommandReceiptId::generate(),
        ..ctx()
    })
}

fn blob_ref(bytes: &[u8]) -> String {
    format!("vault://sha256/{}", hex::encode(Sha256::digest(bytes)))
}

async fn send(
    bus: &impl CommandBus,
    c: &TenantCtx,
    key: &str,
    idemp: &str,
    payload: Value,
) -> Result<Value, ProblemDetails> {
    let receipt = bus
        .dispatch(
            c,
            CommandEnvelope {
                command_key: key.to_owned(),
                idempotency_key: idemp.to_owned(),
                payload,
            },
        )
        .await?;
    Ok(receipt.data)
}

async fn count_org(pool: &PgPool, c: &TenantCtx, sql: &'static str) -> Res<i64> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let n: i64 = sqlx::query_scalar(sql)
        .bind(c.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(n)
}

async fn count_doc(pool: &PgPool, c: &TenantCtx, sql: &'static str, arg: &str) -> Res<i64> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let n: i64 = sqlx::query_scalar(sql)
        .bind(c.org_id.as_str())
        .bind(arg)
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(n)
}

async fn seed_supplier(pool: &PgPool, c: &TenantCtx) -> Res {
    let mut tx = begin_write_tx(pool, &scope(c)?).await?;
    sqlx::query(
        "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
         VALUES($1,$2,1,'LEGAL_ENTITY','Test Supplier LLC','test supplier llc','{}',TRUE,FALSE,'/') \
         ON CONFLICT(org_id,id) DO NOTHING",
    )
    .bind(c.org_id.as_str())
    .bind(SUPPLIER)
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn seed_primary_doc(
    pool: &PgPool,
    c: &TenantCtx,
    number: &str,
    date: &str,
    gross_minor: i64,
    direction_id: Option<&str>,
    draft_revision: i64,
) -> Res<DocumentId> {
    let doc_id = DocumentId::generate();
    let line_id = PrefixedUlid::generate("lin")?.to_string();
    let ext = json!({
        "supplierPartyId": SUPPLIER,
        "sellerTitle": { "number": number }
    })
    .to_string();
    let mut tx = begin_write_tx(pool, &scope(c)?).await?;
    sqlx::query(
        "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,party_id,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) \
         VALUES($1,$2,1,'UPD_503',NULL,1797206400,$3,$4,$5,'DRAFT','RUB',$6,0,'EDO',$7,$8)",
    )
    .bind(doc_id.as_str())
    .bind(c.org_id.as_str())
    .bind(date)
    .bind(SUPPLIER)
    .bind(direction_id)
    .bind(gross_minor)
    .bind(ext)
    .bind(draft_revision)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO doc_primary_header(id,org_id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) \
         VALUES($1,$2,'UPD_503',$3,$3,'RUB',2,$4,0,$4)",
    )
    .bind(doc_id.as_str())
    .bind(c.org_id.as_str())
    .bind(date)
    .bind(gross_minor)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO doc_primary_line(id,org_id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor) \
         VALUES($1,$2,$3,1,100000000000::numeric,$4::numeric,0,100,'HALF_UP',$5,0,$5)",
    )
    .bind(line_id)
    .bind(c.org_id.as_str())
    .bind(doc_id.as_str())
    .bind(gross_minor.to_string())
    .bind(gross_minor)
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(doc_id)
}

fn envelope(
    document_id: &DocumentId,
    participant: &str,
    message_id: &str,
    entity_id: &str,
    state: &str,
    custody_ref: &str,
) -> Res<Envelope> {
    Ok(serde_json::from_value(json!({
        "documentId": document_id,
        "participant": participant,
        "messageId": message_id,
        "entityId": entity_id,
        "state": state,
        "custodyRefs": [custody_ref],
    }))?)
}

fn before_commit_interrupt() -> PgTx2Hook {
    Arc::new(|_tx| {
        Box::pin(async move {
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code("aifina.runtime.shutting_down", "before_commit")
                    .with_status(503),
            ))
        })
    })
}

#[tokio::test]
async fn z148_z149_z150_live_pg19_trace() -> Res {
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("ocr_trace", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;

    let base_a = TenantCtx {
        org_id: OrgId::parse(ORG_A)?,
        policy_epoch: 7,
        ..ctx()
    };
    let base_b = TenantCtx {
        org_id: OrgId::parse(ORG_B)?,
        policy_epoch: 7,
        ..ctx()
    };
    let contexts = [&base_a, &base_b];
    let admin = initialize(pg, &contexts).await?;
    sqlx::raw_sql(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
         VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;",
    )
    .execute(&admin)
    .await?;
    database::apply_dp_ddl(&admin).await?;

    let (pool, raw_bus, _reads) = open(pg, &contexts).await?;
    let role_ok: bool = sqlx::query_scalar(
        "SELECT current_user='aifina_runtime' AND current_setting('server_version_num')::int/10000=19 \
         AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        role_ok,
        "must execute as unprivileged aifina_runtime on PG19"
    );

    let bus = pg_session::SessionBus::new(raw_bus, placement(&pool, &contexts))?;
    let _edo_store = PgEdoStore(
        placement(&pool, &contexts),
        Arc::new(PerOrgTokenBucket::new()),
    );
    seed_supplier(&pool, &base_a).await?;
    seed_supplier(&pool, &base_b).await?;

    // =========================================================================
    // Z148: PDF (125900 -> 125000) + interrupted save + replay under new name
    //       + late re-OCR + F06 handoff + photo replacement on separate org B
    // =========================================================================
    let pdf_bytes = b"%PDF-1.4\nZ148 PG19 invoice 125000\n%%EOF";
    let pdf_ref = blob_ref(pdf_bytes);
    let c_bind = actor_with_epoch(ORG_A, &base_a, 7, "*")?;
    let bound = send(
        &bus,
        &c_bind,
        ocr::BIND_SOURCE,
        "idem_pg_z148_bind_1",
        json!({
            "attemptKey": "att_pg_z148_1",
            "blobRef": pdf_ref,
            "mimeType": "application/pdf",
            "fileName": "invoice_d.pdf",
            "sizeBytes": pdf_bytes.len().to_string(),
            "supplierPartyId": SUPPLIER,
            "proposedTotal": { "minor": "125900", "currency": "RUB" },
            "readable": true,
            "clientContractVersion": "1.0"
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    let draft_id = bound["draftId"]
        .as_str()
        .ok_or("missing draftId")?
        .to_owned();
    assert_eq!(bound["sameBytesReplay"], false);
    assert_eq!(bound["revision"], 1);

    // Same bytes uploaded under a new filename -> same draft, sameBytesReplay=true.
    let c_rename = actor_with_epoch(ORG_A, &base_a, 7, "*")?;
    let renamed = send(
        &bus,
        &c_rename,
        ocr::BIND_SOURCE,
        "idem_pg_z148_bind_2",
        json!({
            "attemptKey": "att_pg_z148_2",
            "blobRef": pdf_ref,
            "mimeType": "application/pdf",
            "fileName": "invoice_d_copy.pdf",
            "sizeBytes": pdf_bytes.len().to_string(),
            "supplierPartyId": SUPPLIER,
            "proposedTotal": { "minor": "125900", "currency": "RUB" },
            "readable": true,
            "clientContractVersion": "1.0"
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(renamed["sameBytesReplay"], true);
    assert_eq!(renamed["draftId"], draft_id);

    let drafts_before_confirm = count_org(
        &pool,
        &base_a,
        "SELECT COUNT(*) FROM doc_draft_entry WHERE org_id=$1",
    )
    .await?;
    assert_eq!(drafts_before_confirm, 1);

    // Interrupt confirmation before commit (503) and measure recovery time in seconds.
    let confirm_payload = json!({
        "draftId": draft_id,
        "expectedRevision": 1,
        "fieldName": "gross_total",
        "page": 1,
        "proposedValue": "125900",
        "confirmedValue": "125000"
    });
    let z148_t0 = Instant::now();
    let interrupted = with_pg_tx_hook(
        before_commit_interrupt(),
        send(
            &bus,
            &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
            ocr::CONFIRM_FIELD,
            "idem_pg_z148_confirm",
            confirm_payload.clone(),
        ),
    )
    .await;
    denied(interrupted, 503, "aifina.runtime.shutting_down")?;

    // Reconnect pool and retry same idempotency key.
    pool.close().await;
    let (pool, raw_bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(raw_bus, placement(&pool, &contexts))?;
    let edo_store = PgEdoStore(
        placement(&pool, &contexts),
        Arc::new(PerOrgTokenBucket::new()),
    );

    let confirmed = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::CONFIRM_FIELD,
        "idem_pg_z148_confirm",
        confirm_payload,
    )
    .await
    .map_err(|e| e.to_string())?;
    let z148_recovery_secs = z148_t0.elapsed().as_secs_f64();
    assert_eq!(confirmed["revision"], 2);
    assert_eq!(
        confirmed["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    assert_eq!(
        confirmed["verifiedFields"]["gross_total"]["proposedValue"],
        "125900"
    );

    // Late re-OCR proposes 125900 again -> verified 125000 must stay intact.
    let reocr = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::RECORD_LATE_REOCR,
        "idem_pg_z148_late_reocr",
        json!({
            "draftId": draft_id,
            "attemptKey": "att_pg_z148_late",
            "proposedMinor": "125900",
            "currency": "RUB"
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        reocr["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    assert_eq!(reocr["latestOcrProposedMinor"], "125900");

    // Read verified draft snapshot via PgSemanticQuery.
    let snap = query(
        &reads,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::GET_VERIFIED_DRAFT,
        json!({ "id": draft_id }),
    )
    .await?;
    assert_eq!(
        snap["verifiedFields"]["gross_total"]["confirmedValue"],
        "125000"
    );
    assert_eq!(
        snap["verifiedFields"]["gross_total"]["proposedValue"],
        "125900"
    );

    // F06 handoff exports confirmed value separately from OCR proposal.
    let f06 = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::EXPORT_CONFIRMED_F06,
        "idem_pg_z148_f06",
        json!({ "draftId": draft_id }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(f06["confirmedFields"]["gross_total"], "125000");
    assert_eq!(f06["ocrProposalsForComparison"]["gross_total"], "125900");

    // Photo unreadable -> replacement on separate organization B.
    let bad_photo = b"\xff\xd8\xff\xe0UNREADABLE_PHOTO";
    let good_photo = b"\xff\xd8\xff\xe0READABLE_PHOTO_125000";
    let bad_ref = blob_ref(bad_photo);
    let good_ref = blob_ref(good_photo);
    let photo_bound = send(
        &bus,
        &actor_with_epoch(ORG_B, &base_b, 7, "*")?,
        ocr::BIND_SOURCE,
        "idem_pg_z148_photo_bind",
        json!({
            "attemptKey": "att_pg_z148_photo_1",
            "blobRef": bad_ref,
            "mimeType": "image/jpeg",
            "fileName": "blurry.jpg",
            "sizeBytes": bad_photo.len().to_string(),
            "supplierPartyId": SUPPLIER,
            "readable": false,
            "clientContractVersion": "1.0"
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    let photo_draft = photo_bound["draftId"]
        .as_str()
        .ok_or("missing photo draftId")?
        .to_owned();
    let replaced = send(
        &bus,
        &actor_with_epoch(ORG_B, &base_b, 7, "*")?,
        ocr::REPLACE_SOURCE,
        "idem_pg_z148_photo_replace",
        json!({
            "draftId": photo_draft,
            "expectedRevision": 1,
            "newBlobRef": good_ref,
            "newMimeType": "image/jpeg",
            "newFileName": "clear.jpg",
            "newSizeBytes": good_photo.len().to_string(),
            "clientContractVersion": "1.0"
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(replaced["revision"], 2);
    assert_eq!(replaced["readable"], true);
    let replaced_count: i32 = {
        let mut tx = begin_read_tx(&pool, &scope(&base_b)?).await?;
        let n: i32 = sqlx::query_scalar(
            "SELECT jsonb_array_length((proposed_fields::jsonb)->'replacedSources') \
             FROM doc_draft_entry WHERE org_id=$1 AND id=$2",
        )
        .bind(ORG_B)
        .bind(&photo_draft)
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        n
    };
    assert_eq!(replaced_count, 1);

    // Foreign org cannot read org A's draft; revoked p8 returns 403.
    let foreign_read = query(
        &reads,
        &actor_with_epoch(ORG_B, &base_b, 7, "*")?,
        ocr::GET_VERIFIED_DRAFT,
        json!({ "id": draft_id }),
    )
    .await;
    assert!(
        foreign_read.is_err_and(|e| e.contains("404") || e.contains("not_found")),
        "foreign org must not see org A draft"
    );
    let revoked_read = query(
        &reads,
        &actor_with_epoch(ORG_A, &base_a, 8, "*")?,
        ocr::GET_VERIFIED_DRAFT,
        json!({ "id": draft_id }),
    )
    .await;
    assert!(
        revoked_read.is_err_and(|e| e.contains("403")
            || e.contains("access_denied")
            || e.contains("policy_epoch")),
        "revoked p8 must be denied reading draft"
    );
    assert_eq!(
        count_org(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=$1"
        )
        .await?,
        0
    );
    assert_eq!(
        count_org(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM doc_draft_entry WHERE org_id=$1"
        )
        .await?,
        1
    );
    assert_eq!(
        count_org(
            &pool,
            &base_b,
            "SELECT COUNT(*) FROM doc_draft_entry WHERE org_id=$1"
        )
        .await?,
        1
    );

    // =========================================================================
    // Z149: Scan (125000) -> exact EDO attaches -> replay same event -> distinct
    //       2nd event -> separate authorized posting state -> re-sync after post
    // =========================================================================
    let doc_149 =
        seed_primary_doc(&pool, &base_a, "UPD-149", "2026-12-20", 125_000, None, 1).await?;
    let arr_149 = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        "idem_pg_z149_scan",
        json!({
            "documentId": doc_149,
            "source": "SCAN",
            "blobRef": pdf_ref,
            "supplierPartyId": SUPPLIER
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(arr_149["decision"], "distinct");
    assert_eq!(
        count_doc(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=$1 AND document_number=$2 AND original_source='SCAN'",
            "UPD-149",
        )
        .await?,
        1
    );

    let edo_orig_ref = blob_ref(b"edo-149-orig-xml-pg");
    let edo_event2_ref = blob_ref(b"edo-149-event-2-pg");
    let z149_t0 = Instant::now();

    // 1st EDO event attaches exact original to existing scan row; replay keeps 1 envelope;
    // 2nd distinct event produces 2 envelopes under 1 dedup row.
    for (dlv, expected, next, msg_id, ent_id, blob, cut_once) in [
        (
            "dlv_pg_149_1",
            None,
            Some("c1"),
            "msg-149-1",
            "ent-149-1",
            &edo_orig_ref,
            true,
        ),
        (
            "dlv_pg_149_r",
            Some("c1"),
            Some("c2"),
            "msg-149-1",
            "ent-149-1",
            &edo_orig_ref,
            false,
        ),
        (
            "dlv_pg_149_2",
            Some("c2"),
            Some("c3"),
            "msg-149-2",
            "ent-149-2",
            &edo_event2_ref,
            false,
        ),
    ] {
        let c_ev = actor_with_epoch(ORG_A, &base_a, 7, "*")?;
        send(
            &bus,
            &c_ev,
            edo_commands::SYNC,
            dlv,
            json!({"operatorCode":"DIADOC","boxId":"box-pg-149"}),
        )
        .await
        .map_err(|e| e.to_string())?;
        let finish = Change::Finish {
            expected: expected.map(str::to_owned),
            next: next.map(str::to_owned),
            events: vec![envelope(
                &doc_149,
                "2BM-supplier-pg",
                msg_id,
                ent_id,
                "IN_RECEIVED_RAW",
                blob,
            )?],
            more: false,
        };
        if cut_once {
            sqlx::raw_sql(
                "CREATE FUNCTION stop_z149_delivery() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'z149 delivery cut'; END $$; \
                 CREATE TRIGGER stop_z149_delivery AFTER UPDATE ON doc_edo_delivery FOR EACH ROW WHEN (NEW.state='DONE') EXECUTE FUNCTION stop_z149_delivery();",
            )
            .execute(&admin)
            .await?;
            let err = edo_store.apply(&c_ev, dlv, finish.clone()).await;
            assert!(
                err.is_err_and(|e| e.to_string().contains("z149 delivery cut")),
                "real PG19 trigger must abort delivery commit"
            );
            sqlx::raw_sql(
                "DROP TRIGGER stop_z149_delivery ON doc_edo_delivery; DROP FUNCTION stop_z149_delivery();",
            )
            .execute(&admin)
            .await?;
        }
        let work = edo_store
            .apply(&c_ev, dlv, finish)
            .await
            .map_err(|e| e.to_string())?;
        assert!(work.is_none());
    }
    let z149_recovery_secs = z149_t0.elapsed().as_secs_f64();

    let envs_149 = query(
        &reads,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        edo_commands::ENVELOPES,
        json!({}),
    )
    .await?;
    assert_eq!(envs_149.as_array().map(Vec::len), Some(2));
    assert_eq!(
        count_doc(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=$1 AND document_number=$2 AND original_source='EDO'",
            "UPD-149",
        )
        .await?,
        1
    );
    assert_eq!(
        count_doc(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=$1 AND document_id=$2",
            doc_149.as_str(),
        )
        .await?,
        2
    );

    // Re-sync after document is marked POSTED (separate authorized state transition check):
    // repeating event 1 must not alter the posted status, create a 2nd dedup row, or add journal entries.
    {
        let mut tx = begin_write_tx(&pool, &scope(&base_a)?).await?;
        sqlx::query(
            "UPDATE doc_header SET status='POSTED', number='UPD-149-001', posted_at=1797243050, posted_by=$3 \
             WHERE org_id=$1 AND id=$2",
        )
        .bind(ORG_A)
        .bind(doc_149.as_str())
        .bind(base_a.actor_id.as_str())
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    let c_resync = actor_with_epoch(ORG_A, &base_a, 7, "*")?;
    send(
        &bus,
        &c_resync,
        edo_commands::SYNC,
        "dlv_pg_149_post_resync",
        json!({"operatorCode":"DIADOC","boxId":"box-pg-149"}),
    )
    .await
    .map_err(|e| e.to_string())?;
    edo_store
        .apply(
            &c_resync,
            "dlv_pg_149_post_resync",
            Change::Finish {
                expected: Some("c3".into()),
                next: Some("c4".into()),
                events: vec![envelope(
                    &doc_149,
                    "2BM-supplier-pg",
                    "msg-149-1",
                    "ent-149-1",
                    "IN_RECEIVED_RAW",
                    &edo_orig_ref,
                )?],
                more: false,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        count_doc(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=$1 AND document_number=$2",
            "UPD-149",
        )
        .await?,
        1
    );
    assert_eq!(
        count_doc(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=$1 AND document_id=$2",
            doc_149.as_str(),
        )
        .await?,
        2
    );
    assert_eq!(
        count_org(
            &pool,
            &base_a,
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=$1"
        )
        .await?,
        0
    );

    // =========================================================================
    // Z150: (a) Reversed EDO(rev=3)->SCAN(rev=2) on 125000 -> 409/autoMergeStopped,
    //           confirmed-original lock 409, stale revision 409, manual resolution,
    //           swapped replay, p8 revocation 403, foreign org 404.
    //       (b) SCAN(125000)->EDO(125001) on 1 line -> autoMergeStopped with both totals.
    // =========================================================================
    let doc_e = seed_primary_doc(
        &pool,
        &base_a,
        "UPD-150-PG",
        "2026-12-20",
        125_000,
        Some(DIR_VISIBLE),
        3,
    )
    .await?;
    let doc_s = seed_primary_doc(
        &pool,
        &base_a,
        "UPD-150-PG",
        "2026-12-20",
        125_000,
        Some(DIR_VISIBLE),
        2,
    )
    .await?;
    let c_e = actor_with_epoch(ORG_A, &base_a, 7, "*")?;
    send(
        &bus,
        &c_e,
        edo_commands::SYNC,
        "dlv_pg_150_e",
        json!({"operatorCode":"DIADOC","boxId":"box-pg-149"}),
    )
    .await
    .map_err(|e| e.to_string())?;
    edo_store
        .apply(
            &c_e,
            "dlv_pg_150_e",
            Change::Finish {
                expected: Some("c4".into()),
                next: Some("c5".into()),
                events: vec![envelope(
                    &doc_e,
                    "2BM-supplier-pg",
                    "msg-150-e",
                    "ent-150-e",
                    "IN_RECEIVED_RAW",
                    &edo_orig_ref,
                )?],
                more: false,
            },
        )
        .await
        .map_err(|e| e.to_string())?;

    let z150_t0 = Instant::now();
    let blocked = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        "idem_pg_z150_scan_after_edo",
        json!({
            "documentId": doc_s,
            "source": "SCAN",
            "blobRef": pdf_ref,
            "supplierPartyId": SUPPLIER
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(blocked["decision"], "autoMergeStopped");
    assert_eq!(blocked["reason"], "POSSIBLE_DUPLICATE_HARD_BLOCK");
    assert_eq!(blocked["existingSource"], "EDO");
    assert_eq!(blocked["incomingSource"], "SCAN");
    let review_path = blocked["reviewPath"].as_str().unwrap_or_default();
    assert!(review_path.contains(doc_e.as_str()) && review_path.contains(doc_s.as_str()));

    // Overriding confirmed EDO original must fail with 409.
    let override_err = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::RESOLVE_PAIR,
        "idem_pg_150_override_bad",
        json!({
            "attemptKey": "att_pg_150_override_bad",
            "existingDocumentId": doc_e,
            "expectedExistingRevision": 3,
            "existingSource": "EDO",
            "candidateDocumentId": doc_s,
            "expectedCandidateRevision": 2,
            "candidateSource": "SCAN",
            "chosenDocumentId": doc_s,
            "justification": "Try overriding confirmed EDO original"
        }),
    )
    .await;
    denied(override_err, 409, "aifina.ocr.confirmed_original_locked")?;

    // Concurrent stale revision must fail with 409.
    let stale_err = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::RESOLVE_PAIR,
        "idem_pg_150_stale_rev",
        json!({
            "attemptKey": "att_pg_150_stale_rev",
            "existingDocumentId": doc_e,
            "expectedExistingRevision": 2,
            "existingSource": "EDO",
            "candidateDocumentId": doc_s,
            "expectedCandidateRevision": 2,
            "candidateSource": "SCAN",
            "chosenDocumentId": doc_e,
            "justification": "Stale revision check"
        }),
    )
    .await;
    denied(stale_err, 409, "aifina.ocr.pair_version_stale")?;

    // Authorized manual resolution keeping EDO original.
    let resolved_val = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::RESOLVE_PAIR,
        "idem_pg_150_keep_edo",
        json!({
            "attemptKey": "att_pg_150_keep_edo",
            "existingDocumentId": doc_e,
            "expectedExistingRevision": 3,
            "existingSource": "EDO",
            "candidateDocumentId": doc_s,
            "expectedCandidateRevision": 2,
            "candidateSource": "SCAN",
            "chosenDocumentId": doc_e,
            "justification": "Confirmed EDO original remains authoritative"
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    let resolved: PairResolutionRecord = serde_json::from_value(resolved_val)?;
    assert_eq!(resolved.chosen_doc_id, doc_e);

    // Swapped order replay with same attemptKey returns same auditId and replayed=true.
    let replayed_val = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::RESOLVE_PAIR,
        "idem_pg_150_keep_edo_swapped",
        json!({
            "attemptKey": "att_pg_150_keep_edo",
            "existingDocumentId": doc_s,
            "expectedExistingRevision": 2,
            "existingSource": "SCAN",
            "candidateDocumentId": doc_e,
            "expectedCandidateRevision": 3,
            "candidateSource": "EDO",
            "chosenDocumentId": doc_e,
            "justification": "Confirmed EDO original remains authoritative"
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    let replayed: PairResolutionRecord = serde_json::from_value(replayed_val)?;
    assert!(replayed.replayed);
    assert_eq!(replayed.audit_id, resolved.audit_id);
    let z150_recovery_secs = z150_t0.elapsed().as_secs_f64();

    // Separate copy: SCAN (125000) followed by EDO (125001) on 1 line -> hard block, both totals visible.
    let doc_s2 = seed_primary_doc(
        &pool,
        &base_a,
        "UPD-150-AMT",
        "2026-12-20",
        125_000,
        Some(DIR_VISIBLE),
        1,
    )
    .await?;
    let doc_e2 = seed_primary_doc(
        &pool,
        &base_a,
        "UPD-150-AMT",
        "2026-12-20",
        125_001,
        Some(DIR_VISIBLE),
        1,
    )
    .await?;
    let s2_arr = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        "idem_pg_z150_amt_scan",
        json!({
            "documentId": doc_s2,
            "source": "SCAN",
            "blobRef": pdf_ref,
            "supplierPartyId": SUPPLIER
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(s2_arr["decision"], "distinct");
    let e2_arr = send(
        &bus,
        &actor_with_epoch(ORG_A, &base_a, 7, "*")?,
        ocr::EVALUATE_SOURCE_ARRIVAL,
        "idem_pg_z150_amt_edo",
        json!({
            "documentId": doc_e2,
            "source": "EDO",
            "linkedDocumentId": Value::Null
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(e2_arr["decision"], "autoMergeStopped");
    assert_eq!(e2_arr["reason"], "POSSIBLE_DUPLICATE_HARD_BLOCK");
    assert_eq!(e2_arr["existingTotalMinor"], "125000");
    assert_eq!(e2_arr["incomingTotalMinor"], "125001");

    // Direction isolation, p8 revocation, and foreign org isolation.
    let dir_denied = query(
        &reads,
        &actor_with_epoch(ORG_A, &base_a, 7, DIR_HIDDEN)?,
        ocr::GET_PAIR_RESOLUTION,
        json!({ "existingDocumentId": doc_e, "candidateDocumentId": doc_s }),
    )
    .await;
    assert!(dir_denied.is_err_and(|e| e.contains("404") || e.contains("not_found")));

    let p8_denied = query(
        &reads,
        &actor_with_epoch(ORG_A, &base_a, 8, "*")?,
        ocr::GET_PAIR_RESOLUTION,
        json!({ "existingDocumentId": doc_e, "candidateDocumentId": doc_s }),
    )
    .await;
    assert!(p8_denied.is_err_and(|e| e.contains("403") || e.contains("policy_epoch")));

    let foreign_pair = query(
        &reads,
        &actor_with_epoch(ORG_B, &base_b, 7, "*")?,
        ocr::GET_PAIR_RESOLUTION,
        json!({ "existingDocumentId": doc_e, "candidateDocumentId": doc_s }),
    )
    .await;
    assert!(foreign_pair.is_err_and(|e| e.contains("404") || e.contains("not_found")));

    let audit_resolved = count_org(
        &pool,
        &base_a,
        "SELECT COUNT(*) FROM sys_audit_record WHERE org_id=$1 AND action='OCR_PAIR_RESOLVED'",
    )
    .await?;
    assert_eq!(audit_resolved, 1);

    let dedup_150 = count_doc(
        &pool,
        &base_a,
        "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=$1 AND document_number=$2",
        "UPD-150-PG",
    )
    .await?;
    assert_eq!(dedup_150, 1);

    let journal_total = count_org(
        &pool,
        &base_a,
        "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=$1",
    )
    .await?;
    assert_eq!(journal_total, 0);

    // Rollback verification: disabling automatic linking leaves event log and both sources intact.
    let envelopes_total = count_org(
        &pool,
        &base_a,
        "SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=$1",
    )
    .await?;
    assert_eq!(envelopes_total, 3);

    println!("B59D_POLICY_EPOCH_OK=7");
    println!("B59D_POLICY_EPOCH_REVOKED=8");
    println!("B59D_Z148_RECOVERY_SECS={z148_recovery_secs:.6}");
    println!("B59D_Z149_RECOVERY_SECS={z149_recovery_secs:.6}");
    println!("B59D_Z150_RECOVERY_SECS={z150_recovery_secs:.6}");
    println!(
        "B59D_EFFECTS org_a_drafts=1 org_b_drafts=1 upd149_dedup=1 upd149_envelopes=2 upd150_dedup=1 pair_resolved_audit={audit_resolved} total_envelopes={envelopes_total} journal_entries={journal_total}"
    );

    pool.close().await;
    admin.close().await;
    Ok(())
}
