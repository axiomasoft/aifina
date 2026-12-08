//! Fast SQLite3MC smoke tests for RU regimes (`§6b.1`, `§6b.2`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_pack_ru_connector::regimes::ausn_bank_markup_outbox::{
    AUSN_MARKUP_OUTBOX_TOPIC, AusnBankMarkupOutboxDispatcher,
};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::{SqliteAusnOutboxRelay, command, migrate, query};

struct SpyEgress(Arc<Mutex<Vec<EgressRequest>>>);
impl EgressPort for SpyEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(r.clone());
        Box::pin(async {
            Ok(EgressResponse {
                status_code: 202,
                headers: BTreeMap::new(),
                body_bytes: b"{}".to_vec(),
            })
        })
    }
}

fn mk_ctx(org: &OrgId, t: &TenantId) -> TenantCtx {
    TenantCtx {
        tenant_id: t.clone(),
        org_id: org.clone(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 1,
        staff_epoch: 0,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
    }
}
fn j(s: &str) -> Value {
    serde_json::from_str(s).expect("json")
}

fn setup_db(org: &OrgId, tenant: &TenantId, fu: &str) -> Connection {
    let conn = Connection::open_in_memory().expect("sqlite");
    conn.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE core_organization(id TEXT PRIMARY KEY) STRICT;CREATE TABLE regc_package(id TEXT PRIMARY KEY) STRICT;CREATE TABLE sync_outbox(org_id TEXT,id TEXT,created_at INTEGER,idempotency_key TEXT,item_type TEXT,aggregate_id TEXT,logical_version INTEGER,payload TEXT,policy TEXT,status TEXT,attempt_count INTEGER) STRICT;CREATE TABLE sys_outbox(event_id TEXT PRIMARY KEY,org_id TEXT NOT NULL,topic TEXT NOT NULL,payload_jcs TEXT NOT NULL,status TEXT NOT NULL DEFAULT 'PENDING',occurred_at_ms INTEGER NOT NULL,created_at_ms INTEGER NOT NULL,tx_xid TEXT NOT NULL DEFAULT '0') STRICT;BEGIN IMMEDIATE;").expect("ddl");
    crate::adapters::tax::migrate(&conn).expect("tax");
    migrate(&conn).expect("0015");
    let (jur, pack, pkg, reg) = (
        "tax_01J0000000000000000000010J",
        "tax_01J0000000000000000000011P",
        "pkg_01J0000000000000000000011K",
        "tax_01J0000000000000000000012R",
    );
    conn.execute_batch(&format!("INSERT INTO core_organization(id) VALUES ('{org}');INSERT INTO regc_package(id) VALUES ('{pkg}');INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES ('{jur}','RU','COUNTRY','RU','RUB','2020-01-01');")).expect("seed1");
    let b = aifina_pack_ru_connector::bundled_archive(None);
    let pd = aifina_tax::domain::pack::PackData {
        parent: None,
        presets: Vec::new(),
        forms: BTreeMap::new(),
        schemas: BTreeMap::new(),
        catalog_attrs: serde_json::from_slice(&b.files["catalogs/catalog_attributes.json"])
            .expect("cat"),
        rules: serde_json::from_str(aifina_pack_ru_connector::BUNDLED_VAT_RULES_JSON)
            .expect("rules"),
        accounts: serde_json::from_str(aifina_pack_ru_connector::BUNDLED_COA_PROFILE_JSON)
            .expect("coa"),
        coverage: serde_json::from_slice(&b.files["catalogs/coverage_registry.json"]).expect("cov"),
    };
    let wasm = std::env::var("CARGO_TARGET_DIR").ok().and_then(|d| {
        std::fs::read(format!(
            "{d}/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm"
        ))
        .ok()
    });
    conn.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,module_bytes,pack_bytes,trust_state_jcs) VALUES (?1,?2,?3,'pack.ru.vat.2026',?4,'2026.9.0','0000000000000000000000000000000000000000000000000000000000000000','sig','ACTIVE',1000,?5,?6,?7,?8,X'504B','{}')", params![pack, tenant.as_str(), org.as_str(), jur, pkg, aifina_pack_ru_connector::BUNDLED_MANIFEST_JCS, canonicalize_jcs_string(&pd).expect("jcs"), wasm]).expect("pack");
    conn.execute_batch(&format!("INSERT INTO tax_regime(id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,jurisdiction_id,pack_install_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES ('{reg}','{org}',1000,'ru_ausn','{{}}','[]','[]','{jur}','{pack}','AUSN','TURNOVER_SIMPLIFIED','CASH','NO_CREDIT','MONTHLY','2026-01-01',1000,'{{}}');INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) VALUES ('{fu}','{tenant}','{org}','{jur}','{reg}','RUB',2,'2026-01-01',1000,'rsbu_94n');COMMIT;")).expect("seed2");
    conn
}

#[tokio::test]
async fn ausn_settle_query_outbox_rollback_and_post_commit_egress_smoke() {
    let (org, tenant) = (OrgId::generate(), TenantId::generate());
    let conn = setup_db(&org, &tenant, "tax_01J0000000000000000000020F");
    let ctx = mk_ctx(&org, &tenant);
    let run = |k, p: &Value, id| command(&conn, &ctx, k, p, id, 1_775_400_000_000);
    let q_ausn = |c: &TenantCtx, f| {
        query(&conn, c, "ru.regimes.ausn_settlement", &j(f))
            .expect("q")
            .data["settlements"]
            .as_array()
            .expect("a")
            .clone()
    };
    let pend = || -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM sys_outbox WHERE org_id=?1 AND topic=?2 AND status='PENDING'",
            params![org.as_str(), AUSN_MARKUP_OUTBOX_TOPIC],
            |r| r.get(0),
        )
        .expect("p")
    };

    let mut payload = j(
        r#"{"filing_unit_id":"tax_01J0000000000000000000020F","period_month":"2026-03","ausn_object":"INCOME_MINUS_EXP_20","is_ausn_authorized_bank":true,"avg_headcount":3,"branches_count":0,"ytd_income_before_month":{"minor":"50000000","currency":"RUB"},"prior_loss_pool":{"minor":"0","currency":"RUB"},"operations":[{"amount":{"minor":"100000000","currency":"RUB"},"classification":"TAXABLE_INC","confirmed":true},{"amount":{"minor":"95000000","currency":"RUB"},"classification":"TAXABLE_EXP","confirmed":true}],"submit_markup":true,"submitted_on":"2026-04-06"}"#,
    );
    conn.execute_batch("BEGIN IMMEDIATE").expect("tx");
    let res = j(&run("ru.regimes.ausn.settle", &payload, "idem-ausn-03")
        .expect("ok")
        .expect("h"));
    assert_eq!(res["status"], "MARKUP_SUBMITTED");
    assert_eq!(res["protocolVersion"], "1.3.3");
    assert_eq!(res["bankMarkupDeadlineOn"], "2026-04-07");
    assert_eq!(res["localProjectedTax"]["minor"], "3000000");
    assert_eq!(res["minTaxApplied"], true);
    assert_eq!(
        run("ru.regimes.ausn.settle", &payload, "idem-dup-03")
            .expect_err("dup")
            .status,
        409
    );
    conn.execute_batch("COMMIT").expect("commit");

    let rows = q_ausn(&ctx, r#"{"periodMonth":"2026-03"}"#);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["localProjectedTax"]["minor"], "3000000");
    assert_eq!(rows[0]["bankMarkupDeadlineOn"], "2026-04-07");
    assert!(q_ausn(&mk_ctx(&org, &TenantId::generate()), "{}").is_empty());
    let ev_sql =
        "SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic=?2 AND status='PENDING'";
    let ev = j(&conn
        .query_row::<String, _, _>(
            ev_sql,
            params![org.as_str(), AUSN_MARKUP_OUTBOX_TOPIC],
            |r| r.get(0),
        )
        .expect("ev"));
    assert_eq!(pend(), 1);
    assert_eq!(ev["protocolVersion"], "1.3.3");
    assert_eq!(ev["bankMarkupDeadlineOn"], "2026-04-07");

    let spy = Arc::new(Mutex::new(Vec::new()));
    let eg = Arc::new(SpyEgress(Arc::clone(&spy)));
    let disp =
        AusnBankMarkupOutboxDispatcher::new(eg, "ausn_bank", "https://ausn.bank/v1.3.3", None);
    let mut relay = SqliteAusnOutboxRelay::new(&conn);
    let sent = disp.relay_pending(&mut relay, &org).await.expect("relay");
    let calls = spy.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!((sent.len(), calls.len()), (1, 1));
    assert_eq!(
        calls[0].headers.get("X-Ausn-Protocol").map(String::as_str),
        Some("1.3.3")
    );

    payload["period_month"] = json!("2026-04");
    payload["submitted_on"] = json!("2026-05-06");
    conn.execute_batch("BEGIN IMMEDIATE").expect("rb");
    let _ = run("ru.regimes.ausn.settle", &payload, "idem-ausn-04").expect("rb ok");
    conn.execute_batch("ROLLBACK").expect("rollback");
    assert!(q_ausn(&ctx, r#"{"periodMonth":"2026-04"}"#).is_empty());
    assert_eq!(pend(), 0);
    assert_eq!(spy.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);

    conn.execute_batch("BEGIN IMMEDIATE").expect("regimes");
    assert_eq!(run("ru.regimes.psn.evaluate", &j(r#"{"filing_unit_id":"tax_01J0000000000000000000020F","patent_number":"PAT-2027-01","oktmo":"45000000","activity_code":"47.11","tax_year":2027,"valid_from":"2027-01-01","valid_to":"2027-12-31","potential_annual_income":{"minor":"100000000","currency":"RUB"},"prior_year_combined_income":{"minor":"1650000000","currency":"RUB"}}"#), "idem-psn-27").expect_err("psn").code, "aifina.tax.psn_cross_limit_breached");
    assert_eq!(j(&run("ru.regimes.tourist.evaluate", &j(r#"{"territory_code":"RU-SPE","tax_year":2026,"rate_num":0,"stay_days":3,"stay_net_ex_vat":{"minor":"900000","currency":"RUB"}}"#), "idem-t0").expect("t").expect("h"))["tax_amount"]["minor"], "30000");
    assert_eq!(j(&run("ru.regimes.property.verify", &j(r#"{"period_date":"2027-03-31","tax_kind":"PROPERTY_CADASTRAL","cadastral_or_base":{"minor":"1000000000","currency":"RUB"},"rate_num":2,"rate_den":100,"period_fraction_num":1,"period_fraction_den":4}"#), "idem-p27").expect("p").expect("h"))["suppress_knd_1110355"], true);
    conn.execute_batch("COMMIT").expect("commit regimes");
}
