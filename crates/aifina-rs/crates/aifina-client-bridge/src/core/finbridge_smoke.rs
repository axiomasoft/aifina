//! Exercise internal service admission on the actual encrypted native command and read ports.
#[path = "finbridge_capture_checks.rs"]
mod capture_checks;
use super::journal_host::initialize;
use crate::adapters::NativeSemanticQuery;
use aifina_core::{ActorKind, CommandReceiptId, TenantId, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_store_sqlite::adapters::finbridge::service::{
    INGEST, REPLAY, Service, SubscriptionSource, TrustedSource,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

fn delivery(key: &SigningKey, after: i64, edit: impl FnOnce(&mut Value)) -> Value {
    signed_fact(key, after, 0, edit)
}

fn signed_fact(key: &SigningKey, after: i64, index: usize, edit: impl FnOnce(&mut Value)) -> Value {
    let line = include_str!("../../../aifina-bridges/src/finbridge/signed_facts.txt")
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

fn signed_payload(key: &SigningKey, after: i64, body: &Value) -> Value {
    let body = canonicalize_jcs_string(body).unwrap();
    let sig = URL_SAFE_NO_PAD.encode(key.sign(body.as_bytes()).to_bytes());
    json!({"kind":"single","after":after,"body":body,"signature":format!("ed25519;kid=billing;sig={sig}")})
}

#[tokio::test]
async fn authenticated_native_delivery_quarantine_replay_and_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    let (_temp, _, _, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let mut ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    ctx.actor_kind = ActorKind::Service;
    ctx.active_role_id = "chief_accountant".into();
    let conn = engine.host.begin_immediate_write().await?;
    conn.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str(),ctx.tenant_id.as_str()])?;
    conn.commit()?;
    let signer = SigningKey::from_bytes(&[13; 32]);
    let service = service(&ctx, &signer);
    let bus = engine.command_bus.as_ref();
    let query = NativeSemanticQuery(engine.host.clone());
    let oversized = delivery(&signer, 0, |f| {
        f["money"]["amount"] = json!("10000000000000.00")
    });
    assert_eq!(
        service.dispatch(bus, &ctx, INGEST, oversized).await?.data["outcome"],
        "REFUSED_GL_RANGE"
    );
    assert!(
        service
            .inspect(&query, &ctx, json!({}))
            .await?
            .data
            .is_null()
    );
    let future = delivery(&signer, 0, |f| f["specRevision"] = json!("2027-02"));
    let first = service.dispatch(bus, &ctx, INGEST, future.clone()).await?;
    assert_eq!(first.data["outcome"], "QUARANTINED");
    let opening = &first.data["aggregateId"];
    ctx.correlation_id = CommandReceiptId::generate();
    assert!(
        service
            .dispatch(bus, &ctx, INGEST, future.clone())
            .await?
            .idempotency_replayed
    );
    let mut foreign = ctx.clone();
    foreign.tenant_id = TenantId::generate();
    assert_eq!(
        service
            .inspect(&query, &foreign, json!({}))
            .await
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        service
            .dispatch(bus, &foreign, INGEST, future.clone())
            .await
            .unwrap_err()
            .status,
        403
    );
    let mut forged = ctx.clone();
    forged.active_role_id = "owner".into();
    assert_eq!(
        service
            .dispatch(bus, &forged, INGEST, future)
            .await
            .unwrap_err()
            .status,
        403
    );
    for _ in 0..2 {
        ctx.correlation_id = CommandReceiptId::generate();
        let replay = service
            .dispatch(
                bus,
                &ctx,
                REPLAY,
                json!({"opening":opening,"attempt":ctx.correlation_id}),
            )
            .await?;
        assert_eq!(replay.data["outcome"], "UNKNOWN_SCHEMA_VERSION");
    }
    let before = service.inspect(&query, &ctx, json!({})).await?.data;
    assert_eq!(before["processed"], "10401");
    assert_eq!(before["effectVersion"], "1");
    assert_eq!(before["openings"].as_array().unwrap().len(), 1);
    ctx.correlation_id = CommandReceiptId::generate();
    let large = delivery(&signer, 10401, |f| {
        f["cursorSeq"] = json!("10402");
        f["money"]["amount"] = json!("10000000000000.00");
    });
    let r = service.dispatch(bus, &ctx, INGEST, large.clone()).await?;
    assert_eq!(r.data["outcome"], "REFUSED_GL_RANGE");
    assert_eq!(r.data["evidence"], large);
    assert_eq!(service.inspect(&query, &ctx, json!({})).await?.data, before);
    let mut bad: Value = serde_json::from_str(large["body"].as_str().unwrap())?;
    bad["money"]["amount"] = json!("73200.01");
    let digest = signed_payload(&signer, 10401, &bad);
    let refused = service.dispatch(bus, &ctx, INGEST, digest.clone()).await?;
    assert_eq!(refused.data["outcome"], "aifina.finbridge.digest_mismatch");
    assert_eq!(refused.data["evidence"], digest);
    let forged = signed_payload(&SigningKey::from_bytes(&[14; 32]), 10401, &bad);
    assert_eq!(
        service
            .dispatch(bus, &ctx, INGEST, forged)
            .await
            .unwrap_err()
            .code,
        "aifina.finbridge.signature"
    );
    assert_eq!(service.inspect(&query, &ctx, json!({})).await?.data, before);
    let mut competing = ctx.clone();
    competing.correlation_id = CommandReceiptId::generate();
    ctx.correlation_id = CommandReceiptId::generate();
    let next = |cursor: &str| {
        delivery(&signer, 10401, |f| {
            f["cursorSeq"] = json!(cursor);
            f["specRevision"] = json!("2027-02");
        })
    };
    let (a, b) = tokio::join!(
        service.dispatch(bus, &ctx, INGEST, next("10403")),
        service.dispatch(bus, &competing, INGEST, next("10404"))
    );
    let won = match (a, b) {
        (Ok(_), Err(e)) => {
            assert!(e.detail.contains("stale delivered prefix"));
            "10403"
        }
        (Err(e), Ok(_)) => {
            assert!(e.detail.contains("stale delivered prefix"));
            "10404"
        }
        others => panic!("expected exactly one committed delivery, got {others:?}"),
    };
    let latest = service.inspect(&query, &ctx, json!({})).await?.data;
    assert_eq!(latest["processed"], won);
    assert_eq!(latest["effectVersion"], "2");
    Ok(())
}

fn service(ctx: &aifina_core::TenantCtx, signer: &SigningKey) -> Arc<Service> {
    Arc::new(Service {
        actor: ctx.actor_id.clone(),
        role: ctx.active_role_id.clone(),
        vat_rules: BTreeMap::from([(
            "STANDARD_TAXABLE".into(),
            ("ru.vat.22_122.advance".into(), vec!["VAT_22_122".into()]),
        )]),
        simplified_tax: false,
        source: SubscriptionSource {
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

#[tokio::test]
async fn signed_capture_seals_owned_groups_and_statutory_registers()
-> Result<(), Box<dyn std::error::Error>> {
    use super::journal_host::envelope;
    use crate::api::dispatch_command;
    use aifina_testkit::{
        document_scenario::Call, journal_fixture::cash_and_receivable_accounts,
        vat_scenario::fixtures::*,
    };
    const ORDINARY: (&str, i64, i64, i64) = ("73200.00", 7_320_000, 1_320_000, 1);
    const MAXIMUM: (&str, i64, i64, i64) = (
        "9999999999999.99",
        999_999_999_999_999,
        180_327_868_852_459,
        2,
    );
    const TINY: (&str, i64, i64, i64) = ("0.01", 1, 0, 1);
    for ((wire, gross, tax, groups), period, usn) in [
        (TINY, "OPEN", false),
        (ORDINARY, "HARD_CLOSED", false),
        (ORDINARY, "OPEN", false),
        (MAXIMUM, "OPEN", false),
        (ORDINARY, "OPEN", true),
        (MAXIMUM, "OPEN", true),
        (TINY, "OPEN", true),
    ] {
        let (_dir, dir, seal, org, init) = initialize().await?;
        let engine = &init.core.engine;
        let mut ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
        let release = build_ru_vat_release(jiff::Timestamp::now().as_second())?;
        let tx = engine.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str(),ctx.tenant_id.as_str()])?;
        db.execute_batch(&seed_ru_vat_sql(&org, &release, false)?)?;
        let doc = aifina_core::DocumentId::generate();
        db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id) VALUES(?1,?2,1,'vat_advance_22','FB-1',1,'2026-04-02','POSTED','RUB',?3,?4,'finbridge','{}',1,'operator',1,?5,?6)",(doc.as_str(),org.as_str(),gross,tax,BUYER_PARTY,BUYER_CONTRACT))?;
        let a = cash_and_receivable_accounts(org.as_str(), "RUB");
        db.execute_batch(&a.replace("'62'", "'62.02'"))?;
        db.execute_batch(
            &a.replace("000051", "000076")
                .replace("000062", "000068")
                .replace("'51'", "'76.АВ'")
                .replace("'62'", "'68.02'"),
        )?;
        db.execute_batch(
            &a.replace("000051", "000075")
                .replace("000062", "000077")
                .replace("'51'", "'76.02'")
                .replace("'62'", "'76.09'"),
        )?;
        let preset = if usn {
            let (seed, _) = aifina_testkit::usn_scenario::seed(&org)?;
            db.execute_batch(seed.strip_prefix(&a).unwrap())?;
            db.execute_batch(&format!(
                include_str!("finbridge_capture_bank.sql"),
                org = org,
                gross = gross,
                digest = "b".repeat(64)
            ))?;
            "ru_usn_vat_general"
        } else {
            "ru_osno_vat_22"
        };
        for (kind, external, internal) in [
            (
                "counterparty",
                "party_01963a80_7c10_7000_8000_001122334455",
                BUYER_PARTY,
            ),
            ("contract", "contract_saas_2026_0042", BUYER_CONTRACT),
            ("document", "9007199254741205", doc.as_str()),
        ] {
            db.execute("INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) VALUES(?1,?2,'BILLIUM',?3,?4,?5,1)",(aifina_core::PrefixedUlid::generate("ext")?.as_str(),org.as_str(),kind,external,internal))?;
        }
        db.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES(?1,'RSBU','2026-04',?2,1,'books',1)",[org.as_str(),period])?;
        tx.commit()?;
        for call in [
            Call::new("tax.install_pack", "pack", release.request),
            Call::new(
                "tax.provision_filing_unit",
                "unit",
                json!({"packCode":"pack.ru.vat.2026","preset":preset,"period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}),
            ),
        ] {
            dispatch_command(&init.core, envelope(&org, call)?).await?;
        }
        ctx.actor_kind = ActorKind::Service;
        ctx.active_role_id = "chief_accountant".into();
        let signer = SigningKey::from_bytes(&[13; 32]);
        let mut service = service(&ctx, &signer);
        Arc::get_mut(&mut service).unwrap().simplified_tax = usn;
        let tx = engine.host.begin_immediate_write().await?;
        let initial_groups: i64 =
            tx.conn()?
                .query_row("SELECT COUNT(*) FROM fin_posting_group", [], |r| r.get(0))?;
        let before_threshold = capture_checks::threshold(&tx)?;
        let before_rollback: i64 =
            tx.conn()?
                .query_row(include_str!("finbridge_capture_rollback.sql"), [], |r| {
                    r.get(0)
                })?;
        tx.commit()?;
        let bus = engine.command_bus.as_ref();
        let mut after = 0;
        let mut orphan = Value::Null;
        if !usn && groups == 1 && tax > 0 && period == "OPEN" {
            let payload = signed_fact(&signer, 0, 7, |f| f["cursorSeq"] = json!("10400"));
            let parked = service.dispatch(bus, &ctx, INGEST, payload).await?;
            assert_eq!(parked.data["outcome"], "QUARANTINED");
            orphan = parked.data["aggregateId"].clone();
            after = 10400;
        }
        let payload = delivery(&signer, after, |f| f["money"]["amount"] = json!(wire));
        if usn && tax == 0 {
            let tx = engine.host.begin_immediate_write().await?;
            tx.conn()?
                .execute("UPDATE bnk_statement_tx SET booking_date='2026-04-03'", [])?;
            tx.commit()?;
            let rejected = service
                .dispatch(bus, &ctx, INGEST, payload.clone())
                .await
                .unwrap_err();
            assert!(rejected.detail.contains("capture date"), "{rejected:?}");
            let tx = engine.host.begin_immediate_write().await?;
            assert_eq!(capture_checks::threshold(&tx)?, before_threshold);
            assert_eq!(
                tx.conn()?
                    .query_row(include_str!("finbridge_capture_rollback.sql"), [], |r| r
                        .get::<_, i64>(0))?,
                before_rollback
            );
            tx.conn()?
                .execute("UPDATE bnk_statement_tx SET booking_date='2026-04-02'", [])?;
            tx.commit()?;
        }
        if period != "OPEN" {
            let err = service
                .dispatch(bus, &ctx, INGEST, payload)
                .await
                .unwrap_err();
            assert!(
                err.detail.contains("posting date outside admitted period"),
                "{err:?}"
            );
            let tx = engine.host.begin_immediate_write().await?;
            assert_eq!(
                tx.conn()?
                    .query_row(include_str!("finbridge_capture_rollback.sql"), [], |r| r
                        .get::<_, i64>(0))?,
                0
            );
            continue;
        }
        if groups == 2 {
            for target in [
                "fin_posting_group WHEN EXISTS(SELECT 1 FROM fin_posting_group WHERE org_id=NEW.org_id AND source_document_id=NEW.source_document_id)",
                "finbridge_inbox_fact",
                "finbridge_fact_posting_group WHEN EXISTS(SELECT 1 FROM finbridge_fact_posting_group)",
                "finbridge_posting_provenance WHEN NEW.posting_group_id<>(SELECT posting_group_id FROM finbridge_inbox_fact)",
            ] {
                let tx = engine.host.begin_immediate_write().await?;
                tx.conn()?.execute_batch(&format!("CREATE TRIGGER reject_capture BEFORE INSERT ON {target} BEGIN SELECT RAISE(ABORT,'capture rollback probe'); END;"))?;
                tx.commit()?;
                let e = service
                    .dispatch(bus, &ctx, INGEST, payload.clone())
                    .await
                    .unwrap_err();
                assert!(e.detail.contains("capture rollback probe"), "{e:?}");
                let tx = engine.host.begin_immediate_write().await?;
                assert_eq!(
                    tx.conn()?.query_row(
                        include_str!("finbridge_capture_rollback.sql"),
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    before_rollback
                );
                assert_eq!(capture_checks::threshold(&tx)?, before_threshold);
                tx.conn()?.execute_batch("DROP TRIGGER reject_capture")?;
                tx.commit()?;
            }
        }
        let result = service.dispatch(bus, &ctx, INGEST, payload).await?;
        assert_eq!(result.data["outcome"], "POSTED");
        let tx = engine.host.begin_immediate_write().await?;
        capture_checks::registers(&tx, &doc, gross, tax, groups, usn)?;
        if tax == 0 {
            tx.conn()?.execute(
                "UPDATE tax_pack_install SET status='SUPERSEDED' WHERE status='ACTIVE'",
                [],
            )?;
        }
        tx.commit()?;
        let duplicate = delivery(&signer, 10401, |f| {
            f["money"]["amount"] = json!(wire);
            f["cursorSeq"] = json!("10402");
            f["specRevision"] = json!("2027-01");
        });
        assert_eq!(
            service.dispatch(bus, &ctx, INGEST, duplicate).await?.data["outcome"],
            "DUPLICATE"
        );
        // A transport-only re-export must leave every original group, line and cutoff intact.
        let tx = engine.host.begin_immediate_write().await?;
        capture_checks::registers(&tx, &doc, gross, tax, groups, usn)?;
        assert_eq!(
            tx.conn()?.query_row(
                include_str!("finbridge_capture_lines.sql"),
                (gross, tax, if after == 0 { 1 } else { 2 }),
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        assert_eq!(
            tx.conn()?
                .query_row("SELECT COUNT(*) FROM fin_posting_group", [], |r| r
                    .get::<_, i64>(0))?,
            initial_groups + groups
        );
        if usn {
            capture_checks::cash(&tx, &doc, gross - tax, before_threshold)?;
        }
        tx.commit()?;
        if !orphan.is_null() {
            for outcome in ["POSTED", "ALREADY_RESOLVED"] {
                let replay = json!({"opening":orphan,"attempt":CommandReceiptId::generate()});
                assert_eq!(
                    service.dispatch(bus, &ctx, REPLAY, replay).await?.data["outcome"],
                    outcome
                );
            }
            let probe = delivery(&signer, 10402, |f| {
                f["money"]["amount"] = json!("73200.01");
                f["cursorSeq"] = json!("10403");
            });
            assert_eq!(
                service.dispatch(bus, &ctx, INGEST, probe).await?.data["outcome"],
                "QUARANTINED"
            );
            crate::api::shutdown_graceful(&init.core, 5000).await?;
            let reopened = crate::api::open_local_core(
                dir,
                org.to_string(),
                "in_memory_test".into(),
                crate::api::KeystoreUnlockCredential::master_password(
                    "StoreTesting#2026!".into(),
                    false,
                ),
                seal,
            )
            .await?;
            let query = NativeSemanticQuery(reopened.engine.host.clone());
            let data = service.inspect(&query, &ctx, json!({})).await?.data;
            assert_eq!(data["openings"].as_array().unwrap().len(), 1);
            assert_eq!(data["processed"], "10403");
            assert_eq!(data["effectVersion"], "5");
        }
    }
    Ok(())
}
