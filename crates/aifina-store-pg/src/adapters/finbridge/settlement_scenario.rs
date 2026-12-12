//! PASS-2 uses the application pool for bus calls and the fixture owner to inspect committed rows.
use crate::metadata_database;
#[path = "../../../tests/support/finbridge_host.rs"]
mod finbridge_host;
use crate::{PgCommandBus, PlacementRouter};
use aifina_core::{
    ActorKind, DocumentId, PrefixedUlid, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{Case, facts::*, matrix, retained, service},
    service::INGEST,
};
use aifina_testkit::{
    finbridge::{SettlementSetup, inputs::*},
    vat_scenario::fixtures::*,
};
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
#[ignore = "PASS-2 requires a fresh PG19 database with cluster roles and separate owner/runtime DSNs"]
async fn signed_settlement_through_pg_command_bus() -> TestResult {
    let Host {
        owner,
        mut ctx,
        bus,
        ..
    } = Host::fresh("signed_settlement").await?;
    let org = ctx.org_id.to_string();
    let release = build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    sqlx::raw_sql(AssertSqlSafe(seed_ru_vat_sql(&ctx.org_id, &release, true)?))
        .execute(&owner)
        .await?;
    configure(&bus, &ctx).await?;
    let signer = SigningKey::from_bytes(&[13; 32]);
    let mut links = vec![
        (
            "counterparty",
            "party_01963a80_7c10_7000_8000_001122334455",
            BUYER_PARTY.to_owned(),
        ),
        (
            "contract",
            "contract_saas_2026_0042",
            BUYER_CONTRACT.to_owned(),
        ),
    ];
    let mut docs = documents(true)?;
    docs.push((
        DocumentId::generate(),
        (
            "vat_advance_22",
            "FB-1",
            "9007199254741205",
            "2026-04-02",
            1,
            0,
        ),
    ));
    for (doc, (kind, num, ext, day, amount, vat)) in docs {
        let doc = doc.to_string();
        sqlx::query("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) VALUES($1,$2,1,$3,$4,1,$5,'POSTED','RUB',$6,$7,'finbridge','{\"articleId\":\"art_01J00000000000000000000002\"}',1,'operator',1,$8,$9,'dir_01J00000000000000000000002')").bind(&doc).bind(&org).bind(kind).bind(num).bind(day).bind(amount).bind(vat).bind(BUYER_PARTY).bind(BUYER_CONTRACT).execute(&owner).await?;
        links.push(("document", ext, doc));
    }
    sqlx::query("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES($1,'RSBU','2026-04','OPEN',1,'books',1)").bind(&org).execute(&owner).await?;
    for (op, payload) in [
        ("tax.install_pack", release.request),
        (
            "tax.provision_filing_unit",
            json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}),
        ),
    ] {
        ctx.correlation_id = aifina_core::CommandReceiptId::generate();
        bus.dispatch(
            &ctx,
            CommandEnvelope {
                command_key: op.into(),
                idempotency_key: format!("finbridge-settlement-{op}"),
                payload,
            },
        )
        .await?;
    }
    ctx.actor_kind = ActorKind::Service;
    ctx.active_role_id = "chief_accountant".into();
    let service = service(&ctx, &signer);
    for (kind, external, id) in links {
        sqlx::query("INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) VALUES($1,$2,$6,$3,$4,$5,1)").bind(PrefixedUlid::generate("ext")?.to_string()).bind(&org).bind(kind).bind(external).bind(id).bind(service.source.external_system()).execute(&owner).await?;
    }
    let send = async |payload: Value, expected: &str| -> TestResult {
        let mut request = ctx.clone();
        request.correlation_id = aifina_core::CommandReceiptId::generate();
        let receipt = service.dispatch(&bus, &request, INGEST, payload).await?;
        assert_eq!(receipt.data["outcome"], expected);
        Ok(())
    };
    let small = delivery(&signer, 0, |f| f["money"]["amount"] = json!("0.01"));
    let card = second_capture(&signer, 10401);
    let refs = [
        json!({"sourceFactRef":source(&small),"docNo":"FB-1","docDate":"2026-04-02","settledGrossMinor":"1","vatRateCode":"VAT_22_122"}),
        json!({"sourceFactRef":source(&card),"docNo":"FB-2","docDate":"2026-04-03","settledGrossMinor":"122","vatRateCode":"VAT_22_122"}),
    ];
    let position = async |gross: i64| -> TestResult {
        assert_eq!(sqlx::query_as::<_,(i64,i64,i64,i64)>("SELECT i.orig_amount_minor,i.open_amount_minor,i.orig_vat_minor,i.open_vat_minor FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.open_vat_minor=i.open_vat_minor WHERE i.org_id=$1 AND i.item_kind='AR_ADVANCE' AND i.orig_amount_minor=1").bind(&org).fetch_one(&owner).await?,(1,gross,0,0));
        Ok(())
    };
    send(small, "POSTED").await?;
    position(1).await?;
    send(card, "POSTED").await?;
    let shipment = invoice_fact(&signer, true, true, &refs, 10403, false);
    let ship = source(&shipment);
    send(shipment, "POSTED").await?;
    sqlx::query(
        "UPDATE tax_pack_install SET status='SUPERSEDED' WHERE org_id=$1 AND status='ACTIVE'",
    )
    .bind(&org)
    .execute(&owner)
    .await?;
    let mut after = 10404;
    let mut applied = Vec::new();
    for index in 0..2 {
        let fact = allocation_fact(&signer, &refs, &ship, after, index);
        applied.push(source(&fact));
        send(fact, "POSTED").await?;
        after += 1;
    }
    position(0).await?;
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM ru_vat_purchase_book WHERE org_id=$1 AND deductible_vat_minor=22 AND kvo_code='22' AND col_7a_shipment_sf_ref='SHIP-1 от 2026-04-05'").bind(&org).fetch_one(&owner).await?,1);
    send(
        invoice_fact(&signer, true, true, &refs, after, false),
        "DUPLICATE",
    )
    .await?;
    after += 1;
    send(
        invoice_fact(&signer, true, true, &refs, after, true),
        "QUARANTINED",
    )
    .await?;
    after += 1;
    for (index, reference) in applied.iter().enumerate() {
        send(reversal_fact(&signer, reference, after, index), "POSTED").await?;
        after += 1;
        send(reversal_fact(&signer, reference, after, index), "DUPLICATE").await?;
        after += 1;
    }
    position(1).await?;
    let refund = signed_fact(&signer, after, 1, |f| {
        f["money"]["amount"] = json!("0.01");
        f["economicDate"] = json!("2026-04-10");
        f["cursorSeq"] = json!((after + 1).to_string())
    });
    send(refund, "POSTED").await?;
    position(0).await?;
    after += 1;
    let card_ref = &refs[1]["sourceFactRef"];
    for index in [8, 7] {
        let payload = signed_fact(&signer, after, index, |f| {
            f["originalFactRef"] = card_ref.clone();
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
            f["money"]["amount"] = json!("1.22");
            f["cursorSeq"] = json!((after + 1).to_string());
        });
        send(payload, "POSTED").await?;
        after += 1;
    }
    let rest = sqlx::query_as::<_, (i64, i64)>(
        "SELECT i.open_amount_minor,a.open_vat_minor FROM fin_open_item i
         JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
         WHERE i.org_id=$1 AND i.item_kind='AR_ADVANCE' AND i.orig_amount_minor=122",
    )
    .bind(&org)
    .fetch_one(&owner)
    .await?;
    assert_eq!(rest, (0, 0));
    let corrections = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM ru_vat_sales_book WHERE org_id=$1 AND corrects_row_id IS NOT NULL
         AND sales_gross_minor=-122 AND vat_22_minor=-22",
    )
    .bind(&org)
    .fetch_one(&owner)
    .await?;
    assert_eq!(corrections, 1);
    Ok(())
}

#[tokio::test]
async fn delivery_authority_precedes_postgres_receipts_and_pool_access() {
    use aifina_store_sqlite::adapters::finbridge::service::{CONFIRM, RETAIN, WAKEUP};
    let bus = PgCommandBus::new(Arc::new(PlacementRouter::new_empty()), Arc::default());
    let ctx = TenantCtx {
        org_id: aifina_core::OrgId::generate(),
        tenant_id: aifina_core::TenantId::generate(),
        actor_id: aifina_core::ActorId::generate(),
        session_id: aifina_core::SessionId::generate(),
        correlation_id: aifina_core::CommandReceiptId::generate(),
        actor_kind: ActorKind::Service,
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    for key in [WAKEUP, INGEST, CONFIRM, RETAIN] {
        let cmd = CommandEnvelope {
            command_key: key.into(),
            idempotency_key: "repeat-delivery-key".into(),
            payload: json!({"verified":true}),
        };
        assert_eq!(bus.dispatch(&ctx, cmd).await.unwrap_err().status, 403);
    }
    let svc = service(&ctx, &SigningKey::from_bytes(&[13; 32]));
    let mut other = ctx.clone();
    other.tenant_id = aifina_core::TenantId::generate();
    assert_eq!(
        svc.dispatch(&bus, &other, CONFIRM, json!({}))
            .await
            .unwrap_err()
            .status,
        403
    );
    assert!(
        svc.confirm(&bus, &ctx, 1, "{}".into(), String::new())
            .await
            .is_err()
    );
}

async fn accounting_case(name: &'static str, case: Case) -> TestResult {
    let host = Host::fresh(name).await?;
    matrix::exercise(
        &SettlementSetup,
        &FixtureDb::new(&host.owner, &host.ctx),
        &host.bus,
        &host.query,
        host.ctx.clone(),
        case,
    )
    .await
}

#[tokio::test]
#[ignore = "PASS-2 requires a fresh PG19 database and owner/runtime pools"]
async fn signed_bus_accounting_matrix_osno() -> TestResult {
    let [accounting, closed_quarter] = matrix::OSNO_CASES;
    accounting_case("accounting", accounting).await?;
    accounting_case("closed_quarter", closed_quarter).await?;
    accounting_case("checkpoint", Case::Checkpoint).await
}

#[tokio::test]
#[ignore = "PASS-2 requires a fresh PG19 database and owner/runtime pools"]
async fn signed_bus_accounting_matrix_usn() -> TestResult {
    accounting_case("simplified", Case::Usn).await
}

#[tokio::test]
#[ignore = "PASS-2 requires PG19 owner/runtime pools"]
async fn retained_signed_collection_on_postgres_bus() -> TestResult {
    let mut host = Host::fresh("retained").await?;
    host.ctx.actor_kind = ActorKind::Service;
    host.ctx.active_role_id = "chief_accountant".into();
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&host.ctx, &key);
    retained::exercise(
        &FixtureDb::new(&host.owner, &host.ctx),
        &svc,
        &key,
        &host.ctx,
        &host.bus,
        &host.query,
    )
    .await?;
    let Host {
        owner,
        ctx,
        bus,
        query,
        ..
    } = host.reopen().await?;
    let mut collection = svc
        .inspect(&query, &ctx, json!({"retained":true}))
        .await?
        .data["collection"]
        .clone();
    collection["after"] = json!(2);
    let grant = jcs_sha256_hex(&(
        &ctx.actor_id,
        &ctx.active_role_id,
        &ctx.visible_direction_ids,
        ctx.read_sensitive,
    ))?;
    let payload = json!({"kind":"collection","grant":grant,"collection":collection,"index":1});
    let slot = retained::old_key(&ctx, &svc, &json!({"previous":4}))?;
    let hash = jcs_sha256_hex(&json!({"commandKey":INGEST,"orgId":ctx.org_id,"payload":payload}))?;
    let result = canonicalize_jcs_string(
        &json!({"aggregateId":ctx.org_id,"outcome":"REFUSED_GL_RANGE","evidence":payload}),
    )?;
    let id = aifina_core::CommandReceiptId::generate();
    sqlx::query("INSERT INTO cmd_receipt(id,org_id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'COMPLETED',201,$6,1,1)")
        .bind(id.as_str()).bind(ctx.org_id.as_str()).bind(INGEST).bind(slot).bind(hash).bind(result).execute(&owner).await?;
    let cached = svc.dispatch(&bus, &ctx, INGEST, payload).await?;
    assert!(cached.idempotency_replayed);
    assert_eq!(cached.cmd_receipt_id, id);
    let replacement = retained::page(&svc, &key, 4, &[retained::member(&key, 19, false)]);
    assert_eq!(
        svc.dispatch(
            &bus,
            &ctx,
            INGEST,
            json!({"kind":"collection","collection":replacement,"index":0})
        )
        .await
        .unwrap_err()
        .status,
        409
    );
    Ok(())
}
