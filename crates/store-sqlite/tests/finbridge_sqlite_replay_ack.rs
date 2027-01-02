//! Isolated SQLite rehearsal for FinBridge idempotent replay, payload conflict quarantine,
//! crash-boundary recovery around commit/ACK, and snapshot rollback.
#![forbid(unsafe_code)]

use aifina_bridges::finbridge::fixtures::{
    AccountingSetup, Case, Database, Result as FixtureResult,
    facts::{signed_fact, signed_payload, source},
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, OrgId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::{
    adapters::{
        apply_data_plane_migrations,
        finbridge::{
            read_local,
            service::{
                self, Admission, CONFIRM, CheckpointRoute, FinBridgeProducerProfile, INGEST,
                Service, SignedCheckpoint, SubscriptionSource, TrustedSource,
            },
            write_local,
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

const DB_KEY: [u8; 32] = [61; 32];
const PAY_DOC_EXT_ID: &str = "9007199254749001";
const REFUND_DOC_EXT_ID: &str = "9007199254749002";

fn problem(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.rehearsal", detail.to_string())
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

/// Real encrypted SQLite CommandBus with `local_cmd_receipt` idempotency and FinBridge dispatch.
struct SqliteFinBridgeBus(Arc<SqliteLifecycleHost>);

impl CommandBus for SqliteFinBridgeBus {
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
            let conn = tx.conn().map_err(problem)?;

            // Check `local_cmd_receipt` idempotency inside the same IMMEDIATE write transaction.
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
        let db_path = root.path().join("finbridge_rehearsal.db");
        Ok(Self {
            _root: root,
            db_path,
        })
    }

    fn open(&self) -> TestResult<Arc<SqliteLifecycleHost>> {
        Ok(Arc::new(SqliteLifecycleHost::open(
            &self.db_path,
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

fn bind_service(ctx: &TenantCtx, signer: &SigningKey) -> TestResult<Arc<Service>> {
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
) -> TestResult<(SqliteFinBridgeBus, SqliteFinBridgeQuery)> {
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
             ) VALUES(?1,?2,1,'Rehearsal Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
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
    let bus = SqliteFinBridgeBus(host.clone());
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
         VALUES('{pay_doc}','{org}',1,'vat_advance_22','FB-J12',1,'2026-04-02','POSTED','RUB',100000,18033,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
         INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) \
         VALUES('{ref_doc}','{org}',1,'cash_refund','RF-J12',1,'2026-04-10','POSTED','RUB',-25000,-4508,'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002'); \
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

fn copy_sqlite_files(src_db: &Path, dst_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst_dir)?;
    let stem = src_db
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("invalid db path"))?;
    for suffix in ["", "-wal", "-shm"] {
        let name = format!("{stem}{suffix}");
        let candidate = src_db.with_file_name(&name);
        if candidate.exists() {
            std::fs::copy(candidate, dst_dir.join(name))?;
        }
    }
    Ok(())
}

/// J12: Payment series (1000.00 RUB captured, duplicate replay under same key,
/// 250.00 RUB refund -> 750.00 RUB free cash), followed by +1 kopek conflict under old key.
#[tokio::test]
async fn payment_series_duplicate_and_conflict_rehearsal() -> TestResult {
    let stand = IsolatedStand::new()?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let owner = new_owner_ctx();
    let base_ctx = service_ctx(&owner);
    let payment_ref: String;
    let first_group: String;
    let refund_group: String;

    {
        let host = stand.open()?;
        let (bus, query) = bootstrap_and_seed(&host, &owner).await?;
        let svc = bind_service(&base_ctx, &key)?;
        svc.prepare(&bus, &query, &base_ctx).await?;
        let db = SqliteDb(host.clone());

        // 1. Original payment.captured: 1000.00 RUB (100000 minor) at cursor 1.
        let payment_c1 = signed_fact(&key, 0, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["money"]["amount"] = json!("1000.00");
            f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
        });
        payment_ref = source(&payment_c1);
        let r1 = send_cmd(&svc, &bus, &base_ctx, INGEST, payment_c1.clone()).await?;
        assert_eq!(r1.data["outcome"], "POSTED");
        assert!(!r1.idempotency_replayed);
        first_group = r1.data["aggregateId"]
            .as_str()
            .ok_or("missing payment posting group")?
            .to_owned();

        // 2a. Exact same delivery replay on cursor 1: command-bus idempotency hit.
        let r1_replay = send_cmd(&svc, &bus, &base_ctx, INGEST, payment_c1).await?;
        assert!(r1_replay.idempotency_replayed);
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
        let r2 = send_cmd(&svc, &bus, &base_ctx, INGEST, payment_c2).await?;
        assert_eq!(r2.data["outcome"], "DUPLICATE");
        assert!(!r2.idempotency_replayed);

        db.expect(
            "SELECT count(*)||'/'||count(DISTINCT posting_group_id) FROM finbridge_inbox_fact",
            &["1/1"],
        )
        .await?;
        db.expect(
            &format!(
                "SELECT CAST(gross_minor AS TEXT) FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{payment_ref}'"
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
        let r3 = send_cmd(&svc, &bus, &base_ctx, INGEST, refund_c3).await?;
        assert_eq!(r3.data["outcome"], "POSTED");
        refund_group = r3.data["aggregateId"]
            .as_str()
            .ok_or("missing refund posting group")?
            .to_owned();
        assert_ne!(refund_group, first_group);

        // Verify J12 balances at cursor 3: 2 unique movements, 1 refund, 75000 free kopeks, 0 receivables, 0 exposures.
        db.expect(
            "SELECT fact_kind||'/'||count(*) FROM finbridge_inbox_fact GROUP BY fact_kind ORDER BY 1",
            &["payment.captured/1", "refund.succeeded/1"],
        )
        .await?;
        db.expect(
            &format!(
                "SELECT CAST(gross_minor AS TEXT) FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{payment_ref}'"
            ),
            &["75000"],
        )
        .await?;
        let ck = signed_checkpoint(&svc, &key, 3, 3, 0, 75_000, 0)?;
        let ck_receipt = svc.record_checkpoint(&bus, &base_ctx, ck).await?;
        assert_eq!(ck_receipt.data["outcome"], "VERIFIED");
        let inspected = svc
            .inspect(&query, &base_ctx, json!({"currency": "RUB"}))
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
        let r4 = send_cmd(&svc, &bus, &base_ctx, INGEST, conflict_c4).await?;
        assert_eq!(r4.data["outcome"], "QUARANTINED");
        db.expect(
            &format!(
                "SELECT status||'/'||quarantine_reason_code FROM finbridge_quarantine WHERE source_fact_ref='{payment_ref}'"
            ),
            &["OPEN/PAYLOAD_CONFLICT_SAME_FACT_REF"],
        )
        .await?;
        host.suspend_or_shutdown(true).await?;
    }

    // Reopen isolated SQLite file and verify all decisions, postings, balances and open conflict survived restart.
    let reopened = stand.open()?;
    let query = SqliteFinBridgeQuery(reopened.clone());
    let svc = bind_service(&base_ctx, &key)?;
    let db = SqliteDb(reopened.clone());
    let prefix = svc.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (prefix.processed, prefix.pending, prefix.confirmed),
        (4, 4, 0)
    );
    db.expect(
        "SELECT fact_kind||'/'||count(*) FROM finbridge_inbox_fact GROUP BY fact_kind ORDER BY 1",
        &["payment.captured/1", "refund.succeeded/1"],
    )
    .await?;
    db.expect(
        "SELECT outcome||'/'||count(*) FROM finbridge_delivery GROUP BY outcome ORDER BY 1",
        &["DUPLICATE/1", "POSTED/2", "QUARANTINED/1"],
    )
    .await?;
    db.expect(
        &format!(
            "SELECT CAST(gross_minor AS TEXT) FROM finbridge_balance WHERE balance_kind='LOT' AND source_fact_ref='{payment_ref}'"
        ),
        &["75000"],
    )
    .await?;
    let state = svc.inspect(&query, &base_ctx, json!({})).await?.data;
    assert_eq!(
        state["openings"][0]["quarantine_reason_code"],
        "PAYLOAD_CONFLICT_SAME_FACT_REF"
    );
    db.expect("PRAGMA foreign_key_check", &[]).await?;
    reopened.suspend_or_shutdown(true).await?;
    Ok(())
}

/// J13: Interrupt before commit, after commit before ACK, and after supplier ACK before
/// client saves the ACK receipt; reopen SQLite at each boundary and verify single posting group
/// and single confirmed position.
#[tokio::test]
async fn interruption_before_commit_before_ack_and_before_receipt_rehearsal() -> TestResult {
    let stand = IsolatedStand::new()?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let owner = new_owner_ctx();
    let base_ctx = service_ctx(&owner);
    let payment_c1 = signed_fact(&key, 0, 0, |f| {
        f["cursorSeq"] = json!("1");
        f["money"]["amount"] = json!("1000.00");
        f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    });

    // Phase A: interrupt BEFORE local commit (fault inside SQLite write transaction).
    {
        let host = stand.open()?;
        let (bus, query) = bootstrap_and_seed(&host, &owner).await?;
        let svc = bind_service(&base_ctx, &key)?;
        svc.prepare(&bus, &query, &base_ctx).await?;
        let db = SqliteDb(host.clone());
        db.execute(
            "CREATE TRIGGER abort_before_commit BEFORE INSERT ON finbridge_inbox_fact \
             BEGIN SELECT RAISE(ABORT, 'simulated crash before commit'); END;",
        )
        .await?;
        let err = send_cmd(&svc, &bus, &base_ctx, INGEST, payment_c1.clone())
            .await
            .err()
            .ok_or("expected write failure before commit")?;
        assert!(
            err.detail.contains("simulated crash before commit"),
            "{err:?}"
        );
        db.execute("DROP TRIGGER abort_before_commit").await?;
        host.suspend_or_shutdown(true).await?;
    }

    // Reopen after pre-commit crash: nothing committed -> repeat full attempt -> commit succeeds.
    let committed_receipt_id: String;
    let committed_group_id: String;
    {
        let host = stand.open()?;
        let bus = SqliteFinBridgeBus(host.clone());
        let query = SqliteFinBridgeQuery(host.clone());
        let svc = bind_service(&base_ctx, &key)?;
        svc.prepare(&bus, &query, &base_ctx).await?;
        let db = SqliteDb(host.clone());
        let prefix = svc.prefix(&query, &base_ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (0, 0, 0)
        );
        db.expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_inbox_fact",
            &["0"],
        )
        .await?;
        db.expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_delivery",
            &["0"],
        )
        .await?;

        let posted = send_cmd(&svc, &bus, &base_ctx, INGEST, payment_c1.clone()).await?;
        assert_eq!(posted.data["outcome"], "POSTED");
        assert!(!posted.idempotency_replayed);
        committed_receipt_id = posted.cmd_receipt_id.to_string();
        committed_group_id = posted.data["aggregateId"]
            .as_str()
            .ok_or("missing committed posting group")?
            .to_owned();
        // Phase B: interrupt AFTER local commit, BEFORE remote ACK.
        host.suspend_or_shutdown(true).await?;
    }

    let ack_body: String;
    let ack_sig: String;
    {
        let host = stand.open()?;
        let bus = SqliteFinBridgeBus(host.clone());
        let query = SqliteFinBridgeQuery(host.clone());
        let svc = bind_service(&base_ctx, &key)?;
        svc.prepare(&bus, &query, &base_ctx).await?;
        let db = SqliteDb(host.clone());

        // Exact same outcome & boundary recovered from SQLite without duplicate posting.
        let prefix = svc.prefix(&query, &base_ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (1, 1, 0)
        );
        let retry = send_cmd(&svc, &bus, &base_ctx, INGEST, payment_c1).await?;
        assert!(retry.idempotency_replayed);
        assert_eq!(retry.cmd_receipt_id.to_string(), committed_receipt_id);
        assert_eq!(retry.data["aggregateId"], committed_group_id);
        db.expect(
            "SELECT count(*)||'/'||count(DISTINCT posting_group_id) FROM finbridge_inbox_fact",
            &["1/1"],
        )
        .await?;

        // Negative access guards: direct CommandBus dispatch without Service binding (403)
        // and foreign role attempting CONFIRM (403) are both rejected.
        (ack_body, ack_sig) = ack_receipt_payload(&svc, &key, 1)?;
        let forged = CommandEnvelope {
            command_key: CONFIRM.into(),
            idempotency_key: "forged-ack-confirm".into(),
            payload: json!({"cursor": "1", "body": ack_body, "signature": ack_sig}),
        };
        let denied = bus
            .dispatch(&base_ctx, forged)
            .await
            .err()
            .ok_or("expected forged CONFIRM to fail")?;
        assert_eq!(denied.status, 403);
        let mut foreign_role = base_ctx.clone();
        foreign_role.active_role_id = "viewer".into();
        let role_denied = svc
            .confirm(&bus, &foreign_role, 1, ack_body.clone(), ack_sig.clone())
            .await
            .err()
            .ok_or("expected foreign role CONFIRM to fail")?;
        assert_eq!(role_denied.status, 403);

        // Phase C: supplier already accepted ACK for cursor 1, but client crashes before saving ACK receipt.
        db.execute(
            "CREATE TRIGGER abort_before_ack_save BEFORE UPDATE OF confirmed_ack_cursor ON finbridge_stream \
             BEGIN SELECT RAISE(ABORT, 'simulated crash before ACK receipt save'); END;",
        )
        .await?;
        let ack_err = svc
            .confirm(&bus, &base_ctx, 1, ack_body.clone(), ack_sig.clone())
            .await
            .err()
            .ok_or("expected ACK receipt commit failure")?;
        assert!(
            ack_err
                .detail
                .contains("simulated crash before ACK receipt save"),
            "{ack_err:?}"
        );
        db.execute("DROP TRIGGER abort_before_ack_save").await?;
        host.suspend_or_shutdown(true).await?;
    }

    // Reopen after ACK-receipt-save crash: still confirmed=0, 1 posting group -> persist ACK receipt cleanly.
    {
        let host = stand.open()?;
        let bus = SqliteFinBridgeBus(host.clone());
        let query = SqliteFinBridgeQuery(host.clone());
        let svc = bind_service(&base_ctx, &key)?;
        svc.prepare(&bus, &query, &base_ctx).await?;
        let db = SqliteDb(host.clone());
        let prefix = svc.prefix(&query, &base_ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (1, 1, 0)
        );
        db.expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_stream WHERE ack_receipt_jcs IS NULL",
            &["1"],
        )
        .await?;

        // Negative boundary: wrong cursor (2 != pending 1) is rejected.
        let (wrong_body, wrong_sig) = ack_receipt_payload(&svc, &key, 2)?;
        assert!(
            svc.confirm(&bus, &base_ctx, 2, wrong_body, wrong_sig)
                .await
                .is_err()
        );

        // Recovery: apply supplier's signed ACK receipt for cursor 1.
        svc.confirm(&bus, &base_ctx, 1, ack_body.clone(), ack_sig.clone())
            .await?;
        // Repeat confirm with same receipt is idempotent.
        let ack_payload = json!({"cursor": "1", "body": ack_body, "signature": ack_sig});
        let ack_replay = send_cmd(&svc, &bus, &base_ctx, CONFIRM, ack_payload).await?;
        assert!(ack_replay.idempotency_replayed);
        assert_eq!(ack_replay.data["outcome"], "CONFIRMED");
        host.suspend_or_shutdown(true).await?;
    }

    // Final reopen: verify 1 posting group, 1 confirmed position, intact ACK receipt & FK integrity.
    let final_host = stand.open()?;
    let query = SqliteFinBridgeQuery(final_host.clone());
    let svc = bind_service(&base_ctx, &key)?;
    let db = SqliteDb(final_host.clone());
    let prefix = svc.prefix(&query, &base_ctx).await?;
    assert_eq!(
        (prefix.processed, prefix.pending, prefix.confirmed),
        (1, 1, 1)
    );
    db.expect(
        "SELECT count(*)||'/'||count(DISTINCT posting_group_id) FROM finbridge_inbox_fact",
        &["1/1"],
    )
    .await?;
    db.expect(
        "SELECT CAST(count(*) AS TEXT) FROM finbridge_fact_posting_group",
        &["1"],
    )
    .await?;
    let stored_ack = db
        .rows("SELECT ack_receipt_jcs FROM finbridge_stream")
        .await?;
    let [raw_ack] = stored_ack.as_slice() else {
        return Err("expected single finbridge_stream row".into());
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
    db.expect("PRAGMA foreign_key_check", &[]).await?;
    final_host.suspend_or_shutdown(true).await?;
    Ok(())
}

/// Rollback check: restore isolated SQLite stand from the pre-rehearsal backup snapshot
/// and verify zero rehearsal residue.
#[tokio::test]
async fn rollback_restores_original_isolated_snapshot() -> TestResult {
    let stand = IsolatedStand::new()?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let owner = new_owner_ctx();
    let base_ctx = service_ctx(&owner);
    {
        let host = stand.open()?;
        let (_bus, _query) = bootstrap_and_seed(&host, &owner).await?;
        host.suspend_or_shutdown(true).await?;
    }

    // Save clean baseline copy before running rehearsal mutations.
    let backup = tempfile::tempdir()?;
    copy_sqlite_files(&stand.db_path, backup.path())?;

    // Mutate working copy during rehearsal.
    {
        let host = stand.open()?;
        let bus = SqliteFinBridgeBus(host.clone());
        let query = SqliteFinBridgeQuery(host.clone());
        let svc = bind_service(&base_ctx, &key)?;
        svc.prepare(&bus, &query, &base_ctx).await?;
        let payment = signed_fact(&key, 0, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["money"]["amount"] = json!("1000.00");
            f["externalLegalDocId"] = json!(PAY_DOC_EXT_ID);
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
        });
        let res = send_cmd(&svc, &bus, &base_ctx, INGEST, payment).await?;
        assert_eq!(res.data["outcome"], "POSTED");
        let p = svc.prefix(&query, &base_ctx).await?;
        assert_eq!((p.processed, p.pending, p.confirmed), (1, 1, 0));
        host.suspend_or_shutdown(true).await?;
    }

    // Restore from clean baseline snapshot and verify zero residue.
    for suffix in ["", "-wal", "-shm"] {
        let candidate = stand.db_path.with_file_name(format!(
            "{}{suffix}",
            stand
                .db_path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid db filename")?
        ));
        if candidate.exists() {
            std::fs::remove_file(candidate)?;
        }
    }
    copy_sqlite_files(
        &backup.path().join("finbridge_rehearsal.db"),
        stand.db_path.parent().ok_or("missing parent dir")?,
    )?;

    let restored = stand.open()?;
    let query = SqliteFinBridgeQuery(restored.clone());
    let svc = bind_service(&base_ctx, &key)?;
    let db = SqliteDb(restored.clone());
    let p = svc.prefix(&query, &base_ctx).await?;
    assert_eq!((p.processed, p.pending, p.confirmed), (0, 0, 0));
    db.expect(
        "SELECT CAST(count(*) AS TEXT) FROM finbridge_inbox_fact",
        &["0"],
    )
    .await?;
    db.expect(
        "SELECT CAST(count(*) AS TEXT) FROM finbridge_delivery",
        &["0"],
    )
    .await?;
    db.expect("PRAGMA foreign_key_check", &[]).await?;
    restored.suspend_or_shutdown(true).await?;
    Ok(())
}
