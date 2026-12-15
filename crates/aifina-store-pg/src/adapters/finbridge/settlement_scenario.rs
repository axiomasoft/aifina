//! Signed settlement uses the application pool for bus calls and the owner for evidence.
use crate::{journal_host, licensing::seat_lease_repo::with_seat_grant, metadata_database};
mod clearing;
#[path = "../../../tests/support/finbridge_host.rs"]
mod finbridge_host;
#[path = "../../../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
mod matrix_restart;
#[path = "../../../tests/support/signed_setup.rs"]
mod signed_setup;
use crate::{PgCommandBus, PlacementRouter};
use aifina_core::{ActorKind, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{Case, facts::*, matrix, retained, service},
    service::INGEST,
};
use aifina_testkit::finbridge::SettlementSetup;
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use std::sync::Arc;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn signed_settlement_through_pg_command_bus() -> TestResult {
    let (host, pack, at) = signed_setup::seed("signed_settlement", Case::Osno).await?;
    with_seat_grant(
        Some(signed_setup::seat(&host).await?),
        settlement(host, pack, at),
    )
    .await
}

async fn settlement(host: Host, pack: String, at: i64) -> TestResult {
    let ctx = TenantCtx {
        actor_kind: ActorKind::Service,
        ..host.ctx.clone()
    };
    let org = ctx.org_id.to_string();
    let signer = SigningKey::from_bytes(&[13; 32]);
    let service = service(&ctx, &signer);
    let send = async |payload: Value, expected: &str| -> TestResult {
        let mut request = ctx.clone();
        request.correlation_id = aifina_core::CommandReceiptId::generate();
        let receipt = service
            .dispatch(&host.bus, &request, INGEST, payload)
            .await?;
        assert_eq!(receipt.status_code, 201);
        assert!(!receipt.idempotency_replayed);
        assert_eq!(receipt.data["outcome"], expected);
        Ok(())
    };
    let (small, card, refs) = clearing::captures(&signer);
    let position = async |gross: i64| -> TestResult {
        let row: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT i.orig_amount_minor,i.open_amount_minor,i.orig_vat_minor,i.open_vat_minor
             FROM fin_open_item i JOIN ru_vat_advance_ledger a
               ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.open_vat_minor=i.open_vat_minor
             WHERE i.org_id=$1 AND i.item_kind='AR_ADVANCE' AND i.orig_amount_minor=1",
        )
        .bind(&org)
        .fetch_one(&host.owner)
        .await?;
        assert_eq!(row, (1, gross, 0, 0));
        Ok(())
    };
    send(small, "POSTED").await?;
    position(1).await?;
    send(card, "POSTED").await?;
    let shipment = invoice_fact(&signer, true, true, &refs, 10403, false);
    let ship = source(&shipment);
    send(shipment, "POSTED").await?;
    clearing::supersede(&host, &pack, at).await?;
    let mut after = 10404;
    let mut applied = Vec::new();
    for index in 0..2 {
        let fact = allocation_fact(&signer, &refs, &ship, after, index);
        applied.push(source(&fact));
        send(fact, "POSTED").await?;
        after += 1;
    }
    position(0).await?;
    let deductions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ru_vat_purchase_book WHERE org_id=$1 AND deductible_vat_minor=22
         AND kvo_code='22' AND col_7a_shipment_sf_ref='SHIP-1 от 2026-04-05'",
    )
    .bind(&org)
    .fetch_one(&host.owner)
    .await?;
    assert_eq!(deductions, 1);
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
            f["originalFactRef"] = json!(card_ref);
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
    .fetch_one(&host.owner)
    .await?;
    assert_eq!(rest, (0, 0));
    let corrections = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM ru_vat_sales_book WHERE org_id=$1 AND corrects_row_id IS NOT NULL
         AND sales_gross_minor=-122 AND vat_22_minor=-22",
    )
    .bind(&org)
    .fetch_one(&host.owner)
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
    let host = signed_setup::licensed(Host::fresh(name).await?)?;
    licensed_bus::activate_license(&host.bus, &host.ctx, 1).await?;
    with_seat_grant(
        Some(signed_setup::seat(&host).await?),
        accounting(host, case),
    )
    .await
}

async fn accounting(host: Host, case: Case) -> TestResult {
    let bus = matrix_restart::MatrixBus {
        setup: signed_setup::SetupBus(&host.bus),
        refusals: Default::default(),
    };
    matrix::exercise(
        &SettlementSetup,
        &matrix_restart::MatrixDb(FixtureDb::new(&host.owner, &host.ctx)),
        &bus,
        &host.query,
        host.ctx.clone(),
        case,
    )
    .await?;
    bus.check(case)?;
    matrix_restart::verify(host, case).await
}

#[tokio::test]
async fn signed_bus_accounting_matrix_osno() -> TestResult {
    let [accounting, closed_quarter] = matrix::OSNO_CASES;
    let (main, credits, checkpoint) = tokio::join!(
        Box::pin(accounting_case("accounting", accounting)),
        Box::pin(accounting_case("closed_quarter", closed_quarter)),
        Box::pin(accounting_case("checkpoint", Case::Checkpoint)),
    );
    main?;
    credits?;
    checkpoint
}

#[tokio::test]
async fn signed_bus_accounting_matrix_usn() -> TestResult {
    accounting_case("simplified", Case::Usn).await
}

#[tokio::test]
async fn retained_signed_collection_on_postgres_bus() -> TestResult {
    let host = signed_setup::licensed(Host::fresh("retained").await?)?;
    licensed_bus::activate_license(&host.bus, &host.ctx, 1).await?;
    with_seat_grant(Some(signed_setup::seat(&host).await?), retained_case(host)).await
}

async fn retained_case(mut host: Host) -> TestResult {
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
    drop(svc);
    let Host {
        runtime,
        ctx,
        bus,
        query,
        ..
    } = host.reopen().await?;
    let svc = service(&ctx, &key);
    let facts = [
        retained::member(&key, 4, false),
        retained::member(&key, 8, true),
        retained::member(&key, 19, false),
    ];
    let mut collection = json!(retained::page(&svc, &key, 2, &facts));
    let saved = svc
        .inspect(&query, &ctx, json!({"retained":true}))
        .await?
        .data;
    assert_eq!(saved["index"], 1);
    assert_eq!(saved["collection"]["body"], collection["body"]);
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
    let prologue = crate::TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)?;
    let mut tx = crate::begin_write_tx(&runtime, &prologue).await?;
    sqlx::query("INSERT INTO cmd_receipt(id,org_id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'COMPLETED',201,$6,1,1)")
        .bind(id.as_str()).bind(ctx.org_id.as_str()).bind(INGEST).bind(slot).bind(hash).bind(result).execute(tx.conn()).await?;
    tx.commit().await?;
    let cached = svc.dispatch(&bus, &ctx, INGEST, payload).await?;
    assert!(cached.idempotency_replayed);
    assert_eq!(cached.cmd_receipt_id, id);
    assert_eq!(cached.status_code, 201);
    assert_eq!(cached.data["outcome"], "REFUSED_GL_RANGE");
    let replacement = retained::page(&svc, &key, 4, &[retained::member(&key, 19, false)]);
    let error = svc
        .dispatch(
            &bus,
            &ctx,
            INGEST,
            json!({"kind":"collection","collection":replacement,"index":0}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (error.status, error.code.as_str()),
        (409, "axioma.idempotency.fingerprint_mismatch")
    );
    Ok(())
}
