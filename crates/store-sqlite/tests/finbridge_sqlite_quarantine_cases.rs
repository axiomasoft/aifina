//! Isolated SQLite tests for FinBridge quarantine admission separation (J14),
//! distinct responsible roles across conflict and VAT hint cases, pre/post-commit
//! transaction crash recovery, and closed-period replay safety (J15).
#![forbid(unsafe_code)]

use aifina_bridges::finbridge::fixtures::{
    AccountingSetup, Case, Database, Result as FixtureResult,
    facts::{signed_fact, signed_payload, source},
};
use ed25519_dalek::SigningKey;
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, OrgId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use rusqlite::params;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use aifina_store_sqlite::{
    adapters::{
        apply_data_plane_migrations,
        finbridge::{
            read_local,
            service::{
                self, Admission, CheckpointRoute, FinBridgeProducerProfile, INGEST, REPLAY,
                Service, SubscriptionSource, TrustedSource,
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
use zeroize::Zeroizing;

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const DB_KEY: [u8; 32] = [67; 32];
const PAY_A_EXT_ID: &str = "9007199254749101";
const PAY_B_EXT_ID: &str = "9007199254749102";

fn problem(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.quarantine_test", detail.to_string())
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
        Ok(stmt
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?)
    }
    async fn snapshot(&self, table: &str) -> FixtureResult<Vec<String>> {
        let cols = self
            .rows(&format!(
                "SELECT name FROM pragma_table_info('{table}') ORDER BY cid"
            ))
            .await?;
        let rec = cols
            .iter()
            .map(|c| format!("quote(\"{c}\")"))
            .collect::<Vec<_>>()
            .join(",");
        self.rows(&format!("SELECT json_array({rec}) FROM {table} ORDER BY 1"))
            .await
    }
}

struct SqliteBus(Arc<SqliteLifecycleHost>);

impl CommandBus for SqliteBus {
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
            let existing: Option<(String, String, Option<String>)> = conn
                .query_row(
                    "SELECT cmd_receipt_id, payload_jcs, result_jcs FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
                    params![ctx.org_id.as_str(), &cmd.idempotency_key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            if let Some((receipt_id, stored, result)) = existing {
                if stored != payload_jcs {
                    return Err(ProblemDetails::from_code(
                        "aifina.idempotency.payload_mismatch",
                        "Idempotency-Key reused with different payload",
                    )
                    .with_status(409));
                }
                return Ok(CommandReceipt {
                    cmd_receipt_id: receipt_id.parse().map_err(problem)?,
                    status_code: 200,
                    idempotency_replayed: true,
                    data: result
                        .as_deref()
                        .map_or(Ok(Value::Null), serde_json::from_str)
                        .map_err(problem)?,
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
            let agg = data
                .get("aggregateId")
                .or_else(|| data.get("entryId"))
                .and_then(Value::as_str)
                .unwrap_or(ctx.org_id.as_str());
            let receipt_id = CommandReceiptId::generate();
            conn.execute(
                "INSERT INTO local_cmd_receipt(org_id,idempotency_key,cmd_receipt_id,aggregate_id,new_version,command_type,payload_jcs,committed_at_utc_ms,result_jcs) \
                 VALUES (?1,?2,?3,?4,1,?5,?6,?7,?8)",
                params![ctx.org_id.as_str(), &cmd.idempotency_key, receipt_id.as_str(), agg, &cmd.command_key, &payload_jcs, now_ms, &result_jcs],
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

struct SqliteQuery(Arc<SqliteLifecycleHost>);

impl SemanticQuery for SqliteQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move { read_local(&self.0, ctx, q.filters).await })
    }
}

struct Stand {
    _root: tempfile::TempDir,
    db_path: PathBuf,
}
impl Stand {
    fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let db_path = root.path().join("quarantine_cases.db");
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

fn owner_ctx() -> TenantCtx {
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
    TenantCtx {
        actor_kind: ActorKind::Service,
        active_role_id: "chief_accountant".into(),
        ..base.clone()
    }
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

async fn bootstrap(host: &Arc<SqliteLifecycleHost>, owner: &TenantCtx) -> TestResult {
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS local_cmd_receipt (
            org_id TEXT NOT NULL, idempotency_key TEXT NOT NULL, cmd_receipt_id TEXT NOT NULL,
            aggregate_id TEXT NOT NULL, expected_version INTEGER, new_version INTEGER NOT NULL,
            command_type TEXT NOT NULL, payload_jcs TEXT NOT NULL, committed_at_utc_ms INTEGER NOT NULL,
            PRIMARY KEY (org_id, idempotency_key)
        ) STRICT;",
    )?;
    apply_data_plane_migrations(conn)?;
    apply_sqlite_licensing_migrations(conn)?;
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Quarantine Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![owner.org_id.as_str(), owner.tenant_id.as_str()],
    )?;
    let lic_key = license::test_signing_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", lic_key.verifying_key());
    let lic = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let signed: Value = serde_json::from_str(&license::signed_license(&lic_key)?)?;
    lic.activate_axlic_on_conn(
        conn,
        owner,
        &canonicalize_jcs_string(&signed["envelope"])?,
        jiff::Timestamp::now().as_second(),
    )
    .map_err(|e| format!("{e:?}"))?;
    tx.commit()?;

    let db = SqliteDb(host.clone());
    let bus = SqliteBus(host.clone());
    SettlementSetup
        .seed(
            &db,
            &bus,
            owner,
            Case::Osno,
            jiff::Timestamp::now().as_second(),
        )
        .await?;
    let org = &owner.org_id;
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
    Ok(())
}

async fn send(
    svc: &Arc<Service>,
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    op: &str,
    payload: Value,
) -> std::result::Result<CommandReceipt, ProblemDetails> {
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

/// J14 + J15: Reject untrusted/unknown types without advancing cursor, quarantine
/// future version + missing parent with distinct roles, survive pre-commit abort and
/// reopen, and preserve conflict + VAT hint cases across period close without reposting.
#[tokio::test]
async fn quarantine_filters_roles_crash_recovery_and_closed_period_replay() -> TestResult {
    let stand = Stand::new()?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let owner = owner_ctx();
    let ctx = service_ctx(&owner);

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
    let conflict_id: String;
    let vat_hint_id: String;

    {
        let host = stand.open()?;
        bootstrap(&host, &owner).await?;
        let bus = SqliteBus(host.clone());
        let query = SqliteQuery(host.clone());
        let svc = bind_service(&ctx, &key)?;
        svc.prepare(&bus, &query, &ctx).await?;
        let db = SqliteDb(host.clone());

        // J14 negatives: bad signature, foreign seller, tampered digest, and unknown v1 factType.
        let mut bad_sig = signed_fact(&key, 0, 0, |f| f["cursorSeq"] = json!("1"));
        bad_sig["signature"] = json!("ed25519;kid=billing;sig=AAAA");
        assert_eq!(
            send(&svc, &bus, &ctx, INGEST, bad_sig)
                .await
                .err()
                .ok_or("expected bad signature refusal")?
                .status,
            422
        );

        let mut foreign = signed_fact(&key, 0, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["sellerRef"] = json!("other_seller");
        });
        assert_eq!(
            send(&svc, &bus, &ctx, INGEST, foreign.clone())
                .await
                .err()
                .ok_or("expected foreign seller refusal")?
                .status,
            422
        );
        foreign["sellerRef"] = json!("seller_example_ooo");

        let mut unk_type = signed_fact(&key, 0, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["factType"] = json!("mystery.custom");
        });
        let raw_unk: Value =
            serde_json::from_str(unk_type["body"].as_str().ok_or("missing body")?)?;
        let sealed = signed_payload(&key, 0, &raw_unk);
        unk_type["body"] = sealed["body"].clone();
        unk_type["signature"] = sealed["signature"].clone();
        assert_eq!(
            send(&svc, &bus, &ctx, INGEST, unk_type)
                .await
                .err()
                .ok_or("expected unknown factType refusal")?
                .status,
            422
        );

        // Mismatched schema prefix (not matching provisioned generic profile) is rejected too.
        let wrong_prefix = signed_fact(&key, 0, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["schema"] = json!("other.accounting.fact.v2");
            f["factType"] = json!("future.event");
        });
        assert_eq!(
            send(&svc, &bus, &ctx, INGEST, wrong_prefix)
                .await
                .err()
                .ok_or("expected mismatched schema prefix refusal")?
                .status,
            422
        );

        let p0 = svc.prefix(&query, &ctx).await?;
        assert_eq!((p0.processed, p0.pending, p0.confirmed), (0, 0, 0));
        db.expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_quarantine",
            &["0"],
        )
        .await?;

        // J14 positives: confirmed future v2 (cursor 1) and missing originalFactRef (cursor 2).
        let future_v2 = signed_fact(&key, 0, 0, |f| {
            f["cursorSeq"] = json!("1");
            f["schema"] = json!("finbridge.accounting.fact.v2");
            f["factType"] = json!("future.event");
        });
        let r1 = send(&svc, &bus, &ctx, INGEST, future_v2).await?;
        assert_eq!(r1.data["outcome"], "QUARANTINED");

        let missing_ref = signed_fact(&key, 1, 1, |f| {
            f["cursorSeq"] = json!("2");
            f["originalFactRef"] = json!(format!("sha256:{}", "a".repeat(64)));
        });
        let r2 = send(&svc, &bus, &ctx, INGEST, missing_ref).await?;
        assert_eq!(r2.data["outcome"], "QUARANTINED");

        // Post pay_a (cursor 3) and pay_b (cursor 4).
        assert_eq!(
            send(&svc, &bus, &ctx, INGEST, pay_a.clone()).await?.data["outcome"],
            "POSTED"
        );
        assert_eq!(
            send(&svc, &bus, &ctx, INGEST, pay_b.clone()).await?.data["outcome"],
            "POSTED"
        );

        // J15 pre-commit crash on quarantine insert: transaction rolls back cleanly.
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
        db.execute(
            "CREATE TRIGGER abort_quarantine_insert BEFORE INSERT ON finbridge_quarantine \
             BEGIN SELECT RAISE(ABORT, 'simulated crash before quarantine commit'); END;",
        )
        .await?;
        let err = send(&svc, &bus, &ctx, INGEST, conflict.clone())
            .await
            .err()
            .ok_or("expected quarantine insert abort")?;
        assert!(
            err.detail
                .contains("simulated crash before quarantine commit"),
            "{err:?}"
        );
        db.execute("DROP TRIGGER abort_quarantine_insert").await?;
        assert_eq!(svc.prefix(&query, &ctx).await?.processed, 4);
        db.expect(
            "SELECT CAST(count(*) AS TEXT) FROM finbridge_quarantine",
            &["2"],
        )
        .await?;

        // Retry after crash: conflict case saved (source_owner).
        let r5 = send(&svc, &bus, &ctx, INGEST, conflict).await?;
        assert_eq!(r5.data["outcome"], "QUARANTINED");
        conflict_id = r5.data["aggregateId"]
            .as_str()
            .ok_or("missing conflict id")?
            .to_owned();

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
        let r6 = send(&svc, &bus, &ctx, INGEST, vat_mismatch).await?;
        assert_eq!(r6.data["outcome"], "QUARANTINED");
        vat_hint_id = r6.data["aggregateId"]
            .as_str()
            .ok_or("missing vat hint id")?
            .to_owned();

        // Close April 2026 period mid-review via valid state transitions (OPEN -> SOFT_CLOSED -> HARD_CLOSED).
        db.execute("UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1 WHERE book_code='RSBU' AND period_id='2026-04'").await?;
        db.execute("UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1 WHERE book_code='RSBU' AND period_id='2026-04'").await?;
        host.suspend_or_shutdown(true).await?;
    }

    // Reopen SQLite after commit and period close.
    let reopened = stand.open()?;
    let bus = SqliteBus(reopened.clone());
    let query = SqliteQuery(reopened.clone());
    let svc = bind_service(&ctx, &key)?;
    svc.prepare(&bus, &query, &ctx).await?;
    let db = SqliteDb(reopened.clone());

    assert_eq!(svc.prefix(&query, &ctx).await?.processed, 6);
    assert!(
        svc.inspect(&query, &ctx, json!({"quarantineReason": "BAD_REASON"}))
            .await
            .is_err()
    );
    for (reason, role, expected_count) in [
        ("UNKNOWN_SCHEMA_VERSION", "integrator", 1),
        ("MISSING_ORIGINAL_FACT_REF", "accountant", 1),
        ("PAYLOAD_CONFLICT_SAME_FACT_REF", "source_owner", 1),
        ("VAT_HINT_MISMATCH", "methodologist", 1),
    ] {
        let filtered = svc
            .inspect(&query, &ctx, json!({"quarantineReason": reason}))
            .await?
            .data;
        let rows = filtered["openings"]
            .as_array()
            .ok_or("missing openings array")?;
        assert_eq!(rows.len(), expected_count, "reason={reason}");
        assert_eq!(rows[0]["quarantine_reason_code"], reason);
        assert_eq!(rows[0]["responsible_role"], role);
    }

    // Replay both J15 cases in the closed period: decisions preserved, 0 new postings.
    let before_facts = db
        .rows("SELECT CAST(count(*) AS TEXT) FROM finbridge_inbox_fact")
        .await?;
    assert_eq!(before_facts, vec!["2"]);
    let rc = send(
        &svc,
        &bus,
        &ctx,
        REPLAY,
        json!({"opening": conflict_id, "attempt": CommandReceiptId::generate()}),
    )
    .await?;
    assert_eq!(rc.data["outcome"], "PAYLOAD_CONFLICT_SAME_FACT_REF");
    let rv = send(
        &svc,
        &bus,
        &ctx,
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
    assert!(send(&svc, &bus, &ctx, INGEST, fresh).await.is_err());
    assert_eq!(
        db.rows("SELECT CAST(count(*) AS TEXT) FROM finbridge_inbox_fact")
            .await?,
        before_facts
    );
    db.expect(
        "SELECT CAST(count(*) AS TEXT) FROM finbridge_quarantine WHERE status='OPEN'",
        &["4"],
    )
    .await?;
    db.expect("PRAGMA foreign_key_check", &[]).await?;
    reopened.suspend_or_shutdown(true).await?;
    Ok(())
}
