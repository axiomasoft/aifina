//! Isolated PostgreSQL 19 rehearsal for FinBridge idempotent replay, payload conflict quarantine,
//! crash-boundary recovery around commit/ACK, neighboring-recipient isolation, and snapshot rollback.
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
#[path = "../../api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../api/tests/support/seated_bus.rs"]
mod seated_bus;

use aifina_bridges::finbridge::fixtures::{
    AccountingSetup, Case, Database, Result as FixtureResult,
    facts::{signed_fact, signed_payload, source},
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, OrgId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{PgPool, PgSemanticQuery, TenantPrologueCtx, begin_read_tx, begin_write_tx};
use aifina_store_sqlite::adapters::finbridge::service::{
    Admission, CONFIRM, CheckpointRoute, FinBridgeProducerProfile, INGEST, Service,
    SignedCheckpoint, SubscriptionSource, TrustedSource,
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

const PAY_DOC_EXT_ID: &str = "9007199254749001";
const REFUND_DOC_EXT_ID: &str = "9007199254749002";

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

struct PgRehearsalStand {
    pg: TestDatabases,
    owner: PgPool,
    runtime: PgPool,
    primary_owner: TenantCtx,
    neighbor_owner: TenantCtx,
    primary_bus: SeatedBus,
    query: PgSemanticQuery,
}

impl PgRehearsalStand {
    async fn fresh(db_name: &'static str) -> TestResult<Self> {
        let pg =
            TestDatabases::create("finbridge_replay_ack", db_name, None, async |_| Ok(())).await?;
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
        let runtime = PgPool::connect(&pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw")).await?;
        let scoped: bool = sqlx::query_scalar(
            "SELECT current_user='aifina_runtime' \
             AND pg_has_role(current_user,'axioma_app','USAGE') \
             AND row_security_active('public.finbridge_inbox_fact'::regclass) \
             AND row_security_active('public.finbridge_stream'::regclass)",
        )
        .fetch_one(&runtime)
        .await?;
        assert!(
            scoped,
            "FinBridge PG rehearsal requires the RLS-constrained application pool"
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
             VALUES('{pay_doc}','{org}',1,'vat_advance_22','FB-J12',1,'2026-04-02','POSTED','RUB',100000,18033,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
             INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
             VALUES('{ref_doc}','{org}',1,'cash_refund','RF-J12',1,'2026-04-10','POSTED','RUB',-25000,-4508,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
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

    async fn clone_to_backup(self, backup_db: &str) -> TestResult<Self> {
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
        let owner = self.pg.superuser(src_db).await?;
        Self::bind(
            self.pg,
            owner,
            self.primary_owner,
            self.neighbor_owner,
            Some(grant),
        )
        .await
    }

    async fn restore_from_backup(self, backup_db: &str) -> TestResult<Self> {
        let src_db = self.pg.src_db;
        let grant = self.primary_bus.grant;
        self.runtime.close().await;
        self.owner.close().await;
        let admin = self.pg.superuser("postgres").await?;
        let drop_sql: String =
            sqlx::query_scalar("SELECT format('DROP DATABASE %I WITH (FORCE)', $1::text)")
                .bind(src_db)
                .fetch_one(&admin)
                .await?;
        sqlx::raw_sql(AssertSqlSafe(drop_sql))
            .execute(&admin)
            .await?;
        let restore_sql: String = sqlx::query_scalar(
            "SELECT format('CREATE DATABASE %I TEMPLATE %I', $1::text, $2::text)",
        )
        .bind(src_db)
        .bind(backup_db)
        .fetch_one(&admin)
        .await?;
        sqlx::raw_sql(AssertSqlSafe(restore_sql))
            .execute(&admin)
            .await?;
        admin.close().await;
        let owner = self.pg.superuser(src_db).await?;
        Self::bind(
            self.pg,
            owner,
            self.primary_owner,
            self.neighbor_owner,
            Some(grant),
        )
        .await
    }

    fn db(&self) -> PgFixtureDb<'_> {
        PgFixtureDb(&self.owner, &self.primary_owner)
    }

    async fn assert_neighbor_untouched(
        &self,
        peer_svc: &Arc<Service>,
        neighbor_svc: &Arc<Service>,
    ) -> TestResult {
        let base_ctx = service_ctx(&self.primary_owner);
        let peer_prefix = peer_svc.prefix(&self.query, &base_ctx).await?;
        assert_eq!(
            (
                peer_prefix.processed,
                peer_prefix.pending,
                peer_prefix.confirmed
            ),
            (0, 0, 0)
        );
        self.db()
            .expect(
                &format!(
                    "SELECT count(*)::text FROM finbridge_delivery d \
                     JOIN finbridge_stream s ON s.id=d.stream_id \
                     WHERE s.org_id='{}' AND s.subscriber_ref='neighbor_accounting'",
                    self.primary_owner.org_id
                ),
                &["0"],
            )
            .await?;
        let neighbor_ctx = service_ctx(&self.neighbor_owner);
        let prefix = neighbor_svc.prefix(&self.query, &neighbor_ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (0, 0, 0)
        );
        let mut rls_tx = begin_read_tx(
            &self.runtime,
            &TenantPrologueCtx::from_verified_tenant_ctx(&neighbor_ctx, 1, false)?,
        )
        .await?;
        let visible_facts: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_inbox_fact")
            .fetch_one(rls_tx.conn())
            .await?;
        let visible_deliveries: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_delivery")
            .fetch_one(rls_tx.conn())
            .await?;
        let visible_balances: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_balance")
            .fetch_one(rls_tx.conn())
            .await?;
        let visible_receipts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM cmd_receipt WHERE command_type='finbridge.ingest'",
        )
        .fetch_one(rls_tx.conn())
        .await?;
        rls_tx.commit().await?;
        assert_eq!(
            (
                visible_facts,
                visible_deliveries,
                visible_balances,
                visible_receipts
            ),
            (0, 0, 0, 0)
        );
        Ok(())
    }

    async fn assert_ownership_and_sealed_journal(&self) -> TestResult {
        let org = self.primary_owner.org_id.as_str();
        let tenant = self.primary_owner.tenant_id.as_str();
        let db = self.db();

        // Every delivery row belongs to the primary org/tenant and correlates 1:1 with cmd_receipt.
        db.expect(
            &format!(
                "SELECT d.cursor_seq::text FROM finbridge_delivery d \
                 LEFT JOIN finbridge_inbox_fact f USING (org_id,tenant_id,stream_id,source_fact_ref) \
                 WHERE d.org_id <> '{org}' OR d.tenant_id <> '{tenant}' \
                    OR NOT EXISTS ( \
                        SELECT 1 FROM cmd_receipt r \
                        WHERE r.command_type='finbridge.ingest' \
                          AND r.org_id=d.org_id \
                          AND r.status='COMPLETED' \
                          AND r.status_code=201 \
                          AND r.result_json::jsonb->>'outcome'=d.outcome \
                          AND r.result_json::jsonb->>'aggregateId'=CASE d.outcome \
                              WHEN 'POSTED' THEN f.posting_group_id \
                              WHEN 'DUPLICATE' THEN d.stream_id \
                              ELSE d.quarantine_id END \
                    )"
            ),
            &[],
        )
        .await?;

        // Every posting group has sealed journal entries and matching provenance lines.
        db.expect(
            &format!(
                "SELECT l.id FROM finbridge_fact_posting_group m \
                 JOIN fin_journal_entry j ON j.org_id=m.org_id AND j.posting_group_id=m.posting_group_id \
                 JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id \
                 LEFT JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id \
                 LEFT JOIN finbridge_posting_provenance p \
                   ON p.tenant_id=m.tenant_id AND p.org_id=m.org_id \
                  AND p.source_fact_ref=m.source_fact_ref \
                  AND p.posting_group_id=m.posting_group_id \
                  AND p.entry_id=j.id AND p.line_id=l.id \
                 WHERE m.org_id <> '{org}' OR m.tenant_id <> '{tenant}' \
                    OR z.entry_id IS NULL OR p.line_id IS NULL"
            ),
            &[],
        )
        .await?;
        Ok(())
    }
}

async fn send_cmd(
    svc: &Arc<Service>,
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    op: &str,
    payload: Value,
) -> std::result::Result<CommandReceipt, ProblemDetails> {
    let mut call_ctx = ctx.clone();
    call_ctx.correlation_id = CommandReceiptId::generate();
    svc.dispatch(bus, &call_ctx, op, payload).await
}

fn signed_checkpoint(
    svc: &Service,
    key: &SigningKey,
    cursor: i64,
    version: i64,
    ar: i64,
    cash: i64,
    exposure: i64,
) -> TestResult<SignedCheckpoint> {
    let mut body = json!({
        "schema": "finbridge.reconciliation.subledger_balance.v1",
        "atCursorSeq": cursor.to_string(),
        "currency": "RUB",
        "openReceivablesMinor": ar.to_string(),
        "unappliedCashMinor": cash.to_string(),
        "openExposuresMinor": exposure.to_string(),
    });
    body["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&body)?));
    let signed = signed_payload(key, 0, &body);
    let mut wire = json!(svc.source.request_envelope());
    wire["method"] = json!("GET");
    wire["target"] = json!(SignedCheckpoint::target_for_profile(
        Default::default(),
        &svc.source.source.seller_ref,
        cursor,
        CurrencyCode::RUB
    )?);
    let req = signed_payload(&SigningKey::from_bytes(&[1; 32]), 0, &wire);
    Ok(SignedCheckpoint {
        request_proof: None,
        origin: "https://subledger.test".into(),
        pin: "ab".repeat(32),
        request_signature: req["signature"]
            .as_str()
            .ok_or("missing request signature")?
            .into(),
        signature: signed["signature"]
            .as_str()
            .ok_or("missing checkpoint signature")?
            .into(),
        body: signed["body"]
            .as_str()
            .ok_or("missing checkpoint body")?
            .into(),
        cursor,
        version,
        currency: CurrencyCode::RUB,
    })
}

fn ack_receipt_payload(
    svc: &Service,
    key: &SigningKey,
    cursor: i64,
) -> TestResult<(String, String)> {
    let mut body = json!(svc.source.ack_receipt_envelope());
    body["ackedCursorSeq"] = json!(cursor.to_string());
    let signed = signed_payload(key, 0, &body);
    Ok((
        signed["body"].as_str().ok_or("missing ACK body")?.into(),
        signed["signature"]
            .as_str()
            .ok_or("missing ACK signature")?
            .into(),
    ))
}

/// J12 on PG19: Payment series (1000.00 RUB captured, duplicate replay under same key,
/// 250.00 RUB refund -> 750.00 RUB free cash), +1 kopek conflict under old key,
/// reopen on a new PG connection, and verify decision ownership, sealed journal, prefix, and
/// neighboring-recipient isolation.
#[tokio::test]
async fn payment_series_duplicate_and_conflict_rehearsal_pg() -> TestResult {
    let stand = PgRehearsalStand::fresh("h10b_j12").await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let base_ctx = service_ctx(&stand.primary_owner);
    let neighbor_ctx = service_ctx(&stand.neighbor_owner);
    let svc = bind_service(&base_ctx, &key, "accounting")?;
    let peer_svc = bind_service(&base_ctx, &key, "neighbor_accounting")?;
    let neighbor_svc = bind_service(&neighbor_ctx, &key, "other_org_accounting")?;

    svc.prepare(&stand.primary_bus, &stand.query, &base_ctx)
        .await?;
    peer_svc
        .prepare(&stand.primary_bus, &stand.query, &base_ctx)
        .await?;

    // 1. Original payment.captured: 1000.00 RUB (100000 minor) at cursor 1.
    let payment_c1 = signed_fact(&key, 0, 0, |f| {
        f["cursorSeq"] = json!("1");
        f["money"]["amount"] = json!("1000.00");
        f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    });
    let payment_ref = source(&payment_c1);
    let r1 = send_cmd(
        &svc,
        &stand.primary_bus,
        &base_ctx,
        INGEST,
        payment_c1.clone(),
    )
    .await?;
    assert_eq!(r1.status_code, 201);
    assert_eq!(r1.data["outcome"], "POSTED");
    assert!(!r1.idempotency_replayed);
    let first_group = r1.data["aggregateId"]
        .as_str()
        .ok_or("missing payment posting group")?
        .to_owned();

    // 2a. Exact same delivery replay on cursor 1: PG cmd_receipt idempotency hit.
    let r1_replay = send_cmd(&svc, &stand.primary_bus, &base_ctx, INGEST, payment_c1).await?;
    assert!(r1_replay.idempotency_replayed);
    assert_eq!(r1_replay.status_code, 201);
    assert_eq!(r1_replay.cmd_receipt_id, r1.cmd_receipt_id);
    assert_eq!(r1_replay.data["aggregateId"], first_group);

    // 2b. Duplicate delivery of the same payment fact on cursor 2 (same sourceFactRef & amount).
    let payment_c2 = signed_fact(&key, 1, 0, |f| {
        f["cursorSeq"] = json!("2");
        f["money"]["amount"] = json!("1000.00");
        f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    });
    assert_eq!(source(&payment_c2), payment_ref);
    let r2 = send_cmd(&svc, &stand.primary_bus, &base_ctx, INGEST, payment_c2).await?;
    assert_eq!(r2.status_code, 201);
    assert_eq!(r2.data["outcome"], "DUPLICATE");
    assert!(!r2.idempotency_replayed);

    stand
        .db()
        .expect(
            "SELECT count(*)::text||'/'||count(DISTINCT posting_group_id)::text FROM finbridge_inbox_fact",
            &["1/1"],
        )
        .await?;
    stand
        .db()
        .expect(
            &format!(
                "SELECT gross_minor::text FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{payment_ref}'"
            ),
            &["100000"],
        )
        .await?;

    // 3. Refund 250.00 RUB (25000 minor) at cursor 3.
    let refund_c3 = signed_fact(&key, 2, 1, |f| {
        f["cursorSeq"] = json!("3");
        f["money"]["amount"] = json!("250.00");
        f["economicDate"] = json!("2026-04-10");
        f["externalLegalDocId"] = json!(REFUND_DOC_EXT_ID);
        f["originalFactRef"] = json!(payment_ref);
    });
    let r3 = send_cmd(&svc, &stand.primary_bus, &base_ctx, INGEST, refund_c3).await?;
    assert_eq!(r3.status_code, 201);
    assert_eq!(r3.data["outcome"], "POSTED");
    let refund_group = r3.data["aggregateId"]
        .as_str()
        .ok_or("missing refund posting group")?
        .to_owned();
    assert_ne!(refund_group, first_group);

    // Verify J12 balances at cursor 3: 2 unique movements, 1 refund, 75000 free kopeks, 0 AR, 0 exposures.
    stand
        .db()
        .expect(
            "SELECT fact_kind||'/'||count(*)::text FROM finbridge_inbox_fact GROUP BY fact_kind ORDER BY 1",
            &["payment.captured/1", "refund.succeeded/1"],
        )
        .await?;
    stand
        .db()
        .expect(
            &format!(
                "SELECT gross_minor::text FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{payment_ref}'"
            ),
            &["75000"],
        )
        .await?;
    let ck = signed_checkpoint(&svc, &key, 3, 3, 0, 75_000, 0)?;
    let ck_receipt = svc
        .record_checkpoint(&stand.primary_bus, &base_ctx, ck)
        .await?;
    assert_eq!(ck_receipt.data["outcome"], "VERIFIED");
    let inspected = svc
        .inspect(&stand.query, &base_ctx, json!({"currency": "RUB"}))
        .await?
        .data;
    assert_eq!(inspected["syncStatus"], "VERIFIED");
    assert_eq!(inspected["checkpoint"]["gl_ar"], "0");
    assert_eq!(inspected["checkpoint"]["gl_cash"], "75000");
    assert_eq!(inspected["checkpoint"]["delta_6201"], "0");
    assert_eq!(inspected["checkpoint"]["delta_6202"], "0");

    // 4. Modified replay (+1 kopek -> 1000.01 RUB) under the old sourceFactRef at cursor 4.
    let conflict_c4 = signed_fact(&key, 3, 0, |f| {
        f["cursorSeq"] = json!("4");
        f["money"]["amount"] = json!("1000.01");
        f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    });
    assert_eq!(source(&conflict_c4), payment_ref);
    let r4 = send_cmd(
        &svc,
        &stand.primary_bus,
        &base_ctx,
        INGEST,
        conflict_c4.clone(),
    )
    .await?;
    assert_eq!(r4.status_code, 201);
    assert_eq!(r4.data["outcome"], "QUARANTINED");
    stand
        .db()
        .expect(
            &format!(
                "SELECT status||'/'||quarantine_reason_code FROM finbridge_quarantine WHERE source_fact_ref='{payment_ref}'"
            ),
            &["OPEN/PAYLOAD_CONFLICT_SAME_FACT_REF"],
        )
        .await?;

    // Cross-recipient guard: neighbor context cannot dispatch against primary service binding (403).
    let cross_err = send_cmd(&svc, &stand.primary_bus, &neighbor_ctx, INGEST, conflict_c4)
        .await
        .err()
        .ok_or("expected cross-recipient dispatch to fail")?;
    assert_eq!(cross_err.status, 403);

    // 5. Close all PG pools and reopen on a brand new connection after process restart.
    drop(svc);
    drop(peer_svc);
    drop(neighbor_svc);
    let stand = stand.reopen().await?;
    let svc = bind_service(&base_ctx, &key, "accounting")?;
    let peer_svc = bind_service(&base_ctx, &key, "neighbor_accounting")?;
    let neighbor_svc = bind_service(&neighbor_ctx, &key, "other_org_accounting")?;

    let prefix = svc.prefix(&stand.query, &base_ctx).await?;
    assert_eq!(
        (prefix.processed, prefix.pending, prefix.confirmed),
        (4, 4, 0)
    );
    stand
        .db()
        .expect(
            "SELECT fact_kind||'/'||count(*)::text FROM finbridge_inbox_fact GROUP BY fact_kind ORDER BY 1",
            &["payment.captured/1", "refund.succeeded/1"],
        )
        .await?;
    stand
        .db()
        .expect(
            "SELECT outcome||'/'||count(*)::text FROM finbridge_delivery GROUP BY outcome ORDER BY 1",
            &["DUPLICATE/1", "POSTED/2", "QUARANTINED/1"],
        )
        .await?;
    stand
        .db()
        .expect(
            &format!(
                "SELECT gross_minor::text FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{payment_ref}'"
            ),
            &["75000"],
        )
        .await?;
    let state = svc.inspect(&stand.query, &base_ctx, json!({})).await?.data;
    assert_eq!(
        state["openings"][0]["quarantine_reason_code"],
        "PAYLOAD_CONFLICT_SAME_FACT_REF"
    );
    stand.assert_ownership_and_sealed_journal().await?;
    stand
        .assert_neighbor_untouched(&peer_svc, &neighbor_svc)
        .await?;
    Ok(())
}

/// J13 on PG19: Interrupt before commit, after commit before ACK, and after supplier ACK before
/// client saves the ACK receipt; reopen PG on a new connection at each boundary and verify single
/// posting group, single confirmed position, sealed journal, and neighboring-recipient isolation.
#[tokio::test]
async fn interruption_before_commit_before_ack_and_before_receipt_rehearsal_pg() -> TestResult {
    let stand = PgRehearsalStand::fresh("h10b_j13").await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let base_ctx = service_ctx(&stand.primary_owner);
    let neighbor_ctx = service_ctx(&stand.neighbor_owner);
    let payment_c1 = signed_fact(&key, 0, 0, |f| {
        f["cursorSeq"] = json!("1");
        f["money"]["amount"] = json!("1000.00");
        f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    });

    // Phase A: interrupt BEFORE local PG commit (fault inside PG transaction -> rollback).
    {
        let svc = bind_service(&base_ctx, &key, "accounting")?;
        let peer_svc = bind_service(&base_ctx, &key, "neighbor_accounting")?;
        svc.prepare(&stand.primary_bus, &stand.query, &base_ctx)
            .await?;
        peer_svc
            .prepare(&stand.primary_bus, &stand.query, &base_ctx)
            .await?;

        stand
            .db()
            .execute(
                "CREATE FUNCTION abort_before_commit() RETURNS trigger LANGUAGE plpgsql AS $$ \
                 BEGIN RAISE EXCEPTION 'simulated crash before commit'; END; $$; \
                 CREATE TRIGGER abort_before_commit BEFORE INSERT ON finbridge_inbox_fact \
                 FOR EACH ROW EXECUTE FUNCTION abort_before_commit();",
            )
            .await?;
        let err = send_cmd(
            &svc,
            &stand.primary_bus,
            &base_ctx,
            INGEST,
            payment_c1.clone(),
        )
        .await
        .err()
        .ok_or("expected write failure before commit")?;
        assert!(
            err.status >= 500,
            "expected server/storage abort before commit, got {err:?}"
        );
        stand
            .db()
            .execute(
                "DROP TRIGGER abort_before_commit ON finbridge_inbox_fact; \
                 DROP FUNCTION abort_before_commit();",
            )
            .await?;
    }

    // Reopen on a new PG connection after pre-commit crash: nothing committed -> repeat full attempt.
    let stand = stand.reopen().await?;
    let committed_receipt_id: String;
    let committed_group_id: String;
    {
        let svc = bind_service(&base_ctx, &key, "accounting")?;
        svc.prepare(&stand.primary_bus, &stand.query, &base_ctx)
            .await?;
        let prefix = svc.prefix(&stand.query, &base_ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (0, 0, 0)
        );
        stand
            .db()
            .expect("SELECT count(*)::text FROM finbridge_inbox_fact", &["0"])
            .await?;
        stand
            .db()
            .expect("SELECT count(*)::text FROM finbridge_delivery", &["0"])
            .await?;
        stand
            .db()
            .expect(
                "SELECT count(*)::text FROM cmd_receipt WHERE command_type='finbridge.ingest' AND status='COMPLETED'",
                &["0"],
            )
            .await?;

        let posted = send_cmd(
            &svc,
            &stand.primary_bus,
            &base_ctx,
            INGEST,
            payment_c1.clone(),
        )
        .await?;
        assert_eq!(posted.status_code, 201);
        assert_eq!(posted.data["outcome"], "POSTED");
        assert!(!posted.idempotency_replayed);
        committed_receipt_id = posted.cmd_receipt_id.to_string();
        committed_group_id = posted.data["aggregateId"]
            .as_str()
            .ok_or("missing committed posting group")?
            .to_owned();
    }

    // Phase B: interrupt AFTER local PG commit, BEFORE remote ACK -> reopen on new PG connection.
    let stand = stand.reopen().await?;
    let ack_body: String;
    let ack_sig: String;
    {
        let svc = bind_service(&base_ctx, &key, "accounting")?;
        svc.prepare(&stand.primary_bus, &stand.query, &base_ctx)
            .await?;
        let prefix = svc.prefix(&stand.query, &base_ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (1, 1, 0)
        );

        // Exact same outcome & boundary recovered from PG without duplicate posting.
        let retry = send_cmd(&svc, &stand.primary_bus, &base_ctx, INGEST, payment_c1).await?;
        assert!(retry.idempotency_replayed);
        assert_eq!(retry.status_code, 201);
        assert_eq!(retry.cmd_receipt_id.to_string(), committed_receipt_id);
        assert_eq!(retry.data["aggregateId"], committed_group_id);
        stand
            .db()
            .expect(
                "SELECT count(*)::text||'/'||count(DISTINCT posting_group_id)::text FROM finbridge_inbox_fact",
                &["1/1"],
            )
            .await?;

        // Negative access guards: forged direct CONFIRM without Service binding (403),
        // foreign role (403), and foreign org/tenant (403).
        (ack_body, ack_sig) = ack_receipt_payload(&svc, &key, 1)?;
        let forged = CommandEnvelope {
            command_key: CONFIRM.into(),
            idempotency_key: "forged-ack-confirm".into(),
            payload: json!({"cursor": "1", "body": ack_body, "signature": ack_sig}),
        };
        let denied = stand
            .primary_bus
            .dispatch(&base_ctx, forged)
            .await
            .err()
            .ok_or("expected forged CONFIRM to fail")?;
        assert_eq!(denied.status, 403);

        let mut foreign_role = base_ctx.clone();
        foreign_role.active_role_id = "viewer".into();
        let role_denied = svc
            .confirm(
                &stand.primary_bus,
                &foreign_role,
                1,
                ack_body.clone(),
                ack_sig.clone(),
            )
            .await
            .err()
            .ok_or("expected foreign role CONFIRM to fail")?;
        assert_eq!(role_denied.status, 403);

        let org_denied = svc
            .confirm(
                &stand.primary_bus,
                &neighbor_ctx,
                1,
                ack_body.clone(),
                ack_sig.clone(),
            )
            .await
            .err()
            .ok_or("expected foreign org CONFIRM to fail")?;
        assert_eq!(org_denied.status, 403);

        // Phase C: supplier already accepted ACK for cursor 1, but client crashes before saving ACK receipt.
        stand
            .db()
            .execute(
                "CREATE FUNCTION abort_before_ack_save() RETURNS trigger LANGUAGE plpgsql AS $$ \
                 BEGIN RAISE EXCEPTION 'simulated crash before ACK receipt save'; END; $$; \
                 CREATE TRIGGER abort_before_ack_save BEFORE UPDATE OF confirmed_ack_cursor ON finbridge_stream \
                 FOR EACH ROW EXECUTE FUNCTION abort_before_ack_save();",
            )
            .await?;
        let ack_err = svc
            .confirm(
                &stand.primary_bus,
                &base_ctx,
                1,
                ack_body.clone(),
                ack_sig.clone(),
            )
            .await
            .err()
            .ok_or("expected ACK receipt commit failure")?;
        assert!(
            ack_err.status >= 500,
            "expected server/storage abort before ACK save, got {ack_err:?}"
        );
        stand
            .db()
            .execute(
                "DROP TRIGGER abort_before_ack_save ON finbridge_stream; \
                 DROP FUNCTION abort_before_ack_save();",
            )
            .await?;
    }

    // Reopen on a new PG connection after ACK-receipt-save crash: still confirmed=0, 1 posting group.
    let stand = stand.reopen().await?;
    {
        let svc = bind_service(&base_ctx, &key, "accounting")?;
        svc.prepare(&stand.primary_bus, &stand.query, &base_ctx)
            .await?;
        let prefix = svc.prefix(&stand.query, &base_ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (1, 1, 0)
        );
        stand
            .db()
            .expect(
                &format!(
                    "SELECT count(*)::text FROM finbridge_stream WHERE org_id='{}' AND subscriber_ref='accounting' AND ack_receipt_jcs IS NULL",
                    stand.primary_owner.org_id
                ),
                &["1"],
            )
            .await?;

        // Negative boundary: wrong cursor (2 != pending 1) is rejected.
        let (wrong_body, wrong_sig) = ack_receipt_payload(&svc, &key, 2)?;
        assert!(
            svc.confirm(&stand.primary_bus, &base_ctx, 2, wrong_body, wrong_sig)
                .await
                .is_err()
        );

        // Recovery: apply supplier's signed ACK receipt for cursor 1.
        svc.confirm(
            &stand.primary_bus,
            &base_ctx,
            1,
            ack_body.clone(),
            ack_sig.clone(),
        )
        .await?;

        // Repeat CONFIRM with same receipt is idempotent.
        let ack_payload = json!({"cursor": "1", "body": ack_body, "signature": ack_sig});
        let ack_replay =
            send_cmd(&svc, &stand.primary_bus, &base_ctx, CONFIRM, ack_payload).await?;
        assert!(ack_replay.idempotency_replayed);
        assert_eq!(ack_replay.data["outcome"], "CONFIRMED");
    }

    // Final reopen on a new PG connection: verify 1 posting group, 1 confirmed position,
    // canonical ACK receipt, sealed journal + provenance, and untouched neighbor.
    let stand = stand.reopen().await?;
    let svc = bind_service(&base_ctx, &key, "accounting")?;
    let peer_svc = bind_service(&base_ctx, &key, "neighbor_accounting")?;
    let neighbor_svc = bind_service(&neighbor_ctx, &key, "other_org_accounting")?;
    let prefix = svc.prefix(&stand.query, &base_ctx).await?;
    assert_eq!(
        (prefix.processed, prefix.pending, prefix.confirmed),
        (1, 1, 1)
    );
    stand
        .db()
        .expect(
            "SELECT count(*)::text||'/'||count(DISTINCT posting_group_id)::text FROM finbridge_inbox_fact",
            &["1/1"],
        )
        .await?;
    stand
        .db()
        .expect(
            "SELECT count(*)::text FROM finbridge_fact_posting_group",
            &["1"],
        )
        .await?;
    let stored_ack = stand
        .db()
        .rows(&format!(
            "SELECT ack_receipt_jcs FROM finbridge_stream WHERE org_id='{}' AND subscriber_ref='accounting'",
            stand.primary_owner.org_id
        ))
        .await?;
    let [raw_ack] = stored_ack.as_slice() else {
        return Err("expected single primary finbridge_stream row".into());
    };
    let parsed: Value = serde_json::from_str(raw_ack)?;
    assert_eq!(parsed["cursor"], "1");
    assert_eq!(
        canonicalize_jcs_string(&parsed)?,
        canonicalize_jcs_string(&json!({
            "cursor": "1",
            "body": ack_body,
            "signature": ack_sig,
        }))?
    );
    stand.assert_ownership_and_sealed_journal().await?;
    stand
        .assert_neighbor_untouched(&peer_svc, &neighbor_svc)
        .await?;
    Ok(())
}

/// Rollback check on PG19: restore isolated PostgreSQL database from pre-rehearsal template
/// snapshot and verify zero rehearsal residue.
#[tokio::test]
async fn rollback_restores_original_isolated_snapshot_pg() -> TestResult {
    let stand = PgRehearsalStand::fresh("h10b_rollback").await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let base_ctx = service_ctx(&stand.primary_owner);

    // Save clean baseline copy in PostgreSQL before running rehearsal mutations.
    let stand = stand.clone_to_backup("h10b_rollback_backup").await?;

    // Mutate working PG copy during rehearsal.
    {
        let svc = bind_service(&base_ctx, &key, "accounting")?;
        svc.prepare(&stand.primary_bus, &stand.query, &base_ctx)
            .await?;
        let payment = signed_fact(&key, 0, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["money"]["amount"] = json!("1000.00");
            f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
        });
        let res = send_cmd(&svc, &stand.primary_bus, &base_ctx, INGEST, payment).await?;
        assert_eq!(res.status_code, 201);
        assert_eq!(res.data["outcome"], "POSTED");
        let p = svc.prefix(&stand.query, &base_ctx).await?;
        assert_eq!((p.processed, p.pending, p.confirmed), (1, 1, 0));
        stand
            .db()
            .expect("SELECT count(*)::text FROM finbridge_inbox_fact", &["1"])
            .await?;
        stand
            .db()
            .expect("SELECT count(*)::text FROM finbridge_delivery", &["1"])
            .await?;
    }

    // Stop scenario and restore isolated PG stand from clean baseline copy.
    let stand = stand.restore_from_backup("h10b_rollback_backup").await?;
    let svc = bind_service(&base_ctx, &key, "accounting")?;
    let p = svc.prefix(&stand.query, &base_ctx).await?;
    assert_eq!((p.processed, p.pending, p.confirmed), (0, 0, 0));
    stand
        .db()
        .expect("SELECT count(*)::text FROM finbridge_inbox_fact", &["0"])
        .await?;
    stand
        .db()
        .expect("SELECT count(*)::text FROM finbridge_delivery", &["0"])
        .await?;
    stand
        .db()
        .expect(
            "SELECT count(*)::text FROM finbridge_fact_posting_group",
            &["0"],
        )
        .await?;
    stand
        .db()
        .expect(
            "SELECT count(*)::text FROM cmd_receipt WHERE command_type='finbridge.ingest'",
            &["0"],
        )
        .await?;
    Ok(())
}
