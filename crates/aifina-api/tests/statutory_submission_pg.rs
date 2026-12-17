//! Signed component, HTTP compilation, immutable evidence and authenticated refusal matrix.
use pg_session::client as seat_client;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{ActorKind, TaxId, TenantCtx};
use aifina_ports::HumanActorProof;
use aifina_store_pg::{
    TenantPrologueCtx, begin_read_tx, begin_write_tx, metadata_database as database,
};
use aifina_testkit::{TestPg19, document_scenario::Call, vat_scenario::fixtures};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{AssertSqlSafe, Row};
use std::sync::OnceLock;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
use seat_client::license as licensed_bus;
const DB: &str = "filings";
const AUTH: &str = "aifina.auth.ai_execution_forbidden";
const BAD: &str = "aifina.validation.invalid_payload";
const REFUSED: &str = "aifina.tax.ks_critical_refusal";
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn post(
    app: &axum::Router,
    url: &str,
    key: &str,
    body: &Value,
    status: u16,
    code: &str,
) -> TestResult<Value> {
    let (actual, _, data) = http::http_post_as(app, "chief", url, key, body).await?;
    let problem: Value = serde_json::from_slice(&data)?;
    assert_eq!(actual.as_u16(), status, "{key} {problem}");
    if status >= 400 {
        assert_eq!(problem["code"], code, "{key} {problem}");
        assert_eq!(problem["status"], status);
    }
    Ok(problem)
}

async fn refusals(pg: &TestPg19, c: &TenantCtx, ready: &str, rejected: &str) -> TestResult {
    let now = jiff::Timestamp::now().as_second();
    let body = |id: &str| json!({"authorityCode":"7701","returnId":id,"signatureB64":aifina_testkit::tks_receipts::signature()});
    let token = |id: &str, at: i64, p: &Value| -> TestResult<String> {
        let digest = aifina_core::jcs_sha256_hex(
            &json!({"ability":"tax.declaration.sign_submit","tenantId":c.tenant_id,
            "orgId":c.org_id,"actorId":c.actor_id,"sessionId":c.session_id,"issuedAt":at,"payload":p}),
        )?;
        Ok(format!("{id}.{digest}"))
    };
    let mut cases = Vec::new();
    for (tag, id, at, expected, code) in [
        ("missing", ready, now, 403, AUTH),
        ("expired", ready, now - 301, 403, AUTH),
        ("future", ready, now + 600, 403, AUTH),
        ("authority", ready, now, 403, AUTH),
        ("signature", ready, now, 403, AUTH),
        ("other-url", ready, now, 403, AUTH),
        ("privateKeyPem", ready, now, 400, BAD),
        ("pfxBytes", ready, now, 400, BAD),
        ("mismatch", ready, now, 400, BAD),
        (
            "unsigned-rollup",
            ready,
            now,
            422,
            "aifina.tax.invalid_input",
        ),
        ("critical", rejected, now, 422, REFUSED),
    ] {
        let mut p = body(id);
        if matches!(tag, "privateKeyPem" | "pfxBytes") {
            p[tag] = json!("prohibited");
        }
        let proof = token(tag, at, &p)?;
        if tag != "missing" {
            p["humanProofToken"] = json!(proof);
        }
        if tag == "authority" {
            p["authorityCode"] = json!("7702");
        }
        if tag == "signature" {
            p["signatureB64"] = json!("AQI=");
        }
        if tag != "mismatch" {
            p.as_object_mut().ok_or("body")?.remove("returnId");
        }
        let path = if matches!(tag, "other-url" | "mismatch") {
            rejected
        } else {
            id
        };
        cases.push((
            tag,
            format!("/api/v1/tax/returns/{path}/submit"),
            p,
            at,
            proof,
            expected,
            code,
        ));
    }
    for (actor, delegated) in [
        (ActorKind::Human, false),
        (ActorKind::Ai, false),
        (ActorKind::Human, true),
    ] {
        let mut who = c.to_owned();
        who.actor_kind = actor;
        let (pool, app) = http::open_http_host(
            pg,
            DB,
            &who,
            placement,
            licensed_bus::licensed_bus,
            &[("chief", "chief_accountant")],
            |state| {
                state
                    .authz
                    .set_session_ai_delegated(c.session_id.as_str(), delegated);
                for (_, _, _, at, proof, _, _) in &cases {
                    state.register_human_actor_proof(HumanActorProof {
                        actor_user_id: c.actor_id.to_owned(),
                        session_id: c.session_id.to_owned(),
                        issued_at_epoch_seconds: *at,
                        max_age_seconds: 300,
                        proof_token: proof.to_owned(),
                    });
                    state.authz.register_verified_mfa(
                        proof,
                        TrustedMfaEvidence {
                            actor_user_id: c.actor_id.to_owned(),
                            session_id: c.session_id.to_owned(),
                            issued_at_epoch_seconds: *at,
                            factor_kind: "webauthn_passkey".into(),
                            verified: true,
                            payment_scope: None,
                            bound_operation: Some("tax.declaration.sign_submit".into()),
                            bound_account: None,
                            bound_amount_minor: None,
                        },
                    );
                }
            },
        )
        .await?;
        for (tag, url, p, _, _, status, code) in &cases {
            if delegated || actor == ActorKind::Ai {
                if *tag == "critical" {
                    post(&app, url, "interactive-human-only", p, 403, AUTH).await?;
                }
            } else {
                post(
                    &app,
                    url,
                    &format!("filing-approval-{tag}"),
                    p,
                    *status,
                    code,
                )
                .await?;
            }
        }
        drop(app);
        pool.close().await;
    }
    Ok(())
}

#[tokio::test]
async fn sealed_declarations_and_refused_control() -> TestResult {
    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = SERVER
        .get_or_init(|| TestPg19::start("filings", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let c = ctx();
    let admin = initialize(pg, &[&c]).await?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let seed = fixtures::seed_ru_vat_sql(&c.org_id, &release, true)?;
    let (catalog, _) = seed
        .split_once("INSERT INTO party_party")
        .ok_or("catalog")?;
    let role = TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?;
    let mut setup = begin_write_tx(&admin, &role).await?;
    let (org_update, globals) = catalog.split_once(';').ok_or("organization")?;
    sqlx::raw_sql(AssertSqlSafe(format!("{globals}{org_update};")))
        .execute(setup.conn())
        .await?;
    setup.commit().await?;
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let bus = pg_session::SessionBus::new(bus, placement(&pool, &[&c]))?;
    licensed_bus::activate_license(&bus, &c, 1).await?;
    let mut publisher = c.to_owned();
    publisher.active_role_id = "org_admin".into();
    let (pack, _) = command(
        &bus,
        &publisher,
        Call::new("tax.install_pack", "filing-release", release.request),
    )
    .await?;
    let (unit,_)=command(&bus,&c,Call::new("tax.provision_filing_unit","declaration-unit",
        json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}))).await?;
    let (hp, app) = http::open_http_host(
        pg,
        DB,
        &c,
        placement,
        licensed_bus::licensed_bus,
        &[("chief", "chief_accountant")],
        |_| {},
    )
    .await?;
    let org = c.org_id.as_str();
    let mut ids = Vec::new();
    for (sign, minor, status, outcome, refusals) in [
        (1_i64, 3_000_040_i64, 201, "READY_FOR_SIGN", 0_i64),
        (-1, 3_000_041, 422, "REJECTED", 1),
    ] {
        let mut tx = begin_write_tx(&pool, &role).await?;
        let event = TaxId::generate();
        let entry = TaxId::generate();
        sqlx::query("INSERT INTO tax_event(id,tenant_id,org_id,filing_unit_id,idempotency_key,source_doc_type,source_doc_id,event_status,economic_date,tax_point_date,reporting_period,recorded_at_ms,pack_semver,pack_sha256,rule_snapshot_hash,currency_code,currency_exponent,fx_rate_num,fx_rate_den,supply_jurisdiction_id,taxability_reason,reporting_basis_minor,context_snapshot_jcs)
        SELECT $3,u.tenant_id,u.org_id,u.id,$3,'invoice','doc_01J0000000000000000000041D','COMMITTED','2026-06-01','2026-06-01',l.reporting_period,1000,$4,l.pack_sha256,l.rule_snapshot_hash,'RUB',2,1,1,u.jurisdiction_id,'TAXABLE',13636545,'{}'
        FROM tax_filing_unit u JOIN tax_period_lock l ON l.org_id=u.org_id AND l.filing_unit_id=u.id WHERE u.org_id=$1 AND u.id=$2")
            .bind(org).bind(&unit).bind(event.as_str()).bind(&release.version).execute(tx.conn()).await?;
        sqlx::query("INSERT INTO tax_ledger_entry(id,org_id,event_id,filing_unit_id,jurisdiction_id,entry_kind,sign,base_amount_minor,tax_amount_minor,reporting_base_minor,reporting_tax_minor,currency_code,reporting_currency,gl_account_code,tax_point_date,reporting_period,recorded_at_ms,metadata_json)
        SELECT $3,org_id,id,filing_unit_id,supply_jurisdiction_id,'TAX_OUTPUT',$4,13636545,$5,13636545,$5,'RUB','RUB','68.02',tax_point_date,reporting_period,1000,'{}' FROM tax_event WHERE org_id=$1 AND id=$2")
            .bind(org).bind(event.as_str()).bind(entry.as_str()).bind(sign).bind(minor).execute(tx.conn()).await?;
        sqlx::query("INSERT INTO tax_entry_tag(org_id,ledger_entry_id,tag_code,tag_sign) VALUES($1,$2,'RU:VAT:S3:L010:TAX',1)")
            .bind(org).bind(entry.as_str()).execute(tx.conn()).await?;
        tx.commit().await?;
        let start = jiff::Timestamp::now().as_millisecond();
        let result = post(
            &app,
            "/api/v1/tax/returns/generate",
            &format!("generate-vat-{outcome}"),
            &json!({"filingUnitId":unit,"period":"2026-Q2","formCode":"KND1151001"}),
            status,
            REFUSED,
        )
        .await?;
        let mut tx = begin_read_tx(&pool, &role).await?;
        let row=sqlx::query("SELECT s.*,f.payload,f.content_sha256,l.rule_snapshot_hash AS pinned
            FROM tax_return_snapshot s JOIN tax_return_file f ON s.org_id=f.org_id AND s.id=f.snapshot_id
            JOIN tax_period_lock l ON s.org_id=l.org_id AND s.filing_unit_id=l.filing_unit_id AND s.reporting_period=l.reporting_period
            WHERE s.org_id=$1 AND s.status=$2 AND s.filing_unit_id=$3").bind(org).bind(outcome).bind(&unit).fetch_one(tx.conn()).await?;
        let get = |key: &str| row.get::<String, _>(key);
        let id = get("id");
        TaxId::parse(&id)?;
        assert_eq!(get("pack_id"), pack);
        assert_eq!(get("pack_sha256"), release.digest);
        assert_eq!(get("rule_snapshot_hash"), get("pinned"));
        assert_eq!(get("regional_overlays_jcs"), "[]");
        assert_eq!(get("engine_version"), "0.1.0");
        assert_eq!(
            get("xsd_sha256"),
            hex::encode(Sha256::digest(include_bytes!(
                "../../../packs/ru/atcp/schemas/knd1151001_5_12.xsd"
            )))
        );
        assert_eq!(
            get("cel_rules_sha256"),
            aifina_core::jcs_sha256_hex(
                &json!({"KS_VAT_S3_L010_NONNEG":"tag_sum('RU:VAT:S3:L010:TAX') >= 0"})
            )?
        );
        assert!(
            (start..=jiff::Timestamp::now().as_millisecond())
                .contains(&row.get::<i64, _>("knowledge_cutoff_at"))
        );
        let raw = get("input_snapshot_jcs");
        assert_eq!(
            get("input_snapshot_sha256"),
            hex::encode(Sha256::digest(raw.as_bytes()))
        );
        let batch: Value = serde_json::from_str(&raw)?;
        let amount = if sign == 1 { "3000040" } else { "-1" };
        assert_eq!(
            batch["cells"]["S3"]["L010"],
            json!({"currency":"RUB","minor":amount})
        );
        assert_eq!(row.get::<i64, _>("cel_critical_refusal_count"), refusals);
        let xml = row.get::<Vec<u8>, _>("payload");
        assert_eq!(get("content_sha256"), hex::encode(Sha256::digest(&xml)));
        let findings:Vec<String>=sqlx::query_scalar("SELECT rule_code||'/'||severity FROM tax_control_finding WHERE org_id=$1 AND snapshot_id=$2").bind(org).bind(&id).fetch_all(tx.conn()).await?;
        tx.commit().await?;
        if sign == 1 {
            assert!(findings.is_empty());
            assert_eq!(result["data"]["aggregateId"], id);
            assert_eq!(xml,br#"<?xml version="1.0" encoding="UTF-8"?><VatReturn form="KND1151001" version="5.12" period="2026-Q2" rows="1"><Box code="RU:VAT:S3:L010:TAX" minor="3000040"/></VatReturn>"#);
            let prepared = query(&reads, &c, "ru.tks.prepare", json!({"returnId":id})).await?;
            assert_eq!(prepared["xmlB64"], STANDARD.encode(xml));
        } else {
            assert_eq!(findings, ["KS_VAT_S3_L010_NONNEG/CRITICAL"]);
        }
        ids.push(id);
    }
    drop(app);
    hp.close().await;
    // As in the history fixture, let the owner reach the WORM statement trigger.
    sqlx::query("GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT) TO aifina_owner")
        .execute(&admin)
        .await?;
    for (sql,state) in [
        ("UPDATE tax_return_snapshot SET status='READY_FOR_SIGN' WHERE org_id=$1","55000"),
        ("DELETE FROM tax_return_file WHERE org_id=$1","55000"),
        ("INSERT INTO tax_return_snapshot(id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack)
        SELECT 'tax_01J0000000000000000000041M',org_id,filing_unit_id,form_code,reporting_period,'READY_FOR_SIGN',1,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack FROM tax_return_snapshot WHERE org_id=$1 AND status='REJECTED'","23514"),
    ] {
        let mut tx=begin_write_tx(&pool,&role).await?;
        let err=sqlx::query(AssertSqlSafe(sql.to_owned())).bind(org).execute(tx.conn()).await.err().ok_or("accepted illegal change")?;
        let app_state=if state=="55000" {"42501"} else {state};
        assert_eq!(err.as_database_error().and_then(|e|e.code()).as_deref(),Some(app_state),"{err}");
        tx.rollback().await?;
        if state=="55000" {
            let mut tx=begin_write_tx(&admin,&role).await?;
            sqlx::query("SET LOCAL ROLE aifina_owner").execute(tx.conn()).await?;
            let err=sqlx::query(AssertSqlSafe(sql.to_owned())).bind(org).execute(tx.conn()).await.err().ok_or("mutable snapshot")?;
            let failure=err.as_database_error().ok_or("driver")?;
            assert_eq!(failure.code().as_deref(),Some("55000"),"{err}");
            assert!(failure.message().contains("ERR_WORM_IMMUTABLE"));
            tx.rollback().await?;
        }
    }
    admin.close().await;
    Box::pin(refusals(pg, &c, &ids[0], &ids[1])).await?;
    assert_eq!(
        query(&reads, &c, "ru.tks.outbox", json!({})).await?,
        json!([])
    );
    pool.close().await;
    Ok(())
}
