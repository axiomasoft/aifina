//! Isolated PostgreSQL 19 tests for FinBridge quarantine admission separation (J14),
//! distinct responsible roles across conflict and VAT hint cases, pre/post-commit
//! transaction crash recovery, cross-org Paired FORCE RLS isolation, and closed-period
//! replay safety (J15).
#![forbid(unsafe_code)]

#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;
use support::metadata_database;
use support::metadata_database as database;
const DB: &str = "settle";
#[expect(
    dead_code,
    reason = "The licensed bus uses only placement and command helpers"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../aifina-api/tests/support/seated_bus.rs"]
mod seated_bus;

use aifina_bridges::finbridge::fixtures::{
    AccountingSetup, Case, Database, Result as FixtureResult,
    facts::{signed_fact, signed_payload, source},
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, OrgId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId, jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{PgPool, PgSemanticQuery, TenantPrologueCtx, begin_read_tx, begin_write_tx};
use aifina_store_sqlite::adapters::finbridge::service::{
    Admission, CheckpointRoute, FinBridgeProducerProfile, INGEST, REPLAY, Service,
    SubscriptionSource, TrustedSource,
};
use aifina_testkit::{
    finbridge::SettlementSetup,
    vat_scenario::fixtures::{BUYER_CONTRACT, BUYER_PARTY},
};
use ed25519_dalek::SigningKey;
use pg_databases::TestDatabases;
use seated_bus::SeatedBus;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{collections::BTreeMap, sync::Arc};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PAY_A_EXT_ID: &str = "9007199254749201";
const PAY_B_EXT_ID: &str = "9007199254749202";

struct SetupBus<'a>(&'a dyn CommandBus);

impl CommandBus for SetupBus<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let mut actor = ctx.clone();
            if cmd.command_key == "tax.install_pack" {
                actor.active_role_id = "org_admin".into();
            }
            self.0.dispatch(&actor, cmd).await
        })
    }
}

struct PgFixtureDb<'a>(&'a PgPool, &'a TenantCtx);

impl PgFixtureDb<'_> {
    async fn expect(&self, sql: &str, expected: &[&str]) -> FixtureResult<()> {
        let actual = self.rows(sql).await?;
        let want: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
        if actual != want {
            return Err(format!("SQL `{sql}` expected {want:?}, got {actual:?}").into());
        }
        Ok(())
    }
}

impl Database for PgFixtureDb<'_> {
    const PG: bool = true;
    async fn execute(&self, sql: &str) -> FixtureResult<()> {
        let mut tx = begin_write_tx(
            self.0,
            &TenantPrologueCtx::from_verified_tenant_ctx(self.1, 1, false)?,
        )
        .await?;
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
        Ok(())
    }
    async fn rows(&self, sql: &str) -> FixtureResult<Vec<String>> {
        Ok(sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
            .fetch_all(self.0)
            .await?)
    }
    async fn snapshot(&self, table: &str) -> FixtureResult<Vec<String>> {
        self.rows(&format!(
            "SELECT to_jsonb(t)::text FROM {table} t ORDER BY 1"
        ))
        .await
    }
}

fn new_owner_ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn service_ctx(base: &TenantCtx) -> TenantCtx {
    TenantCtx {
        actor_kind: ActorKind::Service,
        active_role_id: "chief_accountant".into(),
        ..base.clone()
    }
}

fn bind_service(
    ctx: &TenantCtx,
    signer: &SigningKey,
    subscriber_ref: &str,
) -> TestResult<Arc<Service>> {
    Ok(Arc::new(Service {
        admission: Admission::default(),
        checkpoint_route: Some(CheckpointRoute {
            origin: "https://subledger.test".into(),
            pin: "ab".repeat(32),
            kid: "billing".into(),
            key: SigningKey::from_bytes(&[1; 32]).verifying_key(),
            opening: None,
            earliest_date: BusinessDate::new(2026, 1, 1)?,
            currencies: [CurrencyCode::RUB].into(),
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
            profile: FinBridgeProducerProfile::generic(),
            tenant_id: ctx.tenant_id.clone(),
            tenant_ref: "tenant".into(),
            subscriber_ref: subscriber_ref.into(),
            source: TrustedSource {
                org_id: ctx.org_id.clone(),
                installation_ref: "inst_cloud_ru1".into(),
                environment: "prod".into(),
                seller_ref: "seller_example_ooo".into(),
                keys: BTreeMap::from([("billing".into(), signer.verifying_key())]),
            },
        },
    }))
}

struct PgStand {
    pg: TestDatabases,
    owner: PgPool,
    runtime: PgPool,
    primary: TenantCtx,
    neighbor: TenantCtx,
    bus: SeatedBus,
    query: PgSemanticQuery,
}

impl PgStand {
    async fn fresh(db_name: &'static str) -> TestResult<Self> {
        let pg =
            TestDatabases::create(
                "finbridge_quarantine_cases",
                db_name,
                None,
                async |_| Ok(()),
            )
            .await?;
        let owner = pg.superuser(pg.src_db).await?;
        metadata_database::apply_dp_ddl(&owner).await?;
        let primary = new_owner_ctx();
        let neighbor = new_owner_ctx();
        for ctx in [&primary, &neighbor] {
            metadata_database::seed_pg_org_and_accounts(
                &owner,
                ctx.tenant_id.as_str(),
                ctx.org_id.as_str(),
                1,
                "ACTIVE",
                false,
            )
            .await?;
        }
        PgFixtureDb(&owner, &primary)
            .execute(
                "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,\
                 rounding_mode_amount,rounding_mode_price,created_at) \
                 VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) \
                 ON CONFLICT(code) DO NOTHING",
            )
            .await?;
        let stand = Self::bind(pg, owner, primary, neighbor, None).await?;
        let db = PgFixtureDb(&stand.owner, &stand.primary);
        SettlementSetup
            .seed(
                &db,
                &SetupBus(&stand.bus),
                &stand.primary,
                Case::Osno,
                jiff::Timestamp::now().as_second(),
            )
            .await?;
        let org = &stand.primary.org_id;
        let doc_a = DocumentId::generate();
        let doc_b = DocumentId::generate();
        let link_a = PrefixedUlid::generate("ext")?;
        let link_b = PrefixedUlid::generate("ext")?;
        db.execute(&format!(
            "UPDATE bnk_statement_tx SET amount_minor = 100000 WHERE id = 'bnk_01J00000000000000000000004'; \
             INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
             VALUES('{doc_a}','{org}',1,'vat_advance_22','FB-Q1',1,'2026-04-02','POSTED','RUB',100000,18033,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
             INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
             VALUES('{doc_b}','{org}',1,'vat_advance_22','FB-Q2',1,'2026-04-02','POSTED','RUB',50000,9016,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
             INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) \
             VALUES('{link_a}','{org}','SUBLEDGER','document','{PAY_A_EXT_ID}','{doc_a}',1); \
             INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) \
             VALUES('{link_b}','{org}','SUBLEDGER','document','{PAY_B_EXT_ID}','{doc_b}',1);"
        ))
        .await?;
        Ok(stand)
    }

    async fn bind(
        pg: TestDatabases,
        owner: PgPool,
        primary: TenantCtx,
        neighbor: TenantCtx,
        existing_grant: Option<aifina_ports::licensing::seat_lease::SeatLeaseGrant>,
    ) -> TestResult<Self> {
        let runtime = PgPool::connect(&pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw")).await?;
        let scoped: bool = sqlx::query_scalar(
            "SELECT current_user='aifina_runtime' \
             AND pg_has_role(current_user,'axioma_app','USAGE') \
             AND row_security_active('public.finbridge_quarantine'::regclass) \
             AND row_security_active('public.finbridge_inbox_fact'::regclass)",
        )
        .fetch_one(&runtime)
        .await?;
        assert!(scoped, "PG19 test requires RLS-constrained runtime pool");
        let router = journal_host::placement(&runtime, &[&primary, &neighbor]);
        let bus = match existing_grant {
            Some(grant) => SeatedBus {
                bus: licensed_bus::licensed_bus(
                    aifina_store_pg::PgCommandBus::new(router.clone(), Arc::default()),
                    router.clone(),
                )?,
                grant,
            },
            None => SeatedBus::open(router.clone(), &primary, true).await?,
        };
        Ok(Self {
            pg,
            owner,
            runtime,
            primary,
            neighbor,
            bus,
            query: PgSemanticQuery::new(router),
        })
    }

    async fn reopen(self) -> TestResult<Self> {
        let grant = self.bus.grant;
        self.runtime.close().await;
        self.owner.close().await;
        let owner = self.pg.superuser(self.pg.src_db).await?;
        Self::bind(self.pg, owner, self.primary, self.neighbor, Some(grant)).await
    }

    fn db(&self) -> PgFixtureDb<'_> {
        PgFixtureDb(&self.owner, &self.primary)
    }
}

async fn send(
    svc: &Arc<Service>,
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    op: &str,
    payload: Value,
) -> Result<CommandReceipt, ProblemDetails> {
    let mut call = ctx.clone();
    call.correlation_id = CommandReceiptId::generate();
    svc.dispatch(bus, &call, op, payload).await
}

fn payment_fact(
    key: &SigningKey,
    after: i64,
    cursor: &str,
    agg: &str,
    amount: &str,
    doc_id: &str,
    vat: &str,
) -> TestResult<Value> {
    let id = json!({
        "aggregateRef": agg,
        "environment": "prod",
        "factType": "payment.captured",
        "installationRef": "inst_cloud_ru1",
        "revision": 1,
        "sellerRef": "seller_example_ooo",
    });
    let sref = format!("sha256:{}", jcs_sha256_hex(&id)?);
    Ok(signed_fact(key, after, 0, |f| {
        f["cursorSeq"] = json!(cursor);
        f["aggregateRef"] = json!(agg);
        f["money"]["amount"] = json!(amount);
        f["externalLegalDocId"] = json!(doc_id);
        f["taxContext"]["vatRateCode"] = json!(vat);
        f["sourceFactRef"] = json!(sref);
    }))
}

/// J14 + J15 on PG19: reject untrusted/unknown types without advancing cursor, quarantine
/// future version + missing parent with distinct roles, survive pre-commit abort and pool
/// reopen, prevent duplicate cases on retry, enforce cross-org Paired FORCE RLS isolation,
/// and keep closed period free of automatic postings on replay.
#[tokio::test]
async fn pg_quarantine_filters_roles_rls_crash_and_closed_period_replay() -> TestResult {
    let stand = PgStand::fresh("h11c_quarantine").await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let base_ctx = service_ctx(&stand.primary);
    let neighbor_ctx = service_ctx(&stand.neighbor);
    let svc = bind_service(&base_ctx, &key, "accounting")?;
    let neighbor_svc = bind_service(&neighbor_ctx, &key, "other_org_accounting")?;
    svc.prepare(&stand.bus, &stand.query, &base_ctx).await?;

    // J14 negatives: bad signature, foreign seller, unknown factType, wrong schema prefix.
    let mut bad_sig = signed_fact(&key, 0, 0, |f| f["cursorSeq"] = json!("1"));
    bad_sig["signature"] = json!("ed25519;kid=billing;sig=AAAA");
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, bad_sig)
            .await
            .err()
            .ok_or("expected bad signature refusal")?
            .status,
        422
    );

    let foreign = signed_fact(&key, 0, 0, |f| {
        f["cursorSeq"] = json!("1");
        f["sellerRef"] = json!("other_seller");
    });
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, foreign)
            .await
            .err()
            .ok_or("expected foreign seller refusal")?
            .status,
        422
    );

    let mut unk_type = signed_fact(&key, 0, 0, |f| {
        f["cursorSeq"] = json!("1");
        f["factType"] = json!("mystery.custom");
    });
    let raw_unk: Value = serde_json::from_str(unk_type["body"].as_str().ok_or("missing body")?)?;
    let sealed = signed_payload(&key, 0, &raw_unk);
    unk_type["body"] = sealed["body"].clone();
    unk_type["signature"] = sealed["signature"].clone();
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, unk_type)
            .await
            .err()
            .ok_or("expected unknown factType refusal")?
            .status,
        422
    );

    let wrong_prefix = signed_fact(&key, 0, 0, |f| {
        f["cursorSeq"] = json!("1");
        f["schema"] = json!("other.accounting.fact.v2");
        f["factType"] = json!("future.event");
    });
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, wrong_prefix)
            .await
            .err()
            .ok_or("expected mismatched schema prefix refusal")?
            .status,
        422
    );

    let p0 = svc.prefix(&stand.query, &base_ctx).await?;
    assert_eq!((p0.processed, p0.pending, p0.confirmed), (0, 0, 0));
    stand
        .db()
        .expect("SELECT count(*)::text FROM finbridge_quarantine", &["0"])
        .await?;

    // J14 positives: future schema v2 (cursor 1) and missing originalFactRef (cursor 2).
    let future_v2 = signed_fact(&key, 0, 0, |f| {
        f["cursorSeq"] = json!("1");
        f["schema"] = json!("finbridge.accounting.fact.v2");
        f["factType"] = json!("future.event");
    });
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, future_v2)
            .await?
            .data["outcome"],
        "QUARANTINED"
    );

    let missing_ref = signed_fact(&key, 1, 1, |f| {
        f["cursorSeq"] = json!("2");
        f["originalFactRef"] = json!(format!("sha256:{}", "a".repeat(64)));
    });
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, missing_ref)
            .await?
            .data["outcome"],
        "QUARANTINED"
    );

    // Post pay_a (cursor 3) and pay_b (cursor 4).
    let pay_a = payment_fact(
        &key,
        2,
        "3",
        "pay_q_a",
        "1000.00",
        PAY_A_EXT_ID,
        "VAT_22_122",
    )?;
    let pay_b = payment_fact(
        &key,
        3,
        "4",
        "pay_q_b",
        "500.00",
        PAY_B_EXT_ID,
        "VAT_22_122",
    )?;
    let pay_a_ref = source(&pay_a);
    let pay_b_ref = source(&pay_b);
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, pay_a).await?.data["outcome"],
        "POSTED"
    );
    assert_eq!(
        send(&svc, &stand.bus, &base_ctx, INGEST, pay_b).await?.data["outcome"],
        "POSTED"
    );

    // J15 pre-commit crash inside PG19 transaction: abort quarantine INSERT and verify rollback.
    let conflict = payment_fact(
        &key,
        4,
        "5",
        "pay_q_a",
        "1000.01",
        PAY_A_EXT_ID,
        "VAT_22_122",
    )?;
    assert_eq!(source(&conflict), pay_a_ref);
    stand
        .db()
        .execute(
            "CREATE FUNCTION abort_quarantine_insert() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN RAISE EXCEPTION 'simulated crash before quarantine commit'; END; $$; \
             CREATE TRIGGER abort_quarantine_insert BEFORE INSERT ON finbridge_quarantine \
             FOR EACH ROW EXECUTE FUNCTION abort_quarantine_insert();",
        )
        .await?;
    let err = send(&svc, &stand.bus, &base_ctx, INGEST, conflict.clone())
        .await
        .err()
        .ok_or("expected PG19 quarantine insert abort")?;
    assert!(err.status >= 500, "unexpected error: {err:?}");
    stand
        .db()
        .execute(
            "DROP TRIGGER abort_quarantine_insert ON finbridge_quarantine; \
             DROP FUNCTION abort_quarantine_insert();",
        )
        .await?;
    assert_eq!(svc.prefix(&stand.query, &base_ctx).await?.processed, 4);
    stand
        .db()
        .expect("SELECT count(*)::text FROM finbridge_quarantine", &["2"])
        .await?;

    // Retry after crash: saves conflict case once; repeat retry does NOT create a second case.
    let r5 = send(&svc, &stand.bus, &base_ctx, INGEST, conflict.clone()).await?;
    assert_eq!(r5.data["outcome"], "QUARANTINED");
    let conflict_id = r5.data["aggregateId"]
        .as_str()
        .ok_or("missing conflict id")?
        .to_owned();
    let r5_dup = send(&svc, &stand.bus, &base_ctx, INGEST, conflict).await?;
    assert!(r5_dup.idempotency_replayed);
    assert_eq!(r5_dup.data["aggregateId"], conflict_id);
    stand
        .db()
        .expect("SELECT count(*)::text FROM finbridge_quarantine", &["3"])
        .await?;

    // Save VAT hint mismatch on pay_b (methodologist).
    let vat_mismatch = payment_fact(
        &key,
        5,
        "6",
        "pay_q_b",
        "500.00",
        PAY_B_EXT_ID,
        "VAT_10_110",
    )?;
    assert_eq!(source(&vat_mismatch), pay_b_ref);
    let r6 = send(&svc, &stand.bus, &base_ctx, INGEST, vat_mismatch).await?;
    assert_eq!(r6.data["outcome"], "QUARANTINED");
    let vat_hint_id = r6.data["aggregateId"]
        .as_str()
        .ok_or("missing vat hint id")?
        .to_owned();

    // Cross-org isolation: neighbor cannot access primary's service (403) or rows via RLS (0).
    let cross = svc.inspect(&stand.query, &neighbor_ctx, json!({})).await;
    assert_eq!(
        cross.err().ok_or("expected 403 cross-org read")?.status,
        403
    );
    assert!(
        neighbor_svc
            .inspect(&stand.query, &neighbor_ctx, json!({}))
            .await?
            .data
            .is_null()
    );
    let mut rls_tx = begin_read_tx(
        &stand.runtime,
        &TenantPrologueCtx::from_verified_tenant_ctx(&neighbor_ctx, 1, false)?,
    )
    .await?;
    let visible_to_neighbor: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_quarantine")
        .fetch_one(rls_tx.conn())
        .await?;
    rls_tx.commit().await?;
    assert_eq!(visible_to_neighbor, 0);

    // Close April 2026 period mid-review via valid transitions (OPEN -> SOFT_CLOSED -> HARD_CLOSED).
    stand.db().execute("UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1 WHERE book_code='RSBU' AND period_id='2026-04'").await?;
    stand.db().execute("UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1 WHERE book_code='RSBU' AND period_id='2026-04'").await?;

    // Close all PG pools and reopen to simulate process restart after commit and period close.
    drop(svc);
    drop(neighbor_svc);
    let stand = stand.reopen().await?;
    let svc = bind_service(&base_ctx, &key, "accounting")?;
    svc.prepare(&stand.bus, &stand.query, &base_ctx).await?;

    assert_eq!(svc.prefix(&stand.query, &base_ctx).await?.processed, 6);
    assert!(
        svc.inspect(
            &stand.query,
            &base_ctx,
            json!({"quarantineReason": "BAD_REASON"})
        )
        .await
        .is_err()
    );
    for (reason, role) in [
        ("UNKNOWN_SCHEMA_VERSION", "integrator"),
        ("MISSING_ORIGINAL_FACT_REF", "accountant"),
        ("PAYLOAD_CONFLICT_SAME_FACT_REF", "source_owner"),
        ("VAT_HINT_MISMATCH", "methodologist"),
    ] {
        let data = svc
            .inspect(&stand.query, &base_ctx, json!({"quarantineReason": reason}))
            .await?
            .data;
        let rows = data["openings"]
            .as_array()
            .ok_or("missing openings array")?;
        assert_eq!(rows.len(), 1, "reason={reason}");
        assert_eq!(rows[0]["quarantine_reason_code"], reason);
        assert_eq!(rows[0]["responsible_role"], role);
    }

    // Replay both J15 cases in closed period: original decisions preserved, 0 new postings.
    let rc = send(
        &svc,
        &stand.bus,
        &base_ctx,
        REPLAY,
        json!({"opening": conflict_id, "attempt": CommandReceiptId::generate()}),
    )
    .await?;
    assert_eq!(rc.data["outcome"], "PAYLOAD_CONFLICT_SAME_FACT_REF");
    let rv = send(
        &svc,
        &stand.bus,
        &base_ctx,
        REPLAY,
        json!({"opening": vat_hint_id, "attempt": CommandReceiptId::generate()}),
    )
    .await?;
    assert_eq!(rv.data["outcome"], "VAT_HINT_MISMATCH");

    // Fresh fact targeting the closed period cannot auto-post.
    let fresh = payment_fact(
        &key,
        6,
        "7",
        "pay_q_fresh",
        "1000.00",
        PAY_A_EXT_ID,
        "VAT_22_122",
    )?;
    assert!(
        send(&svc, &stand.bus, &base_ctx, INGEST, fresh)
            .await
            .is_err()
    );
    stand
        .db()
        .expect("SELECT count(*)::text FROM finbridge_inbox_fact", &["2"])
        .await?;
    stand
        .db()
        .expect(
            "SELECT count(*)::text FROM finbridge_quarantine WHERE status='OPEN'",
            &["4"],
        )
        .await?;
    Ok(())
}
