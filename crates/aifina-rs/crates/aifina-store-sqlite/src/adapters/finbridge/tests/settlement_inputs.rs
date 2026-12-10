use super::{
    Arc, BTreeMap, Engine, Service, Signer, SigningKey, SubscriptionSource, TrustedSource,
    URL_SAFE_NO_PAD, Value, canonicalize_jcs_string, jcs_sha256_hex, json,
};
pub(super) fn delivery(key: &SigningKey, after: i64, edit: impl FnOnce(&mut Value)) -> Value {
    signed_fact(key, after, 0, edit)
}

pub(super) fn signed_fact(
    key: &SigningKey,
    after: i64,
    index: usize,
    edit: impl FnOnce(&mut Value),
) -> Value {
    let line = include_str!("subledger_facts.txt")
        .lines()
        .filter(|line| line.starts_with('{'))
        .nth(index)
        .unwrap();
    let mut body: Value = serde_json::from_str(line).unwrap();
    body.as_object_mut().unwrap().remove("digest");
    edit(&mut body);
    body["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&body).unwrap()));
    signed_payload(key, after, &body)
}

pub(super) fn signed_payload(key: &SigningKey, after: i64, body: &Value) -> Value {
    let body = canonicalize_jcs_string(body).unwrap();
    let sig = URL_SAFE_NO_PAD.encode(key.sign(body.as_bytes()).to_bytes());
    json!({"kind":"single","after":after.to_string(),"body":body,"signature":format!("ed25519;kid=billing;sig={sig}")})
}

pub(super) fn service(ctx: &aifina_core::TenantCtx, signer: &SigningKey) -> Arc<Service> {
    Arc::new(Service {
        admission: aifina_store_sqlite::adapters::finbridge::service::Admission::historical_fixture(
        ),
        checkpoint_route: Some(super::CheckpointRoute {
            origin: "https://subledger.test".into(),
            pin: "ab".repeat(32),
            kid: "billing".into(),
            key: SigningKey::from_bytes(&[1; 32]).verifying_key(),
            opening: None,
            earliest_date: "2026-01-01".parse().unwrap(),
            currencies: [aifina_core::CurrencyCode::RUB].into(),
        }),
        awaiting_storage: Default::default(),
        actor: ctx.actor_id.clone(),
        role: ctx.active_role_id.clone(),
        vat_rules: BTreeMap::from([(
            "STANDARD_TAXABLE".into(),
            BTreeMap::from([
                (
                    "ru.vat.20_120.advance.pre2026".into(),
                    vec![
                        "VAT_20_120_ARCHIVE_2025".into(),
                        "VAT_20_ARCHIVE_2025".into(),
                    ],
                ),
                (
                    "ru.vat.22_122.advance".into(),
                    vec!["VAT_22_122".into(), "VAT_22".into()],
                ),
            ]),
        )]),
        simplified_tax: false,
        source: SubscriptionSource {
            profile:
                aifina_store_sqlite::adapters::finbridge::service::FinBridgeProducerProfile::generic(
                ),
            tenant_id: ctx.tenant_id.clone(),
            tenant_ref: "tenant".into(),
            subscriber_ref: "accounting".into(),
            source: TrustedSource {
                org_id: ctx.org_id.clone(),
                installation_ref: "inst_cloud_ru1".into(),
                environment: "prod".into(),
                seller_ref: "seller_example_ooo".into(),
                keys: BTreeMap::from([("billing".into(), signer.verifying_key())]),
            },
        },
    })
}

pub(super) fn source(payload: &Value) -> String {
    serde_json::from_str::<Value>(payload["body"].as_str().unwrap()).unwrap()["sourceFactRef"]
        .as_str()
        .unwrap()
        .into()
}
pub(super) fn change_identity(f: &mut Value, aggregate: &str) {
    f["aggregateRef"] = json!(aggregate);
    let mut fields = serde_json::Map::new();
    for key in [
        "aggregateRef",
        "environment",
        "factType",
        "installationRef",
        "revision",
        "sellerRef",
    ] {
        fields.insert(key.into(), f[key].clone());
    }
    f["sourceFactRef"] = json!(format!("sha256:{}", jcs_sha256_hex(&fields).unwrap()));
}

pub(super) fn second_capture(signer: &SigningKey, after: i64) -> Value {
    signed_fact(signer, after, 0, |f| {
        change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J1");
        f["money"]["amount"] = json!("1.22");
        f["settlementChannel"] = json!("card_acquiring");
        f["externalLegalDocId"] = json!("9007199254741206");
        f["economicDate"] = json!("2026-04-03");
        f["cursorSeq"] = json!("10403");
    })
}
pub(super) fn invoice_fact(
    signer: &SigningKey,
    mixed: bool,
    deferred: bool,
    refs: &[Value],
    after: i64,
    changed: bool,
) -> Value {
    signed_fact(signer, after, 2, |f| {
        f["cursorSeq"] = json!((after + 1).to_string());
        f["settledAdvanceRefs"] = json!(refs);
        f["advancePaymentRefs"] =
            json!(refs.iter().map(|r| &r["sourceFactRef"]).collect::<Vec<_>>());
        f["taxContext"]["vatRateCode"] = json!("VAT_22");
        f["money"]["amount"] = json!(if mixed { "1.23" } else { "0.01" });
        if !deferred {
            f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
            f["servicePeriod"] = Value::Null;
        }
        if changed {
            f["settledAdvanceRefs"][0]["vatRateCode"] = json!("VAT_7_107");
        } else if after > 10405 {
            f["settledAdvanceRefs"].as_array_mut().unwrap().reverse();
        }
    })
}
pub(super) fn allocation_fact(
    signer: &SigningKey,
    refs: &[Value],
    invoice_ref: &str,
    after: i64,
    index: usize,
) -> Value {
    signed_fact(signer, after, 5, |f| {
        if index > 0 {
            change_identity(f, "alloc_01JEF962K6L7M8N9P0Q1R2S3T8")
        }
        f["cursorSeq"] = json!((after + 1).to_string());
        f["originalFactRef"] = json!(invoice_ref);
        f["advancePaymentRefs"] = json!([refs[index]["sourceFactRef"]]);
        f["money"]["amount"] = json!(if index == 0 { "0.01" } else { "1.22" });
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    })
}
pub(super) fn reversal_fact(
    signer: &SigningKey,
    original: &str,
    after: i64,
    index: usize,
) -> Value {
    signed_fact(signer, after, 6, |f| {
        if index != 0 {
            change_identity(f, "allocrev_01JEF963K6L7M8N9P0Q1R2S3T9")
        }
        f["cursorSeq"] = json!((after + 1).to_string());
        f["originalFactRef"] = json!(original);
        f["money"]["amount"] = json!(if index == 0 { "0.01" } else { "1.22" });
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    })
}
type DocumentTerms = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    i64,
    i64,
);
pub(super) fn documents(mixed: bool) -> Vec<(aifina_core::DocumentId, DocumentTerms)> {
    let mut rows: Vec<DocumentTerms> =
        serde_json::from_str(include_str!("settlement_documents.json")).unwrap();
    if !mixed {
        let shipment = &mut rows[0];
        shipment.4 = 1;
        shipment.5 = 0;
    }
    rows.into_iter()
        .map(|terms| (aifina_core::DocumentId::generate(), terms))
        .collect()
}
pub(super) async fn configure(
    bus: &dyn aifina_ports::CommandBus,
    ctx: &aifina_core::TenantCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let management = include_str!("../../../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");
    configure_chart(bus, ctx, management).await
}

pub(super) async fn configure_chart(
    bus: &dyn aifina_ports::CommandBus,
    ctx: &aifina_core::TenantCtx,
    management: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let accounts: Value = serde_json::from_str(include_str!("settlement_accounts.json"))?;
    let profile = |jcs: &str| json!({"profileJcs":jcs,"currency":"RUB","effectiveOn":"2025-01-01"});
    let statutory =
        include_str!("../../../../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
    let roles = json!({"effectiveOn":"2025-01-01","accounts":accounts});
    let article = json!({"id":"art_01J00000000000000000000002","name":"Services","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false});
    let direction = json!({"id":"dir_01J00000000000000000000002","name":"Services"});
    for (key, payload) in [
        ("coa.profile.bootstrap", profile(statutory)),
        ("coa.profile.bootstrap", profile(management)),
        ("settlement.accounts.configure", roles),
        ("org.direction.create", direction),
        ("org.article.create", article),
    ] {
        let mut request = ctx.clone();
        request.correlation_id = aifina_core::CommandReceiptId::generate();
        bus.dispatch(
            &request,
            aifina_ports::CommandEnvelope {
                command_key: key.into(),
                idempotency_key: jcs_sha256_hex(&(key, &payload))?,
                payload,
            },
        )
        .await?;
    }
    Ok(())
}
