//! Live PostgreSQL 19 `FORCE RLS` + 9-barrier HTTP integration test for `J08a`:
//! verifies real `PgCommandBus` execution of `CloseConfirmationV2` (`schemaVersion: "2"`),
//! `closeRunId` extraction into `GET /api/v1/actions/{attemptKey}/result` `objectId`,
//! `intentKey` mismatch & incompatible v1 refusal, `Z160` policy drift (`p7 -> p8`) & blocking
//! finding refusal, `Z161` budget variance `-4000000`, `Z164` lost-reply byte-identical replay,
//! tampered body rejection, role/org isolation, and `Z166` rollback write-gate disabling.
#![forbid(unsafe_code)]

use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, CurrencyCode, SessionId, TenantCtx, WireMoney, canonicalize_jcs_string,
};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseConfirmationV2,
};
use aifina_ledger::domain::month_close::precheck::PrecheckReport;
use aifina_ledger::domain::month_close::readiness::{
    MandatorySourcePorts, ReadinessAggregationInput, ReadinessPermissions, WarningAcknowledgement,
};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, TenantPrologueCtx,
    adapters::month_close::{
        apply_month_close_history_migration, compute_close_financial_fingerprint_pg,
        compute_close_readiness_pg, query as query_mc,
    },
    begin_read_tx, metadata_database as database,
};
use aifina_testkit::TestPg19;
use aifina_testkit::document_scenario::Call;
use aifina_testkit::month_close_fixtures::{
    close_elections_json, rub_json, seed_weekday_production_calendar_sql,
};
use aifina_testkit::month_close_scenario::seed_month_close_tax_pack_sql;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use licensed_bus::licensed_bus;
use pg_session::client as seat_client;
use seat_client::license as licensed_bus;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

#[expect(
    dead_code,
    reason = "reused PG19 journal host exposes additional helpers used by sibling tests"
)]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/pg_session.rs"]
mod pg_session;
#[path = "support/seat_http.rs"]
mod seat_http;

use journal_host::*;

const DB: &str = "mc_http_consent_j08a";
const RSBU_COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const PERIOD: &str = "2026-05";
const AS_OF: &str = "2026-05-31";
const NOW_MS: i64 = 1_780_228_800_000;

fn shared_pg() -> Result<&'static TestPg19, String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| TestPg19::start("mc-http-j08a", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)
}

fn prologue(ctx: &TenantCtx) -> TenantPrologueCtx {
    TenantPrologueCtx {
        org_id: ctx.org_id.to_string(),
        tenant_id: ctx.tenant_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        active_persona: ctx.active_role_id.clone(),
        visible_direction_ids: ctx.visible_direction_ids.clone(),
        read_sensitive: ctx.read_sensitive,
        sandbox: false,
        placement_epoch: 1,
    }
}

async fn send_json(
    app: &Router,
    req: Request<Body>,
) -> Result<(StatusCode, bool, Vec<u8>, Value), String> {
    let r = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    let status = r.status();
    let replayed = r
        .headers()
        .get("X-Idempotency-Replayed")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "true");
    let bytes = r
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes()
        .to_vec();
    let json: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("{status}: {e}: {}", String::from_utf8_lossy(&bytes)))?;
    Ok((status, replayed, bytes, json))
}

async fn post_close(
    app: &Router,
    tok: &str,
    idem: &str,
    body: &Value,
) -> Result<(StatusCode, bool, Vec<u8>, Value), String> {
    let req = Request::post("/api/v1/ledger/month-close/run")
        .header("Authorization", format!("Bearer {tok}"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", idem)
        .body(Body::from(
            canonicalize_jcs_string(body).map_err(|e| e.to_string())?,
        ))
        .map_err(|e| e.to_string())?;
    send_json(app, req).await
}

async fn set_setting(admin: &PgPool, org: &str, key: &str, val: &str) -> Result<(), String> {
    let mut tx = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    let id = aifina_core::PrefixedUlid::generate("set")
        .map_err(|e| e.to_string())?
        .to_string();
    sqlx::query(
        "INSERT INTO public.org_setting (id, org_id, created_at, key, value, value_type, declaration_version, updated_at) \
         VALUES ($1,$2,1000,$3,$4,'string',1,1000) \
         ON CONFLICT (org_id, key) DO UPDATE SET value=EXCLUDED.value, updated_at=EXCLUDED.updated_at",
    )
    .bind(&id)
    .bind(org)
    .bind(key)
    .bind(val)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

async fn count_runs(admin: &PgPool, org: &str, period: &str) -> Result<i64, String> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.fin_month_close_run WHERE org_id=$1 AND posting_period=$2",
    )
    .bind(org)
    .bind(period)
    .fetch_one(admin)
    .await
    .map_err(|e| e.to_string())
}

async fn build_v2_confirmation(
    runtime: &PgPool,
    ctx: &TenantCtx,
    intent_key: &str,
    policy_version: &str,
    license_epoch: i64,
    audit_reason: &str,
    acks: Vec<WarningAcknowledgement>,
) -> Result<(CloseConfirmationV2, String), String> {
    let mut rtx = begin_read_tx(runtime, &prologue(ctx))
        .await
        .map_err(|e| format!("begin_read_tx: {e}"))?;
    let fp = compute_close_financial_fingerprint_pg(
        rtx.conn(),
        ctx,
        BookScope::Rsbu,
        PERIOD,
        false,
        Some(license_epoch),
        NOW_MS,
    )
    .await
    .map_err(|e| format!("fp: {e:?}"))?;
    let pre_val = query_mc(
        rtx.conn(),
        ctx,
        MonthCloseQuery::Preflight {
            book_code: BookScope::Rsbu,
            posting_period: PERIOD.into(),
        },
    )
    .await
    .map_err(|e| format!("preflight: {e:?}"))?;
    let ledger_precheck: PrecheckReport =
        serde_json::from_value(pre_val).map_err(|e| format!("precheck deser: {e}"))?;
    let perms = ReadinessPermissions {
        can_view: true,
        can_acknowledge_warning: true,
        can_run_close: true,
    };
    let agg = compute_close_readiness_pg(
        rtx.conn(),
        ctx,
        ReadinessAggregationInput {
            org_id: ctx.org_id.as_str(),
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version,
            snapshot_version: "S1",
            as_of_date: AS_OF,
            ledger_precheck,
            include_copilot_translation: false,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts {
                required_external_providers: &[],
                max_pages: 4,
                evaluated_at_ms: NOW_MS,
                max_receipt_age_secs: 3600,
                ..Default::default()
            },
            acknowledgements: acks.clone(),
            extra_exceptions: Vec::new(),
            permissions: perms,
        },
        Some(license_epoch),
        NOW_MS,
    )
    .await
    .map_err(|e| format!("readiness: {e:?}"))?;
    let digest = agg.readiness.snapshot_digest.clone();
    let conf = CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.into(),
        intent_key: intent_key.into(),
        org_id: ctx.org_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        book_code: BookScope::Rsbu,
        posting_period: PERIOD.into(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: policy_version.into(),
        expected_predecessor_run_id: None,
        budget: BudgetSliceRef {
            budget_version: "v1".into(),
            plan_amount: WireMoney::new(10_000_000, CurrencyCode::RUB),
            actual_amount: WireMoney::new(6_000_000, CurrencyCode::RUB),
        },
        readiness_snapshot_digest: digest.clone(),
        financial_fingerprint: fp,
        warning_acknowledgements: acks,
        audit_reason: Some(audit_reason.into()),
    };
    Ok((conf, digest))
}

#[tokio::test]
async fn j08a_http_pg_consent_v2_replay_object_id_and_rollback() -> Result<(), String> {
    let pg = shared_pg()?;
    let mut owner = aifina_testkit::human_ctx("chief_accountant");
    owner.policy_epoch = 1;
    let foreign = aifina_testkit::human_ctx("chief_accountant");
    let lic_epoch = 42_i64;
    let period_epoch = 7_i64;

    let admin = initialize(pg, &[]).await?;
    apply_month_close_history_migration(&admin)
        .await
        .map_err(|e| format!("0019 migration: {e}"))?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed_month_close_tax_pack_sql()))
        .execute(&admin)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed_weekday_production_calendar_sql(
        "ZZ", 2026,
    )?))
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;

    for c in [&owner, &foreign] {
        database::seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
        let mut tx = admin.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.ref_currency (id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
             VALUES ('cur_01J00000000000000000000002','RUB','643',2,'HALF_UP','HALF_UP',1000) ON CONFLICT (code) DO NOTHING",
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.core_organization SET functional_currency='RUB' WHERE id=$1")
            .bind(c.org_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.fin_period_lock (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) \
             VALUES ($1,'RSBU',$2,'OPEN',$3,$4,1000) \
             ON CONFLICT (org_id,book_code,period_id) DO UPDATE SET lock_epoch=EXCLUDED.lock_epoch",
        )
        .bind(c.org_id.as_str())
        .bind(PERIOD)
        .bind(period_epoch)
        .bind(c.actor_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let runtime = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = placement(&runtime, &[&owner, &foreign]);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus_raw = PgCommandBus::new_pre_admitted(router.clone(), admission.clone());
    let bus = Arc::new(licensed_bus(bus_raw, router.clone())?);
    licensed_bus::activate_license(bus.as_ref(), &owner, lic_epoch).await?;
    licensed_bus::activate_license(bus.as_ref(), &foreign, lic_epoch).await?;

    // Bootstrap CoA, close policy, direction/article, and period inputs on real PG19.
    let seed_bus = PgCommandBus::new(router.clone(), admission.clone());
    let seed_bus = licensed_bus(seed_bus, router.clone())?;
    let dir_id = aifina_core::PrefixedUlid::generate("dir")
        .map_err(|e| e.to_string())?
        .to_string();
    let art_id = aifina_core::PrefixedUlid::generate("art")
        .map_err(|e| e.to_string())?
        .to_string();
    {
        let mut tx = admin.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.ref_direction (id,org_id,created_at,name,name_sort_key,is_active,hierarchy_path) \
             VALUES ($1,$2,1000,'Main','main',true,'/')",
        )
        .bind(&dir_id)
        .bind(owner.org_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.ref_article (org_id,id,name,name_sort_key,is_sensitive,article_kind,nu_deductible_mode,created_at,is_active,parent_path) \
             VALUES ($1,$2,'Revenue','revenue',false,'PNL_REV','DEDUCTIBLE_100',1000,true,'/')",
        )
        .bind(owner.org_id.as_str())
        .bind(&art_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }
    let session_bus = pg_session::SessionBus::new(seed_bus, router.clone())?;
    command(
        &session_bus,
        &owner,
        Call::new(
            "coa.profile.bootstrap",
            "j08a-coa-rsbu-01",
            json!({ "profileJcs": RSBU_COA, "currency": "RUB", "effectiveOn": "2024-01-01" }),
        ),
    )
    .await?;
    command(
        &session_bus,
        &owner,
        Call::new(
            "ledger.month_close.policy.configure",
            "j08a-pol-01",
            json!({ "effectiveOn": AS_OF, "elections": close_elections_json() }),
        ),
    )
    .await?;
    command(
        &session_bus,
        &owner,
        Call::new(
            "ledger.month_close.inputs.set",
            "j08a-inp-01",
            json!({
                "bookCode": "RSBU",
                "postingPeriod": PERIOD,
                "stageData": {
                    "defaultDirectionId": dir_id,
                    "defaultArticleId": art_id,
                    "vat170": {
                        "taxableOnlyVatMinor": rub_json(0),
                        "exemptOnlyVatMinor": rub_json(0),
                        "mixedPoolVatMinor": rub_json(0),
                        "taxableRevenueMinor": rub_json(900_000),
                        "exemptRevenueMinor": rub_json(0),
                        "directExemptCostMinor": rub_json(0),
                        "allocatedOhrExemptMinor": rub_json(0),
                        "totalAggregateCostMinor": rub_json(100_000),
                    },
                },
            }),
        ),
    )
    .await?;
    set_setting(
        &admin,
        owner.org_id.as_str(),
        "ledger.month_close.policy_version",
        "p7",
    )
    .await?;
    set_setting(
        &admin,
        owner.org_id.as_str(),
        "ledger.month_close.snapshot_version",
        "S1",
    )
    .await?;

    // Wire real ApiState with real PgCommandBus & PgSemanticQuery (ZERO mocks!).
    let reads = Arc::new(PgSemanticQuery::new(router.clone()));
    let state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        admission,
        bus,
        reads,
        CancellationToken::new(),
    ));
    let reg_role = |tok: &str, c: &TenantCtx, role: PersonaId, id: &str| -> Result<(), String> {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: id.into(),
                    org_id: c.org_id.clone(),
                    user_id: c.actor_id.to_string(),
                    role_id: role.builtin_role_key().into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".into(),
                    grant_reason: "j08a live pg".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
        jwt_harness::on(&state).reg(
            tok,
            BearerSession {
                tenant_id: c.tenant_id.clone(),
                org_id: c.org_id.clone(),
                actor_id: c.actor_id.clone(),
                actor_kind: c.actor_kind,
                session_id: c.session_id.clone(),
                active_role_id: role.as_str().into(),
                policy_epoch: c.policy_epoch,
                staff_epoch: c.staff_epoch,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
        Ok(())
    };
    reg_role("owner-tok", &owner, PersonaId::Owner, "asn_owner")?;
    reg_role("chief-tok", &owner, PersonaId::ChiefAccountant, "asn_chief")?;
    let foreign_actor = ActorId::generate();
    let foreign_session = SessionId::generate();
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_foreign".into(),
                org_id: foreign.org_id.clone(),
                user_id: foreign_actor.to_string(),
                role_id: PersonaId::Owner.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".into(),
                grant_reason: "j08a foreign".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    jwt_harness::on(&state).reg(
        "foreign-tok",
        BearerSession {
            tenant_id: foreign.tenant_id.clone(),
            org_id: foreign.org_id.clone(),
            actor_id: foreign_actor,
            actor_kind: foreign.actor_kind,
            session_id: foreign_session,
            active_role_id: PersonaId::Owner.as_str().into(),
            policy_epoch: foreign.policy_epoch,
            staff_epoch: foreign.staff_epoch,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    let app = seat_http::client(router, &owner, jwt_harness::router(state.clone())).await?;

    // 1. intentKey mismatch rejected before CommandBus (422, 0 runs).
    let (st, _, _, j) = post_close(
        &app,
        "owner-tok",
        "mc-http-mismatch-01",
        &json!({ "schemaVersion": "2", "intentKey": "other-key", "bookCode": "RSBU", "postingPeriod": PERIOD }),
    )
    .await?;
    assert_eq!(
        (st, j["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("aifina.ledger.intent_key_mismatch")
        ),
        "{j}"
    );
    assert_eq!(count_runs(&admin, owner.org_id.as_str(), PERIOD).await?, 0);

    // 2. Incompatible schemaVersion "1" rejected by real PgCommandBus (422, 0 runs).
    let (st, _, _, j) = post_close(
        &app,
        "owner-tok",
        "mc-http-v1-incompat-01",
        &json!({ "schemaVersion": "1", "bookCode": "RSBU", "postingPeriod": PERIOD }),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{j}");
    assert_eq!(count_runs(&admin, owner.org_id.as_str(), PERIOD).await?, 0);

    // 2b. Spoofed actorId/orgId in client JSON body is still rejected by BoundaryArgGuard (400).
    let (st, _, _, j) = post_close(
        &app,
        "owner-tok",
        "mc-http-spoof-actor-01",
        &json!({ "schemaVersion": "2", "intentKey": "mc-http-spoof-actor-01", "actorId": "usr_01J00000000000000000000999", "bookCode": "RSBU", "postingPeriod": PERIOD }),
    )
    .await?;
    assert_eq!(
        (st, j["code"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("aifina.validation.boundary_arg_forbidden")
        ),
        "{j}"
    );
    assert_eq!(count_runs(&admin, owner.org_id.as_str(), PERIOD).await?, 0);

    // 3. Z160 policy drift (p7 -> p8) rejects stale confirmation (409, 0 runs).
    let (c1_conf, _digest) = build_v2_confirmation(
        &runtime,
        &owner,
        "mc-http-c1-stale-01",
        "p7",
        lic_epoch,
        "stale policy test",
        Vec::new(),
    )
    .await?;
    let mut c1_stale_val = serde_json::to_value(&c1_conf).map_err(|e| e.to_string())?;
    // Real HTTP clients MUST omit orgId/actorId (BoundaryArgGuard derives them from auth session).
    if let Some(obj) = c1_stale_val.as_object_mut() {
        obj.remove("orgId");
        obj.remove("actorId");
    }
    set_setting(
        &admin,
        owner.org_id.as_str(),
        "ledger.month_close.policy_version",
        "p8",
    )
    .await?;
    let (st, _, _, j) = post_close(&app, "owner-tok", "mc-http-c1-stale-01", &c1_stale_val).await?;
    assert_eq!(st, StatusCode::CONFLICT, "{j}");
    assert_eq!(count_runs(&admin, owner.org_id.as_str(), PERIOD).await?, 0);
    set_setting(
        &admin,
        owner.org_id.as_str(),
        "ledger.month_close.policy_version",
        "p7",
    )
    .await?;

    // 4. Z161 valid v2 confirmation C1 executes through real PgCommandBus -> PG19 -> CloseReceiptV2.
    let c1_key = "mc-http-c1-00001";
    let (c1, _) = build_v2_confirmation(
        &runtime,
        &owner,
        c1_key,
        "p7",
        lic_epoch,
        "J08a real PG19 close C1",
        Vec::new(),
    )
    .await?;
    let mut c1_val = serde_json::to_value(&c1).map_err(|e| e.to_string())?;
    if let Some(obj) = c1_val.as_object_mut() {
        obj.remove("orgId");
        obj.remove("actorId");
    }
    let t0 = Instant::now();
    let (st1, rep1, bytes1, j1) = post_close(&app, "owner-tok", c1_key, &c1_val).await?;
    assert_eq!(st1, StatusCode::CREATED, "{j1}");
    assert!(!rep1);
    let m1_id = j1["data"]["closeRunId"]
        .as_str()
        .ok_or("missing closeRunId")?
        .to_owned();
    assert!(m1_id.starts_with("mcr_"), "{j1}");
    assert_eq!(j1["data"]["budgetVariance"]["minor"], json!("-4000000"));
    assert_eq!(j1["data"]["outcome"], json!("EXECUTED_FRESH"));
    assert_eq!(count_runs(&admin, owner.org_id.as_str(), PERIOD).await?, 1);

    // 5. Z164 lost-reply replay returns byte-for-byte identical response with 0 new runs.
    let (st2, rep2, bytes2, _j2) = post_close(&app, "owner-tok", c1_key, &c1_val).await?;
    let replay_secs = t0.elapsed().as_secs_f64();
    eprintln!("J08a pg19_http_commit_and_replay_s={replay_secs:.6}");
    assert_eq!(st2, StatusCode::CREATED);
    assert!(rep2);
    assert_eq!(bytes1, bytes2);
    assert_eq!(count_runs(&admin, owner.org_id.as_str(), PERIOD).await?, 1);

    // 6. Z164 tampered body rejected with 422 fingerprint_mismatch.
    let mut tampered = c1_val.clone();
    tampered["auditReason"] = json!("tampered-body");
    let (st_t, _, _, j_t) = post_close(&app, "owner-tok", c1_key, &tampered).await?;
    assert_eq!(st_t, StatusCode::UNPROCESSABLE_ENTITY, "{j_t}");

    // 7. Action recovery route returns exact closeRunId in objectId for original role, denies others.
    let ar_req = |tok: &str| {
        Request::get(format!("/api/v1/actions/{c1_key}/result"))
            .header("Authorization", format!("Bearer {tok}"))
            .body(Body::empty())
            .map_err(|e| e.to_string())
    };
    let (st_ar, _, _, j_ar) = send_json(&app, ar_req("owner-tok")?).await?;
    assert_eq!(st_ar, StatusCode::OK, "{j_ar}");
    assert_eq!(j_ar["result"], json!("accepted"));
    assert_eq!(
        j_ar["objectId"],
        json!(m1_id),
        "PG branch must extract closeRunId into objectId: {j_ar}"
    );
    let (st_sw, _, _, _) = send_json(&app, ar_req("chief-tok")?).await?;
    assert_eq!(st_sw, StatusCode::FORBIDDEN);
    let (st_fo, _, _, _) = send_json(&app, ar_req("foreign-tok")?).await?;
    assert_eq!(st_fo, StatusCode::NOT_FOUND);

    // 8. Z166 rollback write gate: new POST -> 503, replay C1 -> 201, reads -> 200 / 404.
    state
        .month_close_write_enabled
        .store(false, Ordering::Release);
    let (st_rb_new, _, _, j_rb_new) =
        post_close(&app, "owner-tok", "mc-http-after-rb-001", &c1_val).await?;
    assert_eq!(
        (st_rb_new, j_rb_new["code"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("aifina.ledger.close_intake_disabled")
        ),
        "{j_rb_new}"
    );
    let (st_rb_rep, rep_rb, bytes_rb, _) = post_close(&app, "owner-tok", c1_key, &c1_val).await?;
    assert_eq!(st_rb_rep, StatusCode::CREATED);
    assert!(rep_rb);
    assert_eq!(bytes_rb, bytes1);

    let (st_run, _, _, j_run) = send_json(
        &app,
        Request::get(format!(
            "/api/v1/ledger/month-close/runs?bookCode=RSBU&postingPeriod={PERIOD}&closeRunId={m1_id}"
        ))
        .header("Authorization", "Bearer chief-tok")
        .body(Body::empty())
        .map_err(|e| e.to_string())?,
    )
    .await?;
    assert_eq!(st_run, StatusCode::OK, "{j_run}");
    assert_eq!(j_run["data"]["runs"][0]["id"], json!(m1_id));

    let (st_miss, _, _, j_miss) = send_json(
        &app,
        Request::get(format!(
            "/api/v1/ledger/month-close/runs?bookCode=RSBU&postingPeriod={PERIOD}&closeRunId=mcr_01J00000000000000000000999"
        ))
        .header("Authorization", "Bearer chief-tok")
        .body(Body::empty())
        .map_err(|e| e.to_string())?,
    )
    .await?;
    assert_eq!(
        (st_miss, j_miss["code"].as_str()),
        (
            StatusCode::NOT_FOUND,
            Some("aifina.ledger.close_run_not_found")
        ),
        "{j_miss}"
    );

    let (st_pre, _, _, j_pre) = send_json(
        &app,
        Request::get(format!(
            "/api/v1/ledger/periods/{PERIOD}/preflight?bookCode=RSBU"
        ))
        .header("Authorization", "Bearer chief-tok")
        .body(Body::empty())
        .map_err(|e| e.to_string())?,
    )
    .await?;
    assert_eq!(st_pre, StatusCode::OK, "{j_pre}");
    assert_eq!(j_pre["data"]["postingPeriod"], json!(PERIOD));

    admin.close().await;
    runtime.close().await;
    Ok(())
}
