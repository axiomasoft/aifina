//! Runtime-role archive custody under concurrent writes and database restarts.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/archive_subject.rs"]
mod archive_subject;
#[path = "support/authenticated_http.rs"]
mod http;
#[path = "support/journal_host.rs"]
mod journal_host;
use seat_client::license as licensed_bus;
#[path = "support/pg_session.rs"]
mod pg_session;
use aifina_core::{TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{
    CommandBus, CommandEnvelope, CustodyBlobRef, FileCustodyPort, QueryRequest, SemanticQuery,
};
use aifina_store_pg::{
    metadata_database as database,
    tenant_tx::{begin_read_tx, begin_write_tx},
    *,
};
use aifina_testkit::{TestPg19, archive_retention_scenario::*, document_scenario::Call};
use journal_host::*;
use licensed_bus::{activate_license, licensed_bus};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, OnceLock};

const DB: &str = "archive_retention";
fn scope(c: &TenantCtx) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
async fn schema(pool: &PgPool) -> Res {
    let mut keys: Vec<String> = sqlx::query_scalar(
        "SELECT conrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(conkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=conrelid AND attnum=k.a)
 ||'>'||confrelid::regclass::text||':'||
 (SELECT string_agg(attname,',' ORDER BY n) FROM unnest(confkey) WITH ORDINALITY AS k(a,n) JOIN pg_attribute ON attrelid=confrelid AND attnum=k.a)
 FROM pg_constraint WHERE contype='f' AND convalidated AND conrelid::regclass::text IN
 ('doc_archive_manifest','doc_archive_artifact','doc_archive_evidence')").fetch_all(pool).await?;
    keys.sort();
    assert_eq!(keys, PARENTS);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_class c WHERE relname IN
 ('doc_archive_manifest','doc_archive_artifact','doc_archive_evidence','custody_blob')
 AND relrowsecurity AND relforcerowsecurity
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid AND polname='axg_tenant' AND NOT polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])
 AND EXISTS(SELECT FROM pg_policy WHERE polrelid=c.oid AND polname='axg_scope_select' AND polpermissive AND polroles=ARRAY['axioma_app'::regrole::oid])").fetch_one(pool).await?;
    assert_eq!(count, 4);
    Ok(())
}
async fn snapshot(pool: &PgPool, c: &TenantCtx) -> Res<Vec<String>> {
    let mut tx = begin_read_tx(pool, &scope(c)?).await?;
    let mut rows = Vec::new();
    for (table, filter) in [
        ("fin_journal_entry", "TRUE"),
        ("sys_audit_record", "id='aud_01J00000000000000000000011'"),
        ("doc_archive_manifest", "TRUE"),
        ("doc_archive_artifact", "TRUE"),
        (
            "custody_blob",
            "blob_ref IN (SELECT blob_ref FROM doc_archive_artifact WHERE org_id=$1)",
        ),
    ] {
        let sql = format!(
            "SELECT row_to_json(t)::text FROM {table} t WHERE org_id=$1 AND {filter} ORDER BY 1"
        );
        let result: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(c.org_id.as_str())
            .fetch_all(tx.conn())
            .await?;
        assert!(!result.is_empty(), "{table}");
        rows.extend(result);
    }
    tx.commit().await?;
    Ok(rows)
}

fn envelope(c: Call) -> CommandEnvelope {
    CommandEnvelope {
        command_key: c.key.into(),
        idempotency_key: c.idempotency,
        payload: c.body,
    }
}
struct Host {
    pool: PgPool,
    bus: crate::pg_session::SessionBus,
    reads: PgSemanticQuery,
    cas: Arc<PgFileCustody>,
}
impl Host {
    async fn start(pg: &TestPg19, all: &[&TenantCtx]) -> Res<Self> {
        let (pool, bus, reads) = open(pg, all).await?;
        let router = placement(&pool, all);
        let bus = pg_session::SessionBus::new(bus, router.clone())?;
        let cas = Arc::new(PgFileCustody::new(
            router,
            Arc::new(PerOrgTokenBucket::new()),
        ));
        Ok(Self {
            pool,
            bus,
            reads,
            cas,
        })
    }
    fn store(&self, c: &TenantCtx) -> Arc<PgPiiVaultStore> {
        Arc::new(PgPiiVaultStore::new(
            self.pool.clone(),
            c.tenant_id.as_str(),
            c.actor_id.as_str(),
            "chief_accountant",
            1,
        ))
    }
    async fn run(&self, c: &TenantCtx, prior: Option<&str>) -> Res<String> {
        exercise(
            async |call: Call| {
                let r = self.bus.dispatch(c, envelope(call)).await?;
                Ok((
                    r.cmd_receipt_id.to_string(),
                    r.idempotency_replayed,
                    r.data["aggregateId"].as_str().ok_or("aggregate")?.into(),
                ))
            },
            async |doc: &str| Ok(query(&self.reads, c, VIEW, json!({"id":doc})).await?),
            prior,
        )
        .await
    }
    async fn cut(&self, c: &TenantCtx) -> Res {
        let hook: PgTx2Hook = Arc::new(|tx| {
            Box::pin(async move {
                let staged: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM doc_archive_artifact a
                     JOIN custody_blob b USING(org_id,blob_ref) WHERE hold_mode='WORM_RETENTION'",
                )
                .fetch_one(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                assert_eq!(staged, 2);
                Err(PgStoreError::Metadata(
                    aifina_core::ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "after seal",
                    )
                    .with_status(503),
                ))
            })
        });
        let e = with_pg_tx_hook(hook, self.bus.dispatch(c, envelope(seal(DOC, "seal"))))
            .await
            .err()
            .ok_or("no cut")?;
        assert_eq!(
            (e.status, e.code.as_str(), e.detail.as_str()),
            (503, "aifina.infra.upstream_unavailable", "after seal")
        );
        let mut tx = begin_read_tx(&self.pool, &scope(c)?).await?;
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM doc_archive_manifest),
                    (SELECT count(*) FROM doc_archive_artifact),
                    (SELECT count(*) FROM custody_blob)",
        )
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(counts, (0, 0, 0));
        tx.commit().await?;
        Ok(())
    }

    async fn isolation(&self, owner: &TenantCtx, others: &[&TenantCtx]) -> Res {
        let runtime: bool = sqlx::query_scalar(
            "SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','MEMBER')
             AND NOT rolbypassrls AND NOT rolsuper FROM pg_roles WHERE rolname=current_user",
        ).fetch_one(&self.pool).await?;
        assert!(runtime);
        let before = snapshot(&self.pool, owner).await?;
        for &c in others {
            assert_eq!(
                command(&self.bus, c, seal(CONTROL, "control")).await?,
                (CONTROL.into(), false)
            );
            assert_eq!(
                query(&self.reads, c, VIEW, json!({"id":CONTROL})).await?,
                manifest(CONTROL)
            );
            let e = self
                .reads
                .execute(
                    c,
                    QueryRequest {
                        view_key: VIEW.into(),
                        filters: json!({"id":DOC}),
                        cursor: None,
                        limit: 1,
                    },
                )
                .await
                .err()
                .ok_or("foreign read")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (404, "aifina.resource.not_found")
            );
            let e = self
                .bus
                .dispatch(c, envelope(seal(DOC, "foreign")))
                .await
                .err()
                .ok_or("foreign write")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (404, "aifina.resource.not_found")
            );
            let mut tx = begin_write_tx(&self.pool, &scope(c)?).await?;
            let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM doc_archive_manifest")
                .fetch_all(tx.conn())
                .await?;
            assert_eq!(ids, [CONTROL]);
            assert_eq!(
                sqlx::query("UPDATE doc_archive_manifest SET retain_until=NULL WHERE org_id=$1")
                    .bind(owner.org_id.as_str())
                    .execute(tx.conn())
                    .await?
                    .rows_affected(),
                0
            );
            let err = sqlx::query(
                "INSERT INTO doc_archive_manifest
                 SELECT $1,id,document_id,retention_rule,retain_until,manifest_jcs,manifest_blake3
                 FROM doc_archive_manifest WHERE id=$2",
            )
            .bind(owner.org_id.as_str())
            .bind(CONTROL)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign insert")?;
            assert_eq!(
                err.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("42501"),
                "{err}"
            );
            tx.rollback().await?;
            assert_eq!(
                command(&self.bus, c, seal(LONG, "max")).await?,
                (LONG.into(), false)
            );
            assert_eq!(
                query(&self.reads, c, VIEW, json!({"id":LONG})).await?,
                manifest(LONG)
            );
            with_pg_custody_context(
                c.clone(),
                false,
                custody(self.cas.as_ref(), &c.org_id, true, LOCKED),
            )
            .await?;
            classifications(
                async |call| Ok(command(&self.bus, c, call).await?.0),
                async |id: &str| Ok(query(&self.reads, c, VIEW, json!({"id":id})).await?),
            )
            .await?;
            assert_eq!(snapshot(&self.pool, owner).await?, before);
        }
        // The manifest trigger rejects shortening. Append-only artifacts deny
        // DELETE at the grant boundary, before any row trigger runs.
        for (sql, state) in [
            (
                "UPDATE doc_archive_manifest SET retain_until='2031-12-31' WHERE org_id=$1 AND id=$2",
                "55000",
            ),
            (
                "DELETE FROM doc_archive_artifact WHERE org_id=$1 AND manifest_id=$2",
                "42501",
            ),
        ] {
            let mut tx = begin_write_tx(&self.pool, &scope(owner)?).await?;
            let err = sqlx::query(sql)
                .bind(owner.org_id.as_str())
                .bind(DOC)
                .execute(tx.conn())
                .await
                .err()
                .ok_or("WORM")?;
            assert_eq!(
                err.as_database_error().and_then(|e| e.code()).as_deref(),
                Some(state),
                "{err}"
            );
            tx.rollback().await?;
        }
        assert_eq!(snapshot(&self.pool, owner).await?, before);
        Ok(())
    }

    async fn race(&self, c: &TenantCtx) -> Res {
        let gate = tokio::sync::Barrier::new(4);
        let send = async |doc: &str, tag: &str| {
            gate.wait().await;
            self.bus.dispatch(c, envelope(seal(doc, tag))).await
        };
        let deletion = async {
            gate.wait().await;
            self.cas
                .delete_blob(&c.org_id, &CustodyBlobRef(format!("vault://sha256/{XML}")))
                .await
        };
        let revision = async {
            gate.wait().await;
            let page = query(&self.reads, c, VIEW, json!({"id":DOC})).await?;
            archive_subject::revision(&page)
        };
        let (long, replace, delete, projection) = tokio::join!(
            send(LONG, "max"),
            send(DOC, "replacement"),
            deletion,
            revision
        );
        assert_eq!(long?.data["aggregateId"], LONG);
        for e in [
            replace.err().ok_or("replace")?,
            delete.err().ok_or("delete")?,
        ] {
            assert_eq!((e.status, e.code.as_str()), (423, LOCKED));
        }
        projection?;
        assert_eq!(
            query(&self.reads, c, VIEW, json!({"id":LONG})).await?,
            manifest(LONG)
        );
        Ok(())
    }
}

async fn http_locked(pg: &TestPg19, c: &TenantCtx) -> Res {
    let (pool, app) = http::open_http_host(
        pg,
        DB,
        c,
        placement,
        licensed_bus,
        &[("accountant", "chief_accountant")],
        |_| {},
    )
    .await?;
    for doc in [DOC, ASSET, LOSS] {
        let (status, _, raw) = http::http_post_as(
            &app,
            "accountant",
            &format!("/api/v1/docs/archive/{doc}/seal"),
            &format!("held-{doc}"),
            &json!({"retentionRule":"FIVE_YEARS"}),
        )
        .await?;
        let problem: Value = serde_json::from_slice(&raw)?;
        assert_eq!(status.as_u16(), 423, "{problem}");
        assert_eq!(problem["code"], LOCKED);
        assert_eq!(problem["status"], 423);
        assert_eq!(raw, canonicalize_jcs_bytes(&problem)?);
    }
    drop(app);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn authenticated_archive_retention() -> Res {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = PG
        .get_or_init(|| TestPg19::start("archive-retention", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let (owner, mut sibling, foreign) = (ctx(), ctx(), ctx());
    sibling.tenant_id = owner.tenant_id.clone();
    let all = [&owner, &sibling, &foreign];
    let admin = initialize(pg, &all).await?;
    let h = Host::start(pg, &all).await?;
    schema(&h.pool).await?;
    sqlx::raw_sql(PREDECESSOR).execute(&admin).await?;
    let vault = archive_subject::Vault::default();
    vault
        .create(&h.store(&owner), h.cas.clone(), &owner.org_id)
        .await?;
    for c in all {
        let mut tx = begin_write_tx(&admin, &scope(c)?).await?;
        sqlx::raw_sql(AssertSqlSafe(seed(
            &c.org_id,
            c.org_id == owner.org_id,
            str::to_ascii_lowercase,
        )?))
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
        schema(&h.pool).await?;
    }
    for c in all {
        activate_license(&h.bus, c, 42).await?;
    }
    h.cut(&owner).await?;
    h.pool.close().await;
    let h = Host::start(pg, &all).await?;
    let receipt = h.run(&owner, None).await?;
    let before = snapshot(&h.pool, &owner).await?;
    h.pool.close().await;
    for _ in 0..2 {
        database::apply_dp_ddl(&admin).await?;
    }
    admin.close().await;
    let h = Host::start(pg, &all).await?;
    schema(&h.pool).await?;
    h.run(&owner, Some(&receipt)).await?;
    assert_eq!(snapshot(&h.pool, &owner).await?, before);
    h.isolation(&owner, &[&sibling, &foreign]).await?;
    http_locked(pg, &owner).await?;
    with_pg_custody_context(owner.clone(), false, async {
        custody(h.cas.as_ref(), &owner.org_id, false, LOCKED).await?;
        open_custody(h.cas.as_ref(), &owner.org_id).await?;
        h.race(&owner).await?;
        let before = snapshot(&h.pool, &owner).await?;
        vault
            .expire(&h.store(&owner), h.cas.clone(), &owner.org_id)
            .await?;
        assert_eq!(snapshot(&h.pool, &owner).await?, before);
        custody(h.cas.as_ref(), &owner.org_id, true, LOCKED).await
    })
    .await?;
    h.pool.close().await;
    let h = Host::start(pg, &all).await?;
    archive_subject::terminal(h.store(&owner).as_ref(), &owner.org_id).await?;
    h.pool.close().await;
    Ok(())
}
