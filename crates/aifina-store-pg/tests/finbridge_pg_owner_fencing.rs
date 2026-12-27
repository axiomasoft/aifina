//! Isolated PostgreSQL 19 tests for transaction-scoped FinBridge subscription owner fencing,
//! two-connection handover/progress serialization in both race orders, crash before/after commit,
//! restored-copy closure, rollback to a new generation, and Paired FORCE RLS isolation (J27, J29).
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
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{
    PgPool, PgSemanticQuery, PgStoreError, PgTx2Hook, TenantPrologueCtx,
    adapters::finbridge::{LateAckRecord, OwnerState},
    begin_read_tx, begin_write_tx, with_pg_tx_hook,
};
use aifina_store_sqlite::adapters::finbridge::service::{
    Admission, CheckpointRoute, FinBridgeProducerProfile, INGEST, Service, SubscriptionSource,
    TrustedSource,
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
use tokio::{
    sync::Barrier,
    time::{Duration, timeout},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PAY_DOC_EXT_ID: &str = "9007199254749141";
const REFUND_DOC_EXT_ID: &str = "9007199254749142";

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
    let mut ctx = base.clone();
    ctx.actor_kind = ActorKind::Service;
    ctx.active_role_id = "chief_accountant".into();
    ctx
}

fn bind_service_with_admission(
    ctx: &TenantCtx,
    signer: &SigningKey,
    admission: Admission,
) -> TestResult<Arc<Service>> {
    Ok(Arc::new(Service {
        admission,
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
            subscriber_ref: "accounting".into(),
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

struct PgOwnerStand {
    pg: TestDatabases,
    owner: PgPool,
    runtime: PgPool,
    primary_owner: TenantCtx,
    neighbor_owner: TenantCtx,
    primary_bus: SeatedBus,
    query: PgSemanticQuery,
}

impl PgOwnerStand {
    async fn fresh(db_name: &'static str) -> TestResult<Self> {
        let pg = TestDatabases::create("finbridge_owner_fencing", db_name, None, async |_| Ok(()))
            .await?;
        let owner = pg.superuser(pg.src_db).await?;
        static DDL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        {
            let _guard = DDL.lock().await;
            metadata_database::apply_dp_ddl(&owner).await?;
        }
        let primary_owner = new_owner_ctx();
        let neighbor_owner = new_owner_ctx();
        for ctx in [&primary_owner, &neighbor_owner] {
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
        PgFixtureDb(&owner, &primary_owner)
            .execute(
                "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,\
                 rounding_mode_amount,rounding_mode_price,created_at) \
                 VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) \
                 ON CONFLICT(code) DO NOTHING",
            )
            .await?;
        let stand = Self::bind(pg, owner, primary_owner, neighbor_owner, None).await?;
        stand.seed_primary_accounting().await?;
        Ok(stand)
    }

    async fn bind(
        pg: TestDatabases,
        owner: PgPool,
        primary_owner: TenantCtx,
        neighbor_owner: TenantCtx,
        existing_grant: Option<aifina_ports::licensing::seat_lease::SeatLeaseGrant>,
    ) -> TestResult<Self> {
        let db_name = pg.src_db;
        Self::bind_db(
            pg,
            db_name,
            owner,
            primary_owner,
            neighbor_owner,
            existing_grant,
        )
        .await
    }

    async fn bind_db(
        pg: TestDatabases,
        db_name: &str,
        owner: PgPool,
        primary_owner: TenantCtx,
        neighbor_owner: TenantCtx,
        existing_grant: Option<aifina_ports::licensing::seat_lease::SeatLeaseGrant>,
    ) -> TestResult<Self> {
        let runtime = PgPool::connect(&pg.dsn(db_name, "aifina_runtime", "aifina_rt_pw")).await?;
        let scoped: bool = sqlx::query_scalar(
            "SELECT current_user='aifina_runtime' \
             AND pg_has_role(current_user,'axioma_app','USAGE') \
             AND row_security_active('public.finbridge_inbox_fact'::regclass) \
             AND row_security_active('public.finbridge_stream'::regclass) \
             AND row_security_active('public.org_setting'::regclass)",
        )
        .fetch_one(&runtime)
        .await?;
        assert!(
            scoped,
            "FinBridge PG owner fencing tests require the RLS-constrained application pool"
        );
        let router = journal_host::placement(&runtime, &[&primary_owner, &neighbor_owner]);
        let primary_bus = match existing_grant {
            Some(grant) => {
                let bus = licensed_bus::licensed_bus(
                    aifina_store_pg::PgCommandBus::new(router.clone(), Arc::default()),
                    router.clone(),
                )?;
                SeatedBus { bus, grant }
            }
            None => SeatedBus::open(router.clone(), &primary_owner, true).await?,
        };
        Ok(Self {
            pg,
            owner,
            runtime,
            primary_owner,
            neighbor_owner,
            primary_bus,
            query: PgSemanticQuery::new(router),
        })
    }

    async fn seed_primary_accounting(&self) -> TestResult {
        let db = PgFixtureDb(&self.owner, &self.primary_owner);
        let signed_at = jiff::Timestamp::now().as_second();
        SettlementSetup
            .seed(
                &db,
                &SetupBus(&self.primary_bus),
                &self.primary_owner,
                Case::Osno,
                signed_at,
            )
            .await?;
        let org = &self.primary_owner.org_id;
        let pay_doc = DocumentId::generate();
        let ref_doc = DocumentId::generate();
        let pay_link = PrefixedUlid::generate("ext")?;
        let ref_link = PrefixedUlid::generate("ext")?;
        db.execute(&format!(
            "UPDATE bnk_statement_tx SET amount_minor = 100000 \
             WHERE id = 'bnk_01J00000000000000000000004'; \
             INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
             VALUES('{pay_doc}','{org}',1,'vat_advance_22','FB-X03B',1,'2026-04-02','POSTED','RUB',100000,18033,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
             INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
             VALUES('{ref_doc}','{org}',1,'cash_refund','RF-X03B',1,'2026-04-10','POSTED','RUB',-25000,-4508,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
             INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) \
             VALUES('{pay_link}','{org}','SUBLEDGER','document','{PAY_DOC_EXT_ID}','{pay_doc}',1); \
             INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) \
             VALUES('{ref_link}','{org}','SUBLEDGER','document','{REFUND_DOC_EXT_ID}','{ref_doc}',1);"
        ))
        .await?;
        Ok(())
    }

    async fn reopen(self) -> TestResult<Self> {
        let grant = self.primary_bus.grant;
        self.runtime.close().await;
        self.owner.close().await;
        let owner = self.pg.superuser(self.pg.src_db).await?;
        Self::bind(
            self.pg,
            owner,
            self.primary_owner,
            self.neighbor_owner,
            Some(grant),
        )
        .await
    }

    async fn clone_to_backup(self, backup_db: &str) -> TestResult<(Self, PgPool)> {
        let src_db = self.pg.src_db;
        let grant = self.primary_bus.grant;
        self.runtime.close().await;
        self.owner.close().await;
        let admin = self.pg.superuser("postgres").await?;
        let sql: String = sqlx::query_scalar(
            "SELECT format('CREATE DATABASE %I TEMPLATE %I', $1::text, $2::text)",
        )
        .bind(backup_db)
        .bind(src_db)
        .fetch_one(&admin)
        .await?;
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&admin).await?;
        admin.close().await;
        let backup_runtime =
            PgPool::connect(&self.pg.dsn(backup_db, "aifina_runtime", "aifina_rt_pw")).await?;
        let owner = self.pg.superuser(src_db).await?;
        let stand = Self::bind(
            self.pg,
            owner,
            self.primary_owner,
            self.neighbor_owner,
            Some(grant),
        )
        .await?;
        Ok((stand, backup_runtime))
    }

    async fn primary_finbridge_counts(&self) -> TestResult<(i64, i64, i64)> {
        let mut tx = begin_read_tx(
            &self.runtime,
            &TenantPrologueCtx::from_verified_tenant_ctx(&self.primary_owner, 1, false)?,
        )
        .await?;
        let groups: i64 =
            sqlx::query_scalar("SELECT count(*) FROM finbridge_fact_posting_group WHERE org_id=$1")
                .bind(self.primary_owner.org_id.as_str())
                .fetch_one(tx.conn())
                .await?;
        let inbox: i64 =
            sqlx::query_scalar("SELECT count(*) FROM finbridge_inbox_fact WHERE org_id=$1")
                .bind(self.primary_owner.org_id.as_str())
                .fetch_one(tx.conn())
                .await?;
        let cash_minor: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(gross_minor), 0)::bigint FROM finbridge_balance \
             WHERE org_id=$1 AND balance_kind='LOT'",
        )
        .bind(self.primary_owner.org_id.as_str())
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok((groups, inbox, cash_minor))
    }

    async fn rewind_license_clock(&self) -> TestResult<i64> {
        let stale_hwm = jiff::Timestamp::now().as_second() - 60;
        let rewound = sqlx::query(
            "UPDATE public.lic_clock_anchor \
             SET hwm_epoch_secs = $1 \
             WHERE scope_key IN (SELECT scope_key FROM public.lic_scope_state WHERE account_id = $2)",
        )
        .bind(stale_hwm)
        .bind(self.primary_owner.tenant_id.as_str())
        .execute(&self.owner)
        .await?;
        assert_eq!(rewound.rows_affected(), 1);
        Ok(stale_hwm)
    }

    async fn license_clock_hwm(&self) -> TestResult<i64> {
        let hwm: i64 = sqlx::query_scalar(
            "SELECT c.hwm_epoch_secs \
             FROM public.lic_clock_anchor c \
             JOIN public.lic_scope_state s ON s.scope_key = c.scope_key \
             WHERE s.account_id = $1",
        )
        .bind(self.primary_owner.tenant_id.as_str())
        .fetch_one(&self.owner)
        .await?;
        Ok(hwm)
    }
}

fn payment_fact_41(key: &SigningKey) -> Value {
    signed_fact(key, 0, 0, |f| {
        f["cursorSeq"] = json!("41");
        f["money"]["amount"] = json!("1000.00");
        f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    })
}

fn refund_fact_42(key: &SigningKey, payment_ref: &str) -> Value {
    signed_fact(key, 41, 1, |f| {
        f["cursorSeq"] = json!("42");
        f["economicDate"] = json!("2026-04-10");
        f["originalFactRef"] = json!(payment_ref);
        f["money"]["amount"] = json!("250.00");
        f["externalLegalDocId"] = json!(REFUND_DOC_EXT_ID);
    })
}

fn ack_evidence(svc: &Service, key: &SigningKey, cursor: i64) -> TestResult<(String, String)> {
    let mut body = json!(svc.source.ack_receipt_envelope());
    body["ackedCursorSeq"] = json!(cursor.to_string());
    let signed = signed_payload(key, 0, &body);
    Ok((
        signed["body"].as_str().ok_or("missing ack body")?.into(),
        signed["signature"]
            .as_str()
            .ok_or("missing ack signature")?
            .into(),
    ))
}

async fn wait_for_advisory_waiter(owner: &PgPool) -> Result<(), PgStoreError> {
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
                SELECT 1 FROM pg_locks \
                WHERE database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
                  AND locktype = 'advisory' \
                  AND NOT granted \
             )",
        )
        .fetch_one(owner)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        if waiting {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// J27 + rollback + Paired FORCE RLS isolation on PostgreSQL 19:
/// - `old` gen 7 ingests & confirms 41 (+100000 minor).
/// - Handover freezes gen 7 and activates `new` gen 8 (with idempotent & conflict checks).
/// - After pool reopen (process restart), restarted `old` gen 7 replays saved ACK 41 (same
///   idempotency key!) and attempts ingest 42 + ACK 42 -> ALL rejected with 403
///   `aifina.finbridge.stale_owner_generation` BEFORE `claim_idempotency_lease_pg19`;
///   zero cached receipt returned, zero local writes, P=Q=C=41 unchanged.
/// - Late ACK is archived in append-only owner log without advancing C/Q/P.
/// - Active `new` gen 8 ingests & confirms refund 42 (-25000 minor -> 2 groups, 75000 minor).
/// - Rollback freezes gen 8 at 42 and activates `old` gen 9 -> gen 7 & 8 both rejected.
/// - Neighbor org under Paired FORCE RLS sees 0 rows in primary org's `org_setting` & stream.
#[tokio::test]
async fn j27_pg_stale_owner_restart_blocks_cached_ack_and_new_writes() -> TestResult {
    let stand = PgOwnerStand::fresh("owner_j27").await?;
    let signer = SigningKey::from_bytes(&[31; 32]);
    let svc_ctx = service_ctx(&stand.primary_owner);
    let fact41 = payment_fact_41(&signer);
    let pay_ref = source(&fact41);
    let fact42 = refund_fact_42(&signer, &pay_ref);

    let old_svc = bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("old", 7))?;
    let lease7 = old_svc
        .activate_owner(&stand.primary_bus, &svc_ctx, "old", 7, 0, "op-init-7")
        .await?;
    assert_eq!(lease7.owner, "old");
    assert_eq!(lease7.generation, 7);
    assert_eq!(lease7.state, OwnerState::Active);
    old_svc
        .prepare(&stand.primary_bus, &stand.query, &svc_ctx)
        .await?;

    // Ingest payment 41 (+100000 minor) and confirm ACK 41.
    old_svc
        .dispatch(&stand.primary_bus, &svc_ctx, INGEST, fact41)
        .await?;
    let (ack41_body, ack41_sig) = ack_evidence(&old_svc, &signer, 41)?;
    old_svc
        .confirm(
            &stand.primary_bus,
            &svc_ctx,
            41,
            ack41_body.clone(),
            ack41_sig.clone(),
        )
        .await?;
    let p41 = old_svc.prefix(&stand.query, &svc_ctx).await?;
    assert_eq!((p41.processed, p41.pending, p41.confirmed), (41, 41, 41));
    assert_eq!(stand.primary_finbridge_counts().await?, (1, 1, 100_000));

    // Freeze old gen 7 (idempotent retry + conflict check) and activate new gen 8.
    let frozen7 = old_svc
        .freeze_owner(
            &stand.primary_bus,
            &svc_ctx,
            Some("old"),
            Some(7),
            "op-freeze-7",
        )
        .await?;
    assert_eq!(frozen7.state, OwnerState::Frozen);
    let frozen7_retry = old_svc
        .freeze_owner(
            &stand.primary_bus,
            &svc_ctx,
            Some("old"),
            Some(7),
            "op-freeze-7",
        )
        .await?;
    assert_eq!(frozen7_retry, frozen7);
    let conflict = old_svc
        .freeze_owner(
            &stand.primary_bus,
            &svc_ctx,
            Some("old"),
            Some(6),
            "op-freeze-7",
        )
        .await
        .expect_err("reusing operationRef with different expectedGeneration must conflict");
    assert_eq!(conflict.status, 409);
    assert_eq!(conflict.code, "aifina.finbridge.owner_conflict");

    let new_svc = bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("new", 8))?;
    let lease8 = new_svc
        .activate_owner(&stand.primary_bus, &svc_ctx, "new", 8, 7, "op-activate-8")
        .await?;
    assert_eq!((lease8.owner.as_str(), lease8.generation), ("new", 8));
    let lease8_retry = new_svc
        .activate_owner(&stand.primary_bus, &svc_ctx, "new", 8, 7, "op-activate-8")
        .await?;
    assert_eq!(lease8_retry, lease8);

    // Simulate process restart by closing and reopening PG pools.
    let stand = stand.reopen().await?;

    // Active new gen 8 prepares cleanly.
    let new_svc = bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("new", 8))?;
    new_svc
        .prepare(&stand.primary_bus, &stand.query, &svc_ctx)
        .await?;

    // J27: Restarted stale old gen 7 with active local gate attempts:
    // (a) prepare -> rejected;
    // (b) saved ACK 41 (same idempotency key already in cmd_receipt!) -> rejected with 403,
    //     NO cached receipt returned;
    // (c) ingest 42 -> rejected;
    // (d) ACK 42 -> rejected.
    let stale_old_prepare =
        bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("old", 7))?;
    let err_prepare = stale_old_prepare
        .prepare(&stand.primary_bus, &stand.query, &svc_ctx)
        .await
        .expect_err("stale gen 7 prepare must fail");
    assert_eq!(err_prepare.status, 403);
    assert_eq!(err_prepare.code, "aifina.finbridge.stale_owner_generation");

    // Simulate a stale old gen 7 worker that still has an active in-memory admission gate.
    let stale_old_live =
        bind_service_with_admission(&svc_ctx, &signer, Admission::historical_fixture())?;
    stale_old_live.admission.bind_owner("old", 7);

    let err_cached_ack41 = stale_old_live
        .confirm(
            &stand.primary_bus,
            &svc_ctx,
            41,
            ack41_body.clone(),
            ack41_sig.clone(),
        )
        .await
        .expect_err("replayed saved ACK 41 from stale gen 7 must NOT return cached receipt");
    assert_eq!(err_cached_ack41.status, 403);
    assert_eq!(
        err_cached_ack41.code,
        "aifina.finbridge.stale_owner_generation"
    );

    let err_ingest42 = stale_old_live
        .dispatch(&stand.primary_bus, &svc_ctx, INGEST, fact42.clone())
        .await
        .expect_err("stale gen 7 ingest 42 must fail");
    assert_eq!(err_ingest42.status, 403);
    assert_eq!(err_ingest42.code, "aifina.finbridge.stale_owner_generation");

    let (ack42_body, ack42_sig) = ack_evidence(&new_svc, &signer, 42)?;
    let err_ack42 = stale_old_live
        .confirm(
            &stand.primary_bus,
            &svc_ctx,
            42,
            ack42_body.clone(),
            ack42_sig.clone(),
        )
        .await
        .expect_err("stale gen 7 ACK 42 must fail");
    assert_eq!(err_ack42.status, 403);
    assert_eq!(err_ack42.code, "aifina.finbridge.stale_owner_generation");

    // Verify P=Q=C=41 and 1 posting group / 100000 minor completely untouched.
    let after_j27 = new_svc.prefix(&stand.query, &svc_ctx).await?;
    assert_eq!(
        (after_j27.processed, after_j27.pending, after_j27.confirmed),
        (41, 41, 41)
    );
    assert_eq!(stand.primary_finbridge_counts().await?, (1, 1, 100_000));

    // Archive late ACK response in append-only owner log without advancing C/Q/P.
    new_svc
        .archive_late_ack(
            &stand.primary_bus,
            &svc_ctx,
            LateAckRecord {
                owner: "old",
                generation: 7,
                cursor: 41,
                operation_ref: "late-ack-41-gen7",
                body: &ack41_body,
                signature: &ack41_sig,
            },
        )
        .await?;
    let owner_doc = new_svc.owner_state(&stand.query, &svc_ctx).await?;
    let history = owner_doc["history"]
        .as_array()
        .ok_or("missing owner history array")?;
    assert!(
        history
            .iter()
            .any(|e| e["event"] == "LATE_ACK_ARCHIVED" && e["operationRef"] == "late-ack-41-gen7"),
        "expected LATE_ACK_ARCHIVED event in owner history: {history:?}"
    );

    // Active new gen 8 ingests & confirms refund 42 (-25000 minor -> 2 groups, 75000 minor).
    new_svc
        .dispatch(&stand.primary_bus, &svc_ctx, INGEST, fact42)
        .await?;
    new_svc
        .confirm(&stand.primary_bus, &svc_ctx, 42, ack42_body, ack42_sig)
        .await?;
    let p42 = new_svc.prefix(&stand.query, &svc_ctx).await?;
    assert_eq!((p42.processed, p42.pending, p42.confirmed), (42, 42, 42));
    assert_eq!(stand.primary_finbridge_counts().await?, (2, 2, 75_000));

    // Rollback verification: freeze gen 8 at 42, activate old at generation 9.
    new_svc
        .freeze_owner(
            &stand.primary_bus,
            &svc_ctx,
            Some("new"),
            Some(8),
            "op-freeze-8",
        )
        .await?;
    let old_gen9 = bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("old", 9))?;
    let lease9 = old_gen9
        .activate_owner(
            &stand.primary_bus,
            &svc_ctx,
            "old",
            9,
            8,
            "op-rollback-gen9",
        )
        .await?;
    assert_eq!((lease9.owner.as_str(), lease9.generation), ("old", 9));
    old_gen9
        .prepare(&stand.primary_bus, &stand.query, &svc_ctx)
        .await?;

    // Both gen 7 and gen 8 are now rejected; accepted effects (2 groups, 75000 minor) preserved.
    let stale_new8 =
        bind_service_with_admission(&svc_ctx, &signer, Admission::historical_fixture())?;
    stale_new8.admission.bind_owner("new", 8);
    let err_gen8 = stale_new8
        .confirm(&stand.primary_bus, &svc_ctx, 41, ack41_body, ack41_sig)
        .await
        .expect_err("superseded gen 8 must be rejected after rollback to gen 9");
    assert_eq!(err_gen8.status, 403);
    assert_eq!(err_gen8.code, "aifina.finbridge.stale_owner_generation");
    assert_eq!(stand.primary_finbridge_counts().await?, (2, 2, 75_000));

    // Paired FORCE RLS isolation: neighbor org sees 0 owner settings and 0 streams of primary org.
    let mut neighbor_tx = begin_read_tx(
        &stand.runtime,
        &TenantPrologueCtx::from_verified_tenant_ctx(&stand.neighbor_owner, 1, false)?,
    )
    .await?;
    let leaked_settings: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM org_setting WHERE org_id=$1 AND key LIKE 'finbridge.owner%'",
    )
    .bind(stand.primary_owner.org_id.as_str())
    .fetch_one(neighbor_tx.conn())
    .await?;
    let leaked_streams: i64 =
        sqlx::query_scalar("SELECT count(*) FROM finbridge_stream WHERE org_id=$1")
            .bind(stand.primary_owner.org_id.as_str())
            .fetch_one(neighbor_tx.conn())
            .await?;
    neighbor_tx.commit().await?;
    assert_eq!((leaked_settings, leaked_streams), (0, 0));
    Ok(())
}

/// Serialize handover (`FREEZE`) and progress writes across two real PostgreSQL 19 connections
/// in BOTH orders:
/// 1. Order A: Writer (`old` gen 7 ingesting 41) wins advisory lock first; concurrent `FREEZE`
///    blocks in `pg_locks` until writer commits, then freezes WITH 41 included in cutoff.
/// 2. Order B: Handover (`FREEZE`) wins advisory lock first; concurrent writer (`old` gen 7
///    ingesting 42) blocks in `pg_locks` until `FREEZE` commits, then rejects with 403
///    `aifina.finbridge.owner_frozen` and leaves 0 partial writes.
#[tokio::test]
async fn two_connection_handover_serializes_in_both_orders_on_pg19() -> TestResult {
    // --- Order A: Writer acquires owner_fence_lock first, FREEZE waits and includes commit ---
    // Run WITHOUT pin_license_clock() and with rewound clock_hwm_epoch so both transactions
    // actively invoke axioma.lic_advance_clock_or_tamper, proving 0 AB-BA deadlock.
    let stand_a = PgOwnerStand::fresh("owner_race_a").await?;
    let signer = SigningKey::from_bytes(&[31; 32]);
    let svc_ctx_a = service_ctx(&stand_a.primary_owner);
    let writer_a =
        bind_service_with_admission(&svc_ctx_a, &signer, Admission::with_owner("old", 7))?;
    writer_a
        .activate_owner(&stand_a.primary_bus, &svc_ctx_a, "old", 7, 0, "op-a-init-7")
        .await?;
    writer_a
        .prepare(&stand_a.primary_bus, &stand_a.query, &svc_ctx_a)
        .await?;
    let stale_hwm_a = stand_a.rewind_license_clock().await?;
    let freezer_a =
        bind_service_with_admission(&svc_ctx_a, &signer, Admission::with_owner("old", 7))?;

    let barrier_a = Arc::new(Barrier::new(2));
    let owner_pool_a = stand_a.owner.clone();
    let b_hook_a = Arc::clone(&barrier_a);
    let hold_writer: PgTx2Hook = Arc::new(move |_tx| {
        let b = Arc::clone(&b_hook_a);
        let pool = owner_pool_a.clone();
        Box::pin(async move {
            b.wait().await;
            timeout(Duration::from_secs(10), wait_for_advisory_waiter(&pool))
                .await
                .map_err(|_| PgStoreError::Backend("FREEZE did not wait on advisory lock".into()))?
        })
    });
    let fact41 = payment_fact_41(&signer);
    let writer_fut = with_pg_tx_hook(
        hold_writer,
        writer_a.dispatch(&stand_a.primary_bus, &svc_ctx_a, INGEST, fact41),
    );
    let freeze_fut = async {
        barrier_a.wait().await;
        freezer_a
            .freeze_owner(
                &stand_a.primary_bus,
                &svc_ctx_a,
                Some("old"),
                Some(7),
                "op-a-freeze-7",
            )
            .await
    };
    let (write_res, freeze_res) = timeout(Duration::from_secs(30), async {
        tokio::join!(writer_fut, freeze_fut)
    })
    .await?;
    write_res?;
    let frozen_a = freeze_res?;
    assert_eq!(frozen_a.state, OwnerState::Frozen);
    assert!(
        stand_a.license_clock_hwm().await? > stale_hwm_a,
        "Order A must advance lic_clock_anchor live without deadlock"
    );

    let state_a = freezer_a.owner_state(&stand_a.query, &svc_ctx_a).await?;
    assert_eq!(state_a["processed"], "41");
    assert_eq!(state_a["pending"], "41");
    assert_eq!(state_a["confirmed"], "0");
    let frozen_ev = state_a["history"]
        .as_array()
        .and_then(|arr| arr.iter().find(|e| e["event"] == "FROZEN"))
        .ok_or("missing FROZEN event in Order A")?;
    assert_eq!(frozen_ev["processed"], "41");
    assert_eq!(frozen_ev["pending"], "41");
    assert_eq!(stand_a.primary_finbridge_counts().await?, (1, 1, 100_000));

    // --- Order B: FREEZE acquires owner_fence_lock first, writer waits and gets 403 FROZEN ---
    let stand_b = PgOwnerStand::fresh("owner_race_b").await?;
    let svc_ctx_b = service_ctx(&stand_b.primary_owner);
    let writer_b =
        bind_service_with_admission(&svc_ctx_b, &signer, Admission::with_owner("old", 7))?;
    writer_b
        .activate_owner(&stand_b.primary_bus, &svc_ctx_b, "old", 7, 0, "op-b-init-7")
        .await?;
    writer_b
        .prepare(&stand_b.primary_bus, &stand_b.query, &svc_ctx_b)
        .await?;
    let fact41_b = payment_fact_41(&signer);
    let pay_ref_b = source(&fact41_b);
    writer_b
        .dispatch(&stand_b.primary_bus, &svc_ctx_b, INGEST, fact41_b)
        .await?;
    let (ack41_body, ack41_sig) = ack_evidence(&writer_b, &signer, 41)?;
    writer_b
        .confirm(&stand_b.primary_bus, &svc_ctx_b, 41, ack41_body, ack41_sig)
        .await?;
    let stale_hwm_b = stand_b.rewind_license_clock().await?;

    // Separate Service handle for handover so it does not revoke writer_b's in-memory gate;
    // writer_b must be stopped strictly by the PostgreSQL transaction-scoped advisory lock + lease.
    let freezer_b =
        bind_service_with_admission(&svc_ctx_b, &signer, Admission::with_owner("old", 7))?;
    let barrier_b = Arc::new(Barrier::new(2));
    let owner_pool_b = stand_b.owner.clone();
    let b_hook_b = Arc::clone(&barrier_b);
    let hold_freeze: PgTx2Hook = Arc::new(move |_tx| {
        let b = Arc::clone(&b_hook_b);
        let pool = owner_pool_b.clone();
        Box::pin(async move {
            b.wait().await;
            timeout(Duration::from_secs(10), wait_for_advisory_waiter(&pool))
                .await
                .map_err(|_| PgStoreError::Backend("writer did not wait on advisory lock".into()))?
        })
    });
    let freeze_b_fut = with_pg_tx_hook(
        hold_freeze,
        freezer_b.freeze_owner(
            &stand_b.primary_bus,
            &svc_ctx_b,
            Some("old"),
            Some(7),
            "op-b-freeze-7",
        ),
    );
    let fact42 = refund_fact_42(&signer, &pay_ref_b);
    let writer_b_fut = async {
        barrier_b.wait().await;
        writer_b
            .dispatch(&stand_b.primary_bus, &svc_ctx_b, INGEST, fact42)
            .await
    };
    let (freeze_b_res, write_b_res) = timeout(Duration::from_secs(30), async {
        tokio::join!(freeze_b_fut, writer_b_fut)
    })
    .await?;
    let frozen_b = freeze_b_res?;
    assert_eq!(frozen_b.state, OwnerState::Frozen);
    assert!(
        stand_b.license_clock_hwm().await? > stale_hwm_b,
        "Order B must advance lic_clock_anchor live without deadlock"
    );
    let write_err = write_b_res.expect_err("writer blocked behind FREEZE must fail with 403");
    assert_eq!(write_err.status, 403);
    assert_eq!(write_err.code, "aifina.finbridge.owner_frozen");

    let p_b = freezer_b.prefix(&stand_b.query, &svc_ctx_b).await?;
    assert_eq!((p_b.processed, p_b.pending, p_b.confirmed), (41, 41, 41));
    assert_eq!(stand_b.primary_finbridge_counts().await?, (1, 1, 100_000));
    Ok(())
}

/// J29 on PostgreSQL 19:
/// 1. Crash BEFORE commit: worker passes owner check and writes refund 42 inside TenantTx,
///    then aborts before commit while concurrent `FREEZE` waits on the advisory lock ->
///    transaction rolls back completely, `FREEZE` records pre-abort P=Q=C=41, 0 partial writes.
/// 2. Crash AFTER commit: `new` gen 8 commits refund 42, process crashes before reading response
///    and reopens PG pools -> outcome is recovered from PG journal without duplicate effects.
/// 3. Restored backup copy with queued work & disconnected registry: unverified process
///    (`Admission::default()`) and stale `old` gen 7 copy both stay closed for writes/ACKs,
///    while read-only inspection remains available.
#[tokio::test]
async fn j29_pg_crash_before_and_after_commit_and_restored_copy_stays_closed() -> TestResult {
    let stand = PgOwnerStand::fresh("owner_j29").await?;
    let signer = SigningKey::from_bytes(&[31; 32]);
    let svc_ctx = service_ctx(&stand.primary_owner);
    let fact41 = payment_fact_41(&signer);
    let pay_ref = source(&fact41);
    let fact42 = refund_fact_42(&signer, &pay_ref);

    let old_svc = bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("old", 7))?;
    old_svc
        .activate_owner(&stand.primary_bus, &svc_ctx, "old", 7, 0, "op-j29-init-7")
        .await?;
    old_svc
        .prepare(&stand.primary_bus, &stand.query, &svc_ctx)
        .await?;
    old_svc
        .dispatch(&stand.primary_bus, &svc_ctx, INGEST, fact41)
        .await?;
    let (ack41_body, ack41_sig) = ack_evidence(&old_svc, &signer, 41)?;
    old_svc
        .confirm(&stand.primary_bus, &svc_ctx, 41, ack41_body, ack41_sig)
        .await?;
    assert_eq!(stand.primary_finbridge_counts().await?, (1, 1, 100_000));

    // --- 1. Crash BEFORE commit while FREEZE waits on advisory lock ---
    let freezer = bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("old", 7))?;
    let barrier = Arc::new(Barrier::new(2));
    let owner_pool = stand.owner.clone();
    let b_hook = Arc::clone(&barrier);
    let crash_before_commit: PgTx2Hook = Arc::new(move |_tx| {
        let b = Arc::clone(&b_hook);
        let pool = owner_pool.clone();
        Box::pin(async move {
            b.wait().await;
            timeout(Duration::from_secs(10), wait_for_advisory_waiter(&pool))
                .await
                .map_err(|_| {
                    PgStoreError::Backend("FREEZE did not wait on advisory lock".into())
                })??;
            Err(PgStoreError::Backend(
                "simulated worker crash before commit".into(),
            ))
        })
    });
    let crashed_write = with_pg_tx_hook(
        crash_before_commit,
        old_svc.dispatch(&stand.primary_bus, &svc_ctx, INGEST, fact42.clone()),
    );
    let freeze_wait = async {
        barrier.wait().await;
        freezer
            .freeze_owner(
                &stand.primary_bus,
                &svc_ctx,
                Some("old"),
                Some(7),
                "op-j29-freeze-7",
            )
            .await
    };
    let (crash_res, freeze_res) = timeout(Duration::from_secs(30), async {
        tokio::join!(crashed_write, freeze_wait)
    })
    .await?;
    assert!(
        crash_res.is_err(),
        "crashed pre-commit transaction must fail and roll back"
    );
    let frozen = freeze_res?;
    assert_eq!(frozen.state, OwnerState::Frozen);

    // Verify complete rollback: P=Q=C=41, 1 posting group, 100000 minor.
    let state_frozen = freezer.owner_state(&stand.query, &svc_ctx).await?;
    assert_eq!(state_frozen["processed"], "41");
    assert_eq!(state_frozen["pending"], "41");
    assert_eq!(state_frozen["confirmed"], "41");
    assert_eq!(stand.primary_finbridge_counts().await?, (1, 1, 100_000));

    // --- 2. Crash AFTER commit: activate new gen 8, commit refund 42, reopen pools ---
    let new_svc = bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("new", 8))?;
    new_svc
        .activate_owner(
            &stand.primary_bus,
            &svc_ctx,
            "new",
            8,
            7,
            "op-j29-activate-8",
        )
        .await?;
    new_svc
        .prepare(&stand.primary_bus, &stand.query, &svc_ctx)
        .await?;
    new_svc
        .dispatch(&stand.primary_bus, &svc_ctx, INGEST, fact42.clone())
        .await?;

    // Snapshot the ACTIVE DB with pending unconfirmed queue (P=42, Q=42, C=41) BEFORE confirm(42)
    // to simulate restoring an old active copy with queued work and a disconnected registry.
    let (stand, backup_runtime) = stand.clone_to_backup("owner_j29_restored").await?;

    // Simulate crash right after PG COMMIT before client records receipt -> reopen pools.
    let stand = stand.reopen().await?;
    let new_svc_restarted =
        bind_service_with_admission(&svc_ctx, &signer, Admission::with_owner("new", 8))?;
    new_svc_restarted
        .prepare(&stand.primary_bus, &stand.query, &svc_ctx)
        .await?;

    // Recover committed outcome from PG journal without duplicate effect.
    let recovered = new_svc_restarted.prefix(&stand.query, &svc_ctx).await?;
    assert_eq!(
        (recovered.processed, recovered.pending, recovered.confirmed),
        (42, 42, 41)
    );
    let replay_receipt = new_svc_restarted
        .dispatch(&stand.primary_bus, &svc_ctx, INGEST, fact42.clone())
        .await?;
    assert!(replay_receipt.idempotency_replayed);
    assert_eq!(stand.primary_finbridge_counts().await?, (2, 2, 75_000));

    let (ack42_body, ack42_sig) = ack_evidence(&new_svc_restarted, &signer, 42)?;
    new_svc_restarted
        .confirm(
            &stand.primary_bus,
            &svc_ctx,
            42,
            ack42_body.clone(),
            ack42_sig.clone(),
        )
        .await?;
    let confirmed42 = new_svc_restarted.prefix(&stand.query, &svc_ctx).await?;
    assert_eq!(
        (
            confirmed42.processed,
            confirmed42.pending,
            confirmed42.confirmed
        ),
        (42, 42, 42)
    );

    // --- 3. Restored ACTIVE backup copy with pending queue (P=42, Q=42, C=41) & disconnected registry ---
    let backup_router = journal_host::placement(
        &backup_runtime,
        &[&stand.primary_owner, &stand.neighbor_owner],
    );
    let backup_bus = SeatedBus {
        bus: licensed_bus::licensed_bus(
            aifina_store_pg::PgCommandBus::new(backup_router.clone(), Arc::default()),
            backup_router.clone(),
        )?,
        grant: stand.primary_bus.grant,
    };
    let backup_query = PgSemanticQuery::new(backup_router);

    // (a) Fresh restarted process (Admission::default(), unverified against registry):
    //     `prepare` enters PG19 TenantTx (`CONFIGURE`) and MUST be rejected by `verify_tx_owner`
    //     with 403 `aifina.finbridge.owner_unverified`.
    let unverified = bind_service_with_admission(&svc_ctx, &signer, Admission::default())?;
    let err_prepare = unverified
        .prepare(&backup_bus, &backup_query, &svc_ctx)
        .await
        .expect_err(
            "restored ACTIVE copy without registry verification must reject prepare in PG19 tx",
        );
    assert_eq!(err_prepare.status, 403);
    assert_eq!(err_prepare.code, "aifina.finbridge.owner_unverified");

    let err_unverified_ingest = unverified
        .dispatch(&backup_bus, &svc_ctx, INGEST, fact42.clone())
        .await
        .expect_err("restored ACTIVE copy without verified owner must reject INGEST");
    assert_eq!(err_unverified_ingest.status, 403);

    let err_unverified_ack = unverified
        .confirm(
            &backup_bus,
            &svc_ctx,
            42,
            ack42_body.clone(),
            ack42_sig.clone(),
        )
        .await
        .expect_err("restored ACTIVE copy without verified owner must reject CONFIRM");
    assert_eq!(err_unverified_ack.status, 403);

    // (b) Stale old gen 7 copy with active in-memory gate is rejected inside PG19 tx.
    let restored_old =
        bind_service_with_admission(&svc_ctx, &signer, Admission::historical_fixture())?;
    restored_old.admission.bind_owner("old", 7);
    let err_restored_write = restored_old
        .dispatch(&backup_bus, &svc_ctx, INGEST, fact42)
        .await
        .expect_err("restored ACTIVE copy must reject stale gen 7 ingest");
    assert_eq!(err_restored_write.status, 403);
    assert_eq!(
        err_restored_write.code,
        "aifina.finbridge.stale_owner_generation"
    );

    let err_restored_ack = restored_old
        .confirm(&backup_bus, &svc_ctx, 42, ack42_body, ack42_sig)
        .await
        .expect_err("restored ACTIVE copy must reject stale gen 7 ACK");
    assert_eq!(err_restored_ack.status, 403);
    assert_eq!(
        err_restored_ack.code,
        "aifina.finbridge.stale_owner_generation"
    );

    // Read-only inspection on the restored copy still works; P=42, Q=42, C=41 and ack_receipt_jcs
    // remained at cursor 41 (no write or ACK advanced on the restored copy).
    let restored_state = unverified.owner_state(&backup_query, &svc_ctx).await?;
    assert_eq!(restored_state["ownerLease"]["state"], "ACTIVE");
    assert_eq!(restored_state["ownerLease"]["owner"], "new");
    assert_eq!(restored_state["ownerLease"]["generation"], 8);
    assert_eq!(restored_state["processed"], "42");
    assert_eq!(restored_state["pending"], "42");
    assert_eq!(restored_state["confirmed"], "41");

    let mut backup_read = begin_read_tx(
        &backup_runtime,
        &TenantPrologueCtx::from_verified_tenant_ctx(&stand.primary_owner, 1, false)?,
    )
    .await?;
    let ack_jcs: Option<String> = sqlx::query_scalar(
        "SELECT ack_receipt_jcs FROM finbridge_stream WHERE org_id = $1 LIMIT 1",
    )
    .bind(stand.primary_owner.org_id.as_str())
    .fetch_one(backup_read.conn())
    .await?;
    backup_read.commit().await?;
    let ack_jcs = ack_jcs.ok_or("expected prior cursor 41 ack_receipt_jcs on restored copy")?;
    let ack_val: Value = serde_json::from_str(&ack_jcs)?;
    assert_eq!(
        ack_val["cursor"], "41",
        "restored copy ack_receipt_jcs must remain at cursor 41: {ack_jcs}"
    );

    backup_runtime.close().await;
    Ok(())
}
