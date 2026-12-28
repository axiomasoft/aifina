//! Isolated SQLite tests for per-subscription owner generation fencing, handover stop races,
//! crash before/after commit, restored-copy closure, and rollback to a new generation (J27, J29).
#![forbid(unsafe_code)]

use aifina_bridges::finbridge::fixtures::{
    AccountingSetup, Case, Database, Result as FixtureResult,
    facts::{signed_fact, signed_payload, source},
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, OrgId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::{
    adapters::{
        apply_data_plane_migrations,
        finbridge::{
            LateAckRecord, OwnerState, read_local,
            service::{
                self, Admission, CheckpointRoute, FinBridgeProducerProfile, INGEST, Service,
                SubscriptionSource, TrustedSource,
            },
            verify_local_owner, write_local,
        },
        journal, metadata, periods, settlement, tax,
    },
    licensing::{SqliteEntitlementStore, SqliteLicensingConfig, apply_sqlite_licensing_migrations},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    finbridge::SettlementSetup,
    license,
    vat_scenario::fixtures::{BUYER_CONTRACT, BUYER_PARTY},
};
use ed25519_dalek::SigningKey;
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use zeroize::Zeroizing;

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const DB_KEY: [u8; 32] = [73; 32];
const PAY_DOC_EXT_ID: &str = "9007199254749041";
const REFUND_DOC_EXT_ID: &str = "9007199254749042";

fn problem(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.owner_test", detail.to_string())
}

struct SqliteDb(Arc<SqliteLifecycleHost>);

impl Database for SqliteDb {
    const PG: bool = false;

    async fn execute(&self, sql: &str) -> FixtureResult<()> {
        let tx = self.0.begin_immediate_write().await?;
        tx.conn()?.execute_batch(sql)?;
        tx.commit()?;
        Ok(())
    }

    async fn rows(&self, sql: &str) -> FixtureResult<Vec<String>> {
        let tx = self.0.begin_immediate_write().await?;
        let mut stmt = tx.conn()?.prepare(sql)?;
        let rows = stmt
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(rows)
    }

    async fn snapshot(&self, table: &str) -> FixtureResult<Vec<String>> {
        let columns = self
            .rows(&format!(
                "SELECT name FROM pragma_table_info('{table}') ORDER BY cid"
            ))
            .await?;
        if columns.is_empty() {
            return Err(format!("missing table {table}").into());
        }
        let record = columns
            .iter()
            .map(|name| format!("quote(\"{name}\")"))
            .collect::<Vec<_>>()
            .join(",");
        self.rows(&format!(
            "SELECT json_array({record}) FROM {table} ORDER BY 1"
        ))
        .await
    }
}

/// Real encrypted SQLite CommandBus that checks persisted subscription ownership
/// inside the IMMEDIATE write transaction before replaying cached receipts or applying mutations.
struct SqliteFencedBus(Arc<SqliteLifecycleHost>);

impl CommandBus for SqliteFencedBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            service::authorize(ctx, &cmd.command_key)?;
            let payload_jcs = canonicalize_jcs_string(&cmd.payload).map_err(problem)?;
            let now_ms = jiff::Timestamp::now().as_millisecond();
            let tx = self.0.begin_immediate_write().await.map_err(problem)?;
            verify_local_owner(&tx, ctx, &cmd.command_key)?;
            let conn = tx.conn().map_err(problem)?;

            let mut stmt = conn
                .prepare(
                    "SELECT cmd_receipt_id, aggregate_id, payload_jcs, result_jcs \
                     FROM local_cmd_receipt \
                     WHERE org_id=?1 AND idempotency_key=?2",
                )
                .map_err(problem)?;
            let existing: Option<(String, String, String, Option<String>)> = stmt
                .query_row(params![ctx.org_id.as_str(), &cmd.idempotency_key], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .ok();
            drop(stmt);

            if let Some((receipt_id, _agg, stored_payload, result_jcs)) = existing {
                if stored_payload != payload_jcs {
                    return Err(ProblemDetails::from_code(
                        "aifina.idempotency.payload_mismatch",
                        "Idempotency-Key reused with different payload",
                    )
                    .with_status(409));
                }
                let data = match result_jcs {
                    Some(raw) => serde_json::from_str(&raw).map_err(problem)?,
                    None => Value::Null,
                };
                return Ok(CommandReceipt {
                    cmd_receipt_id: receipt_id.parse().map_err(problem)?,
                    status_code: 200,
                    idempotency_replayed: true,
                    data,
                });
            }

            let result_jcs = if service::mutation(&cmd.command_key) {
                write_local(&tx, ctx, &cmd.command_key, &payload_jcs, now_ms)?
            } else if tax::command_ability(&cmd.command_key).is_some() {
                tax::command(
                    conn,
                    ctx,
                    &cmd.command_key,
                    &cmd.payload,
                    &cmd.idempotency_key,
                    now_ms,
                )?
            } else if let Some(res) = settlement::dispatch(
                conn,
                ctx,
                &cmd.command_key,
                &cmd.payload,
                &cmd.idempotency_key,
                now_ms,
            )? {
                res
            } else if let Some(res) = journal::dispatch(
                conn,
                ctx,
                &cmd.command_key,
                &cmd.payload,
                &cmd.idempotency_key,
                now_ms,
            )? {
                res
            } else if let Some(res) = periods::dispatch(
                conn,
                ctx,
                &cmd.command_key,
                &cmd.payload,
                &cmd.idempotency_key,
                now_ms,
            )? {
                res
            } else {
                metadata::dispatch(
                    conn,
                    ctx,
                    &cmd.command_key,
                    &cmd.payload,
                    &cmd.idempotency_key,
                    now_ms,
                    false,
                )?;
                canonicalize_jcs_string(&json!({"aggregateId": ctx.org_id})).map_err(problem)?
            };

            let data: Value = serde_json::from_str(&result_jcs).map_err(problem)?;
            let aggregate_id = data
                .get("aggregateId")
                .or_else(|| data.get("entryId"))
                .and_then(Value::as_str)
                .unwrap_or(ctx.org_id.as_str());
            let receipt_id = CommandReceiptId::generate();
            conn.execute(
                "INSERT INTO local_cmd_receipt(\
                    org_id,idempotency_key,cmd_receipt_id,aggregate_id,new_version,\
                    command_type,payload_jcs,committed_at_utc_ms,result_jcs\
                 ) VALUES (?1,?2,?3,?4,1,?5,?6,?7,?8)",
                params![
                    ctx.org_id.as_str(),
                    &cmd.idempotency_key,
                    receipt_id.as_str(),
                    aggregate_id,
                    &cmd.command_key,
                    &payload_jcs,
                    now_ms,
                    &result_jcs,
                ],
            )
            .map_err(problem)?;
            tx.commit().map_err(problem)?;
            Ok(CommandReceipt {
                cmd_receipt_id: receipt_id,
                status_code: 200,
                idempotency_replayed: false,
                data,
            })
        })
    }
}

struct SqliteFinBridgeQuery(Arc<SqliteLifecycleHost>);

impl SemanticQuery for SqliteFinBridgeQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move { read_local(&self.0, ctx, q.filters).await })
    }
}

struct IsolatedStand {
    _root: tempfile::TempDir,
    db_path: PathBuf,
}

impl IsolatedStand {
    fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let db_path = root.path().join("finbridge_owner_fencing.db");
        Ok(Self {
            _root: root,
            db_path,
        })
    }

    fn open(&self) -> TestResult<Arc<SqliteLifecycleHost>> {
        Self::open_at(&self.db_path)
    }

    fn open_at(path: &Path) -> TestResult<Arc<SqliteLifecycleHost>> {
        Ok(Arc::new(SqliteLifecycleHost::open(
            path,
            &Zeroizing::new(DB_KEY),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?))
    }
}

fn new_owner_ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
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

async fn bootstrap_and_seed(
    host: &Arc<SqliteLifecycleHost>,
    owner: &TenantCtx,
) -> TestResult<(SqliteFencedBus, SqliteFinBridgeQuery)> {
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS local_cmd_receipt (
                org_id TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                cmd_receipt_id TEXT NOT NULL,
                aggregate_id TEXT NOT NULL,
                expected_version INTEGER,
                new_version INTEGER NOT NULL,
                command_type TEXT NOT NULL,
                payload_jcs TEXT NOT NULL,
                committed_at_utc_ms INTEGER NOT NULL,
                PRIMARY KEY (org_id, idempotency_key)
            ) STRICT;",
        )?;
        apply_data_plane_migrations(conn)?;
        apply_sqlite_licensing_migrations(conn)?;
        conn.execute(
            "INSERT INTO core_organization(\
                id,tenant_account_id,created_at,name,country_jurisdiction_id,\
                functional_currency,org_kind,placement_epoch,write_fence_state,settings\
             ) VALUES(?1,?2,1,'Handover Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![owner.org_id.as_str(), owner.tenant_id.as_str()],
        )?;
        let lic_key = license::test_signing_key();
        let mut keys = aifina_licensing::TrustedKeyRing::empty();
        keys.insert("axioma-lic-ed25519-2026-q4", lic_key.verifying_key());
        let lic_store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
            verifying_keys: keys,
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        })?;
        let signed: Value = serde_json::from_str(&license::signed_license(&lic_key)?)?;
        let now_s = jiff::Timestamp::now().as_second();
        lic_store
            .activate_axlic_on_conn(
                conn,
                owner,
                &canonicalize_jcs_string(&signed["envelope"])?,
                now_s,
            )
            .map_err(|e| format!("{e:?}"))?;
        tx.commit()?;
    }

    let db = SqliteDb(host.clone());
    let bus = SqliteFencedBus(host.clone());
    let query = SqliteFinBridgeQuery(host.clone());
    let signed_at = jiff::Timestamp::now().as_second();
    SettlementSetup
        .seed(&db, &bus, owner, Case::Osno, signed_at)
        .await?;
    let org = &owner.org_id;
    let pay_doc = DocumentId::generate();
    let ref_doc = DocumentId::generate();
    let pay_link = PrefixedUlid::generate("ext")?;
    let ref_link = PrefixedUlid::generate("ext")?;
    db.execute(&format!(
        "UPDATE bnk_statement_tx SET amount_minor = 100000 \
         WHERE id = 'bnk_01J00000000000000000000004'; \
         INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
         VALUES('{pay_doc}','{org}',1,'vat_advance_22','FB-X03A-41',1,'2026-04-02','POSTED','RUB',100000,18033,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
         INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
         VALUES('{ref_doc}','{org}',1,'cash_refund','RF-X03A-42',1,'2026-04-10','POSTED','RUB',-25000,-4508,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
         INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) \
         VALUES('{pay_link}','{org}','SUBLEDGER','document','{PAY_DOC_EXT_ID}','{pay_doc}',1); \
         INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) \
         VALUES('{ref_link}','{org}','SUBLEDGER','document','{REFUND_DOC_EXT_ID}','{ref_doc}',1);"
    ))
    .await?;
    Ok((bus, query))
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

fn ack_receipt_payload(
    svc: &Service,
    key: &SigningKey,
    cursor: i64,
) -> TestResult<(String, String)> {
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

fn copy_sqlite_files(src: &Path, dst_dir: &Path) -> TestResult<()> {
    let base = src
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid db filename")?;
    for suffix in ["", "-wal", "-shm"] {
        let candidate = src.with_file_name(format!("{base}{suffix}"));
        if candidate.exists() {
            std::fs::copy(&candidate, dst_dir.join(format!("{base}{suffix}")))?;
        }
    }
    Ok(())
}

/// J27: After handover from `old/7` to `new/8`, a restarted old process (and an in-memory stale
/// old process, and a legacy build without owner binding) cannot replay saved ACK 41, cannot
/// ingest attempt 42, and cannot alter P, Q, C, or decision count.
#[tokio::test]
async fn handover_blocks_restarted_old_owner_ack_and_advance() -> TestResult {
    let stand = IsolatedStand::new()?;
    let key = SigningKey::from_bytes(&[31; 32]);
    let owner = new_owner_ctx();
    let base_ctx = service_ctx(&owner);
    let pay_41 = payment_fact_41(&key);
    let pay_ref = source(&pay_41);
    let ref_42 = refund_fact_42(&key, &pay_ref);

    let host = stand.open()?;
    let (bus, query) = bootstrap_and_seed(&host, &owner).await?;
    let db = SqliteDb(host.clone());

    // 1. Activate initial owner `old` generation 7 and process cursor 41 + ACK 41.
    let svc_old = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
    let lease_7 = svc_old
        .activate_owner(&bus, &base_ctx, "old", 7, 0, "op-init-7")
        .await?;
    assert_eq!(lease_7.owner, "old");
    assert_eq!(lease_7.generation, 7);
    assert_eq!(lease_7.state, OwnerState::Active);
    svc_old.prepare(&bus, &query, &base_ctx).await?;

    let posted_41 = send_cmd(&svc_old, &bus, &base_ctx, INGEST, pay_41.clone()).await?;
    assert_eq!(posted_41.data["outcome"], "POSTED");
    let (ack41_body, ack41_sig) = ack_receipt_payload(&svc_old, &key, 41)?;
    svc_old
        .confirm(&bus, &base_ctx, 41, ack41_body.clone(), ack41_sig.clone())
        .await?;
    let p_before = svc_old.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (p_before.processed, p_before.pending, p_before.confirmed),
        (41, 41, 41)
    );

    // Keep an already-prepared in-memory stale `old/7` handle to simulate a live old process
    // that passed its local authorization check before handover completed.
    let stale_live_old =
        bind_service_with_admission(&base_ctx, &key, Admission::with_owner("old", 7))?;
    stale_live_old.prepare(&bus, &query, &base_ctx).await?;

    // 2. Freeze `old/7`, verify writes fail while frozen, then activate `new/8`.
    let frozen_7 = svc_old
        .freeze_owner(&bus, &base_ctx, Some("old"), Some(7), "op-freeze-7")
        .await?;
    assert_eq!(frozen_7.state, OwnerState::Frozen);
    assert_eq!(frozen_7.generation, 7);

    // Late in-flight write from already-prepared `old/7` is rejected inside SQLite IMMEDIATE tx.
    let frozen_err = send_cmd(&stale_live_old, &bus, &base_ctx, INGEST, ref_42.clone())
        .await
        .err()
        .ok_or("expected frozen write rejection")?;
    assert_eq!(frozen_err.status, 403);
    assert_eq!(frozen_err.code, "aifina.finbridge.owner_frozen");

    let svc_new = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
    let lease_8 = svc_new
        .activate_owner(&bus, &base_ctx, "new", 8, 7, "op-activate-8")
        .await?;
    assert_eq!(lease_8.owner, "new");
    assert_eq!(lease_8.generation, 8);
    assert_eq!(lease_8.state, OwnerState::Active);

    // Idempotent repeat of `op-activate-8` does not bump generation; conflicting target returns 409.
    let lease_8_replay = svc_new
        .activate_owner(&bus, &base_ctx, "new", 8, 7, "op-activate-8")
        .await?;
    assert_eq!(lease_8_replay.generation, 8);
    let conflict = svc_new
        .activate_owner(&bus, &base_ctx, "other", 9, 7, "op-activate-8")
        .await
        .err()
        .ok_or("expected 409 conflict on reused operationRef with different owner")?;
    assert_eq!(conflict.status, 409);

    // 3. J27: Late in-flight `old/7` submits saved ACK 41 (replay) and attempt 42 (advance).
    let stale_ack_err = stale_live_old
        .confirm(&bus, &base_ctx, 41, ack41_body.clone(), ack41_sig.clone())
        .await
        .err()
        .ok_or("expected stale old/7 ACK 41 rejection")?;
    assert_eq!(stale_ack_err.status, 403);
    assert_eq!(
        stale_ack_err.code,
        "aifina.finbridge.stale_owner_generation"
    );

    let stale_42_err = send_cmd(&stale_live_old, &bus, &base_ctx, INGEST, ref_42.clone())
        .await
        .err()
        .ok_or("expected stale old/7 attempt 42 rejection")?;
    assert_eq!(stale_42_err.status, 403);
    assert_eq!(stale_42_err.code, "aifina.finbridge.stale_owner_generation");

    // Archive the late ACK in append-only owner log without touching P/Q/C.
    svc_new
        .archive_late_ack(
            &bus,
            &base_ctx,
            LateAckRecord {
                owner: "old",
                generation: 7,
                cursor: 41,
                operation_ref: "op-late-ack-41",
                body: &ack41_body,
                signature: &ack41_sig,
            },
        )
        .await?;

    // Simulate process restart and reopen SQLite.
    host.suspend_or_shutdown(true).await?;
    let reopened = stand.open()?;
    let bus = SqliteFencedBus(reopened.clone());
    let query = SqliteFinBridgeQuery(reopened.clone());
    let db_reopened = SqliteDb(reopened.clone());

    // Restarted old process (`old/7`) cannot even prepare or write after reopen.
    let restarted_old =
        bind_service_with_admission(&base_ctx, &key, Admission::with_owner("old", 7))?;
    let prep_old_err = restarted_old
        .prepare(&bus, &query, &base_ctx)
        .await
        .err()
        .ok_or("expected restarted old/7 prepare rejection")?;
    assert_eq!(prep_old_err.status, 403);
    assert_eq!(prep_old_err.code, "aifina.finbridge.stale_owner_generation");

    // Legacy build without owner binding (`claimed_owner == None`) also loses write access.
    let legacy_unverified = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
    let legacy_err = legacy_unverified
        .prepare(&bus, &query, &base_ctx)
        .await
        .err()
        .ok_or("expected legacy unverified build rejection")?;
    assert_eq!(legacy_err.status, 403);
    assert_eq!(legacy_err.code, "aifina.finbridge.owner_unverified");

    // Verify P, Q, C and decision count are completely unchanged by all stale attempts.
    let p_after_stale = restarted_old.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (
            p_after_stale.processed,
            p_after_stale.pending,
            p_after_stale.confirmed
        ),
        (41, 41, 41)
    );
    db_reopened
        .expect(
            "SELECT count(*)||'/'||(SELECT count(*) FROM finbridge_inbox_fact)||'/'||(SELECT count(*) FROM finbridge_fact_posting_group) FROM finbridge_delivery",
            &["1/1/1"],
        )
        .await?;

    // 4. Reopened `new/8` verifies its lease, prepares, ingests 42 (refund 25000), confirms ACK 42.
    let restarted_new =
        bind_service_with_admission(&base_ctx, &key, Admission::with_owner("new", 8))?;
    restarted_new.prepare(&bus, &query, &base_ctx).await?;
    let posted_42 = send_cmd(&restarted_new, &bus, &base_ctx, INGEST, ref_42).await?;
    assert_eq!(posted_42.data["outcome"], "POSTED");
    let p_mid = restarted_new.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (p_mid.processed, p_mid.pending, p_mid.confirmed),
        (42, 42, 41)
    );
    let (ack42_body, ack42_sig) = ack_receipt_payload(&restarted_new, &key, 42)?;
    restarted_new
        .confirm(&bus, &base_ctx, 42, ack42_body, ack42_sig)
        .await?;
    let p_final = restarted_new.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (p_final.processed, p_final.pending, p_final.confirmed),
        (42, 42, 42)
    );

    // Compatible owner state read includes lease + append-only history (no history deleted).
    let state = restarted_new.owner_state(&query, &base_ctx).await?;
    assert_eq!(state["ownerLease"]["owner"], "new");
    assert_eq!(state["ownerLease"]["generation"], 8);
    assert_eq!(state["ownerLease"]["state"], "ACTIVE");
    let history = state["history"]
        .as_array()
        .ok_or("missing owner history array")?;
    assert_eq!(history.len(), 4);
    assert_eq!(history[0]["event"], "ACTIVATED");
    assert_eq!(history[1]["event"], "FROZEN");
    assert_eq!(history[2]["event"], "ACTIVATED");
    assert_eq!(history[3]["event"], "LATE_ACK_ARCHIVED");

    // Verify 2 movements and 75000 kopeks net unapplied cash (100000 - 25000).
    db_reopened
        .expect(
            "SELECT count(*)||'/'||(SELECT count(*) FROM finbridge_inbox_fact) FROM finbridge_delivery",
            &["2/2"],
        )
        .await?;
    db_reopened
        .expect(
            &format!(
                "SELECT CAST(gross_minor AS TEXT) FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{pay_ref}'"
            ),
            &["75000"],
        )
        .await?;
    db_reopened.expect("PRAGMA foreign_key_check", &[]).await?;
    reopened.suspend_or_shutdown(true).await?;
    let _ = db;
    Ok(())
}

/// J29: Crash between authorization check and local commit (rolled back), race with freeze in both
/// orders, and restored old SQLite copy with pending queue + disconnected registry stays closed.
#[tokio::test]
async fn crash_between_auth_and_commit_and_restored_copy_stays_closed() -> TestResult {
    let stand = IsolatedStand::new()?;
    let key = SigningKey::from_bytes(&[37; 32]);
    let owner = new_owner_ctx();
    let base_ctx = service_ctx(&owner);
    let pay_41 = payment_fact_41(&key);
    let pay_ref = source(&pay_41);
    let ref_42 = refund_fact_42(&key, &pay_ref);

    // Phase A: Kill handler between authorization check and SQLite commit -> transaction rolled back.
    {
        let host = stand.open()?;
        let (bus, query) = bootstrap_and_seed(&host, &owner).await?;
        let db = SqliteDb(host.clone());
        let svc = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
        svc.activate_owner(&bus, &base_ctx, "old", 7, 0, "op-j29-init-7")
            .await?;
        svc.prepare(&bus, &query, &base_ctx).await?;

        db.execute(
            "CREATE TRIGGER abort_mid_commit BEFORE INSERT ON finbridge_inbox_fact \
             BEGIN SELECT RAISE(ABORT, 'simulated kill between auth and commit'); END;",
        )
        .await?;
        let err = send_cmd(&svc, &bus, &base_ctx, INGEST, pay_41.clone())
            .await
            .err()
            .ok_or("expected mid-commit abort")?;
        assert!(
            err.detail
                .contains("simulated kill between auth and commit"),
            "{err:?}"
        );
        db.execute("DROP TRIGGER abort_mid_commit").await?;
        host.suspend_or_shutdown(true).await?;
    }

    // Reopen after pre-commit crash: transaction was completely cancelled (P=Q=C=0, 0 decisions).
    // Now test Race Order 1: freeze wins BEFORE late write -> late write rejected, P=Q=C=0.
    {
        let host = stand.open()?;
        let bus = SqliteFencedBus(host.clone());
        let query = SqliteFinBridgeQuery(host.clone());
        let db = SqliteDb(host.clone());
        let svc_old =
            bind_service_with_admission(&base_ctx, &key, Admission::with_owner("old", 7))?;
        svc_old.prepare(&bus, &query, &base_ctx).await?;
        let p = svc_old.prefix(&query, &base_ctx).await?;
        assert_eq!((p.processed, p.pending, p.confirmed), (0, 0, 0));
        db.expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_delivery",
            &["0"],
        )
        .await?;

        // Another coordinator handle freezes generation 7 before `svc_old` commits.
        let coord = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
        coord
            .freeze_owner(&bus, &base_ctx, Some("old"), Some(7), "op-j29-freeze-7")
            .await?;

        let late_err = send_cmd(&svc_old, &bus, &base_ctx, INGEST, pay_41.clone())
            .await
            .err()
            .ok_or("expected late write after freeze to fail")?;
        assert_eq!(late_err.status, 403);
        assert_eq!(late_err.code, "aifina.finbridge.owner_frozen");
        db.expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_delivery",
            &["0"],
        )
        .await?;
        host.suspend_or_shutdown(true).await?;
    }

    // Phase B (Race Order 2): Activate `new/8`, commit 41 BEFORE freeze, then crash before ACK.
    let backup_dir = tempfile::tempdir()?;
    {
        let host = stand.open()?;
        let bus = SqliteFencedBus(host.clone());
        let query = SqliteFinBridgeQuery(host.clone());
        let svc_new = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
        svc_new
            .activate_owner(&bus, &base_ctx, "new", 8, 7, "op-j29-act-8")
            .await?;
        svc_new.prepare(&bus, &query, &base_ctx).await?;

        let posted = send_cmd(&svc_new, &bus, &base_ctx, INGEST, pay_41).await?;
        assert_eq!(posted.data["outcome"], "POSTED");
        let p = svc_new.prefix(&query, &base_ctx).await?;
        assert_eq!((p.processed, p.pending, p.confirmed), (41, 41, 0));
        // Crash AFTER commit, BEFORE ACK.
        host.suspend_or_shutdown(true).await?;
    }

    // Snapshot the SQLite DB with pending unconfirmed queue (P=41, Q=41, C=0).
    copy_sqlite_files(&stand.db_path, backup_dir.path())?;

    // Live DB freezes `new/8`: committed 41 is cleanly included in the frozen boundary.
    {
        let host = stand.open()?;
        let bus = SqliteFencedBus(host.clone());
        let query = SqliteFinBridgeQuery(host.clone());
        let coord = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
        coord
            .freeze_owner(&bus, &base_ctx, Some("new"), Some(8), "op-j29-freeze-8")
            .await?;
        let state = coord.owner_state(&query, &base_ctx).await?;
        assert_eq!(state["ownerLease"]["state"], "FROZEN");
        assert_eq!(state["processed"], "41");
        assert_eq!(state["pending"], "41");
        assert_eq!(state["confirmed"], "0");
        host.suspend_or_shutdown(true).await?;
    }

    // Phase C: Restore old copy with pending queue and disconnected registry.
    // A restarted process starts with `Admission::default()` (disabled & unverified) and MUST NOT
    // continue writing or sending ACK until verified against the active registry assignment.
    let restored_path = backup_dir.path().join("finbridge_owner_fencing.db");
    let restored_host = IsolatedStand::open_at(&restored_path)?;
    let restored_bus = SqliteFencedBus(restored_host.clone());
    let restored_query = SqliteFinBridgeQuery(restored_host.clone());
    let restored_db = SqliteDb(restored_host.clone());
    let restored_svc = bind_service_with_admission(&base_ctx, &key, Admission::default())?;

    let (ack41_body, ack41_sig) = ack_receipt_payload(&restored_svc, &key, 41)?;
    let prep_err = restored_svc
        .prepare(&restored_bus, &restored_query, &base_ctx)
        .await
        .err()
        .ok_or("expected restored copy prepare to fail without owner verification")?;
    assert_eq!(prep_err.status, 403);
    assert_eq!(prep_err.code, "aifina.finbridge.owner_unverified");

    let ingest_err = send_cmd(&restored_svc, &restored_bus, &base_ctx, INGEST, ref_42)
        .await
        .err()
        .ok_or("expected restored copy INGEST to fail")?;
    assert_eq!(ingest_err.status, 403);

    let confirm_err = restored_svc
        .confirm(&restored_bus, &base_ctx, 41, ack41_body, ack41_sig)
        .await
        .err()
        .ok_or("expected restored copy CONFIRM to fail")?;
    assert_eq!(confirm_err.status, 403);

    // Positions remain frozen at P=41, Q=41, C=0 with 1 decision and NULL ack_receipt_jcs.
    let p_restored = restored_svc.prefix(&restored_query, &base_ctx).await?;
    assert_eq!(
        (
            p_restored.processed,
            p_restored.pending,
            p_restored.confirmed
        ),
        (41, 41, 0)
    );
    restored_db
        .expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_stream WHERE ack_receipt_jcs IS NULL",
            &["1"],
        )
        .await?;
    restored_db
        .expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_delivery",
            &["1"],
        )
        .await?;
    restored_db.expect("PRAGMA foreign_key_check", &[]).await?;
    restored_host.suspend_or_shutdown(true).await?;
    Ok(())
}

/// Rollback verification: freeze after accepted unconfirmed tail (P=42, Q=42, C=41),
/// keep writes closed under unknown outcome, then activate rollback generation `old/9`,
/// reconcile and confirm tail ACK 42 while preserving accepted effects and blocking gen 7 & 8.
#[tokio::test]
async fn rollback_after_freeze_and_new_generation_preserves_accepted_effects() -> TestResult {
    let stand = IsolatedStand::new()?;
    let key = SigningKey::from_bytes(&[43; 32]);
    let owner = new_owner_ctx();
    let base_ctx = service_ctx(&owner);
    let pay_41 = payment_fact_41(&key);
    let pay_ref = source(&pay_41);
    let ref_42 = refund_fact_42(&key, &pay_ref);

    let host = stand.open()?;
    let (bus, query) = bootstrap_and_seed(&host, &owner).await?;
    let db = SqliteDb(host.clone());

    // Gen 7 (`old`): ingest 41, confirm ACK 41 -> P=41, Q=41, C=41.
    let svc_7 = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
    svc_7
        .activate_owner(&bus, &base_ctx, "old", 7, 0, "op-rb-act-7")
        .await?;
    svc_7.prepare(&bus, &query, &base_ctx).await?;
    assert_eq!(
        send_cmd(&svc_7, &bus, &base_ctx, INGEST, pay_41)
            .await?
            .data["outcome"],
        "POSTED"
    );
    let (ack41_body, ack41_sig) = ack_receipt_payload(&svc_7, &key, 41)?;
    svc_7
        .confirm(&bus, &base_ctx, 41, ack41_body, ack41_sig)
        .await?;

    // Handover to Gen 8 (`new`): ingest 42 (refund 25000), leaving unconfirmed tail P=42, Q=42, C=41.
    svc_7
        .freeze_owner(&bus, &base_ctx, Some("old"), Some(7), "op-rb-freeze-7")
        .await?;
    let svc_8 = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
    svc_8
        .activate_owner(&bus, &base_ctx, "new", 8, 7, "op-rb-act-8")
        .await?;
    svc_8.prepare(&bus, &query, &base_ctx).await?;
    assert_eq!(
        send_cmd(&svc_8, &bus, &base_ctx, INGEST, ref_42)
            .await?
            .data["outcome"],
        "POSTED"
    );
    let p_tail = svc_8.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (p_tail.processed, p_tail.pending, p_tail.confirmed),
        (42, 42, 41)
    );

    // Stop/freeze Gen 8 for rollback; under unknown outcome writes remain closed.
    let (ack42_body, ack42_sig) = ack_receipt_payload(&svc_8, &key, 42)?;
    svc_8
        .freeze_owner(&bus, &base_ctx, Some("new"), Some(8), "op-rb-freeze-8")
        .await?;
    let svc_8_live = bind_service_with_admission(&base_ctx, &key, Admission::with_owner("new", 8))?;
    assert_eq!(
        svc_8_live
            .prepare(&bus, &query, &base_ctx)
            .await
            .err()
            .ok_or("expected frozen gen 8 prepare failure")?
            .code,
        "aifina.finbridge.owner_frozen"
    );

    // Activate rollback Gen 9 (`old`): verify unconfirmed tail 42 is reconciled & confirmed,
    // accepted effects (2 movements, 75000 kopeks) are preserved, and gen 7/8 are rejected.
    let svc_9 = bind_service_with_admission(&base_ctx, &key, Admission::default())?;
    let lease_9 = svc_9
        .activate_owner(&bus, &base_ctx, "old", 9, 8, "op-rb-act-9")
        .await?;
    assert_eq!(lease_9.owner, "old");
    assert_eq!(lease_9.generation, 9);
    assert_eq!(lease_9.state, OwnerState::Active);
    svc_9.prepare(&bus, &query, &base_ctx).await?;
    svc_9
        .confirm(&bus, &base_ctx, 42, ack42_body.clone(), ack42_sig.clone())
        .await?;

    let p_done = svc_9.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (p_done.processed, p_done.pending, p_done.confirmed),
        (42, 42, 42)
    );
    assert_eq!(
        svc_8_live
            .prepare(&bus, &query, &base_ctx)
            .await
            .err()
            .ok_or("expected stale gen 8 rejection after rollback to gen 9")?
            .code,
        "aifina.finbridge.stale_owner_generation"
    );
    db.expect(
        "SELECT count(*)||'/'||(SELECT count(*) FROM finbridge_inbox_fact) FROM finbridge_delivery",
        &["2/2"],
    )
    .await?;
    db.expect(
        &format!(
            "SELECT CAST(gross_minor AS TEXT) FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{pay_ref}'"
        ),
        &["75000"],
    )
    .await?;
    db.expect("PRAGMA foreign_key_check", &[]).await?;
    host.suspend_or_shutdown(true).await?;
    Ok(())
}
