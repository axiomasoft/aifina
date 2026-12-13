use super::*;
use aifina_api::wire::{JtiReplayStore, WireSignatureInput, verify_axioma_wire_signature};
use std::collections::BTreeSet;

const KEY: &str = "invoice-replica-key";
pub(super) const ID: &str = "doc_00000000000000000000000001";
pub(super) fn form() -> Result<Value> {
    let mut body: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let doc = &mut body["document"];
    doc["header"]["economic_date"] = json!("2026-04-20");
    doc["header"]["doc_signed_on"] = json!("2026-04-20");
    doc["lines"][0]["price_scaled_11"] = json!("38114754000000000");
    for path in ["/header/totals", "/lines/0/totals"] {
        let totals = doc.pointer_mut(path).ok_or("invoice totals")?;
        totals["net"]["minor"] = json!("76229508");
        totals["vat"]["minor"] = json!("16770492");
        totals["gross"]["minor"] = json!("93000000");
    }
    doc["advance_invoices"][0]["invoice_number"] = json!("АВ-418");
    doc["advance_invoices"][0]["invoice_date"] = json!("2026-04-05");
    Ok(body)
}
pub(super) async fn create(f: &Cluster) -> Result<Reply> {
    let mut replies = f
        .race(LIST, KEY, &form()?, [token(|_| {})?, token(|_| {})?])
        .await?;
    replies.sort_by_key(|r| (r.status, r.replayed));
    let [a, b] = replies;
    a.check(201, "");
    assert!(!a.replayed);
    assert_eq!(a.value["data"]["invoiceId"], ID);
    a.receipt()?;
    if b.status == 201 {
        assert!(b.replayed);
        assert_eq!(a.receipt()?, b.receipt()?);
    } else {
        assert!(f.host.is_none());
        b.check(409, "aifina.idempotency.command_in_progress");
    }
    Ok(a)
}
pub(super) async fn replay(f: &Cluster, original: &Reply) -> Result {
    let mut body = form()?;
    let saved = f.b.call(LIST, KEY, &body).await?;
    saved.check(201, "");
    assert!(saved.replayed);
    assert_eq!(saved.value, original.value);
    body["renderData"]["form"] = json!("invoice");
    // LocalDeals explicitly sets 409. The PG HTTP tuple guard uses the catalog's 422.
    let conflict = if f.host.is_some() { 409 } else { 422 };
    f.a.call(LIST, KEY, &body)
        .await?
        .check(conflict, "aifina.idempotency.fingerprint_mismatch");
    let foreign = LIST.replace("da/invoices", "db/invoices");
    f.a.call(&foreign, KEY, &body)
        .await?
        .check(404, "aifina.resource.not_found");
    f.a.state.authz.with_lock(|a| {
        a.direction_scopes.clear();
        Ok(())
    })?;
    f.a.call(LIST, KEY, &body)
        .await?
        .check(404, "aifina.resource.not_found");
    let hidden = f.a.call(LIST, "", &Value::Null).await?;
    hidden.check(200, "");
    assert_eq!(hidden.value["data"]["invoices"], json!([]));
    f.a.state.authz.with_lock(|a| {
        a.direction_scopes
            .insert((ORG.into(), USER.into()), vec![DIR.into()]);
        Ok(())
    })?;
    let rows=f.rows(&format!("SELECT r.id||'/'||l.external_id FROM cmd_receipt r JOIN doc_primary_header d ON d.org_id=r.org_id JOIN ext_identity_link l ON l.org_id=d.org_id AND l.internal_id=d.id WHERE r.org_id='{ORG}' AND r.idempotency_key='{KEY}' AND l.entity_kind='deal_document' AND l.external_system='EXT_DEALS'")).await?;
    assert_eq!(rows, [format!("{}/{DEAL}/{ID}", original.receipt()?)]);
    Ok(())
}

use aifina_store_sqlite::engines::regimes::AusnOutboxRelayStore;
use local::ru_regimes::SqliteAusnOutboxRelay;
use pg::adapters::ru_regimes::PgAusnOutboxRelay;

pub(super) async fn delivery(
    f: &Cluster,
    received: &mut BTreeSet<(String, String)>,
    ack: bool,
) -> Result {
    const TOPIC: &str = "sibling.deal.create_invoice";
    let c = ctx()?;
    let events = if let Some(h) = &f.host {
        let org = c.org_id.clone();
        h.with_reader(move |conn| {
            use futures_util::FutureExt;
            Ok(SqliteAusnOutboxRelay::new(conn)
                .load_pending_events(&org, TOPIC)
                .now_or_never())
        })
        .await?
        .ok_or("synchronous SQLite read yielded")??
    } else {
        PgAusnOutboxRelay::new(f.router()?, &f.a.state.admission_control, &c)
            .load_pending_events(&c.org_id, TOPIC)
            .await?
    };
    let [event] = events.as_slice() else {
        return Err(format!("expected one pending invoice, got {}", events.len()).into());
    };
    assert_eq!(event.org_id, c.org_id);
    assert_eq!(event.topic, TOPIC);
    let bytes = event.payload_jcs.as_bytes();
    let payload: Value = serde_json::from_slice(bytes)?;
    assert_eq!(bytes, canonicalize_jcs_bytes(&payload)?);
    let key = SigningKey::from_bytes(&[18; 32]);
    let nonce = CommandReceiptId::generate();
    let input = WireSignatureInput {
        method: "POST",
        target: "/invoices",
        timestamp_secs: NOW,
        nonce: nonce.as_str(),
        jcs_body: bytes,
    };
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "X-Axioma-Wire-Signature",
        input.header_value("sender", &key).parse()?,
    );
    let keys = [("sender".into(), key.verifying_key())].into();
    let store = JtiReplayStore::default();
    let verify = |body: &[u8]| {
        verify_axioma_wire_signature(&headers, "POST", "/invoices", body, &keys, &store, NOW)
    };
    let error = verify(b"{}").err().ok_or("tampered delivery verified")?;
    assert_eq!(
        (error.status, error.code.as_str()),
        (401, "aifina.auth.unauthenticated")
    );
    verify(bytes)?;
    let invoice = payload["invoiceId"]
        .as_str()
        .or_else(|| payload["document"]["header"]["id"].as_str())
        .ok_or("invoice id")?;
    assert_eq!(invoice, ID);
    assert_eq!(
        received.insert((
            event.event_id.to_string(),
            aifina_core::jcs_sha256_hex(&payload)?
        )),
        !ack
    );
    if ack {
        if let Some(h) = &f.host {
            let tx = h.begin_immediate_write().await?;
            SqliteAusnOutboxRelay::new(tx.conn()?)
                .mark_event_sent(&c.org_id, &event.event_id)
                .await?;
            tx.commit()?;
        } else {
            PgAusnOutboxRelay::new(f.router()?, &f.a.state.admission_control, &c)
                .mark_event_sent(&c.org_id, &event.event_id)
                .await?;
        }
        assert_eq!(
            f.rows(&format!(
                "SELECT status FROM sys_outbox WHERE org_id='{ORG}' AND topic='{TOPIC}'"
            ))
            .await?,
            ["SENT"]
        );
    }
    Ok(())
}

pub(super) async fn pages(f: &Cluster) -> Result {
    let mut expected = BTreeSet::from([ID.to_owned()]);
    for n in 10..61 {
        let mut doc = form()?;
        for (path, prefix) in [
            ("/document/header/id", "doc"),
            ("/document/lines/0/id", "lin"),
            ("/document/lines/0/traces/0/id", "trc"),
            ("/document/advance_invoices/0/id", "lnk"),
        ] {
            *doc.pointer_mut(path).ok_or("fixture")? = json!(format!("{prefix}_{n:026}"));
        }
        let r =
            f.a.call(LIST, &format!("page-invoice-key-{n}"), &doc)
                .await?;
        r.check(201, "");
        expected.insert(format!("doc_{n:026}"));
    }
    let first = f.a.call(LIST, "", &Value::Null).await?;
    first.check(200, "");
    let cursor = "doc_00000000000000000000000058";
    assert_eq!(first.value["meta"]["nextCursor"], cursor);
    let next = format!("{LIST}?cursor={cursor}");
    f.b.call(&next, "", &Value::Null).await?.check(200, "");
    let mut ids = BTreeSet::new();
    for (path, size) in [(LIST, 50), (next.as_str(), 2)] {
        let r = f.b.call(path, "", &Value::Null).await?;
        r.check(200, "");
        let rows = r.value["data"]["invoices"].as_array().ok_or("rows")?;
        assert_eq!(rows.len(), size);
        for row in rows {
            assert_eq!(
                row["totalGross"],
                json!({"minor":"93000000","currency":"RUB"})
            );
            assert_eq!(row["vat"]["minor"], "16770492");
            assert_eq!(row["paid"]["minor"], "0");
            assert_eq!(row["status"], "DRAFT");
            assert!(ids.insert(row["invoiceId"].as_str().ok_or("id")?.to_owned()));
        }
    }
    assert_eq!(ids, expected);
    Ok(())
}

use aifina_testkit::{
    document_scenario::Call,
    vat_scenario::fixtures::{self, BUYER_CONTRACT, BUYER_PARTY, DOC_ADV_2026, DOC_SHP_2026},
};

async fn write(f: &Cluster, call: Call, now: i64) -> Result<Value> {
    let mut c = ctx()?;
    let Call {
        key,
        idempotency,
        body,
    } = call;
    if key == "tax.install_pack" {
        c.active_role_id = "org_admin".into();
    }
    if let Some(h) = &f.host {
        let tx = h.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let raw = if key.starts_with("coa.") {
            local::coa::dispatch(conn, &c, key, &body, now)?.ok_or("chart")?
        } else if key.starts_with("ru.vat.") {
            local::ru_vat::command(conn, &c, key, &body, &idempotency, now)?.ok_or("VAT")?
        } else {
            local::tax::command(conn, &c, key, &body, &idempotency, now)?
        };
        tx.commit()?;
        Ok(serde_json::from_str(&raw)?)
    } else {
        let proof = aifina_ports::HumanActorProof {
            actor_user_id: c.actor_id.clone(),
            session_id: c.session_id.clone(),
            proof_token: "sibling-books".into(),
            issued_at_epoch_seconds: jiff::Timestamp::now().as_second(),
            max_age_seconds: 300,
        };
        f.a.state.register_human_actor_proof(proof.clone());
        let receipt = aifina_api::authz_cqrs::with_human_proof_ctx(
            Some(proof),
            f.a.state.command_bus.dispatch(
                &c,
                aifina_ports::CommandEnvelope {
                    command_key: key.into(),
                    idempotency_key: idempotency,
                    payload: body,
                },
            ),
        )
        .await?;
        Ok(receipt.data)
    }
}

pub(super) async fn books(f: &Cluster) -> Result {
    // Only the release envelope uses the host clock, matching the PG installer's freshness check.
    let now = jiff::Timestamp::now();
    let rel = fixtures::build_ru_vat_release(now.as_second())?;
    let seed = fixtures::seed_ru_vat_sql(&ctx()?.org_id, &rel, f.host.is_none())?;
    let (_, parents) = seed
        .split_once("INSERT INTO tax_jurisdiction")
        .ok_or("tax seed")?;
    let (parents, _) = parents
        .split_once("INSERT INTO fin_account(")
        .ok_or("accounts")?;
    let sql=format!("INSERT INTO tax_jurisdiction{parents}
 INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) VALUES
 ('{DOC_ADV_2026}','{ORG}',1000,'vat_advance_22','АВ-418',1000,'2026-04-05','POSTED','RUB',45000000,8114754,'manual','{{}}',1000,'operator',1),
 ('{DOC_SHP_2026}','{ORG}',1000,'vat_shipment_22','УПД-418',1000,'2026-04-20','POSTED','RUB',76229508,16770492,'manual','{{}}',1000,'operator',1);");
    f.fixture(&sql).await?;
    let send = async |call: Call| -> Result<Value> {
        let key = call.key;
        write(f, call, now.as_millisecond())
            .await
            .map_err(|e| format!("{key}: {e}").into())
    };
    for (tag, profile) in [
        (
            "statutory",
            include_str!("../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),
        ),
        (
            "management",
            include_str!("../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json"),
        ),
    ] {
        send(Call::new(
            "coa.profile.bootstrap",
            tag,
            json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2024-01-01"}),
        ))
        .await?;
    }
    send(Call::new("tax.install_pack", "install", rel.request)).await?;
    let unit=send(Call::new("tax.provision_filing_unit","unit",json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}))).await?;
    let fu = unit["aggregateId"].as_str().ok_or("filing unit")?;
    let advance=send(Call::new("ru.vat.advance.open","advance",json!({"filingUnitId":fu,"sourceDocId":DOC_ADV_2026,"buyerPartyId":BUYER_PARTY,"contractId":BUYER_CONTRACT,"invoiceKind":"ADVANCE_ASCHF","number":"АВ-418","kvoCode":"02"}))).await?;
    let id = advance["aggregateId"].as_str().ok_or("advance invoice")?;
    send(Call::new("ru.vat.advance.clear","shipment",json!({"filingUnitId":fu,"sourceDocId":DOC_SHP_2026,"buyerPartyId":BUYER_PARTY,"contractId":BUYER_CONTRACT,"shipmentSfNo":"УПД-418","salesKvo":"01","advanceDeductionKvo":"22","clearedAdvances":[{"advanceInvoiceId":id,"clearVat":{"minor":"8114754","currency":"RUB"}}]}))).await?;
    verify_books(f).await
}
pub(super) async fn verify_books(f: &Cluster) -> Result {
    let sql=format!("SELECT s.kvo_code||':'||i.invoice_kind||':'||i.currency_code||':'||i.net_minor||':'||i.vat_minor||':'||s.sales_gross_minor||':'||COALESCE(s.col_11a_advance_sf_line5b,'')
 FROM ru_vat_sales_book s JOIN ru_vat_invoice i ON i.id=s.vat_invoice_id AND i.org_id=s.org_id WHERE s.org_id='{ORG}'
 UNION ALL SELECT kvo_code||':'||currency_code||':'||deductible_vat_minor||':'||col_7a_shipment_sf_ref FROM ru_vat_purchase_book WHERE org_id='{ORG}'
 UNION ALL SELECT h.primary_kind||':'||h.currency_code||':'||h.net_minor||':'||h.vat_minor||':'||h.gross_minor||':'||a.invoice_number||':'||a.invoice_date
 FROM doc_primary_header h JOIN doc_advance_invoice_link a ON a.org_id=h.org_id AND a.document_id=h.id WHERE h.org_id='{ORG}' AND h.id='{ID}' ORDER BY 1");
    assert_eq!(
        f.rows(&sql).await?,
        [
            "01:SHIPMENT_UPD1:RUB:76229508:16770492:93000000:АВ-418 от 2026-04-05",
            "02:ADVANCE_ASCHF:RUB:36885246:8114754:45000000:",
            "22:RUB:8114754:УПД-418 от 2026-04-20",
            "UPD_503:RUB:76229508:16770492:93000000:АВ-418:2026-04-05"
        ]
    );
    Ok(())
}

pub(super) async fn settlement(f: &Cluster) -> Result {
    use aifina_ports::{QueryRequest, SemanticQuery};
    use local::scenario::sibling::{LocalSaga, SETTLEMENT};
    let mut c = ctx()?;
    for scope in ["*", ""] {
        c.visible_direction_ids = scope.into();
        let request = QueryRequest {
            view_key: SETTLEMENT.into(),
            filters: json!({"dealUuid":DEAL}),
            cursor: None,
            limit: 50,
        };
        let read = async {
            if let Some(h) = &f.host {
                LocalSaga(h, NOW * 1000).execute(&c, request).await
            } else {
                f.b.state.semantic_query.execute(&c, request).await
            }
        };
        let data = local::sibling::with_system("EXT_DEALS".into(), read)
            .await?
            .data;
        if scope.is_empty() {
            assert_eq!(data, json!({"invoices":[],"paymentEvents":[]}));
        } else {
            assert_eq!(
                data["invoices"],
                json!([{"invoiceId":ID,"balance":{"currency":"RUB","minor":"93000000"},"paid":{"currency":"RUB","minor":"0"}}])
            );
            assert_eq!(data["paymentEvents"].as_array().ok_or("stream")?.len(), 1);
            assert_eq!(
                data["paymentEvents"][0]["event"]["coveredUeMinor"],
                "500000"
            );
        }
    }
    Ok(())
}
