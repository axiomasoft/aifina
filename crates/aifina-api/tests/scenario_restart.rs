//! Populated bank scenario upgrade, live tenant isolation and competing HTTP receipts.
#![forbid(unsafe_code)]
use pg_session::client as seat_client;
#[path = "support/authenticated_http.rs"]
mod authenticated_http;
#[path = "support/scenario_bank.rs"]
mod bank;
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/pg_session.rs"]
mod pg_session;

use aifina_core::{OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, apply_data_plane_p23_migrations, begin_write_tx,
    metadata_database as database,
};
use aifina_store_sqlite::adapters::{agent_events, scenario};
use aifina_testkit::{
    TestPg19, document_scenario::Call, journal_fixture::cash_and_receivable_accounts,
};
use authenticated_http::{http_post_as, open_http_host};
use axum::{Router, body::Bytes, http::StatusCode};
use bank::*;
use journal_host::*;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::{sync::OnceLock, time::Duration};

const DB: &str = "scenario_restart";
static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const PATH: &str = "/api/v1/bank/scenarios/execute";

async fn catalog(pool: &PgPool) -> Check {
    let identity: (String, bool, bool, String) = sqlx::query_as(
        "SELECT current_user::text,pg_has_role(current_user,'axioma_app','USAGE'),rolsuper OR rolbypassrls,current_setting('search_path') FROM pg_roles WHERE rolname=current_user",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(
        identity,
        (
            "aifina_runtime".into(),
            true,
            false,
            "public, axioma, ext".into()
        )
    );
    for table in TABLES {
        let worm = table == TABLES[1];
        let grants:(bool,bool,bool,bool)=sqlx::query_as("SELECT has_table_privilege('axioma_app',oid,'SELECT'),has_table_privilege('axioma_app',oid,'INSERT'),has_table_privilege('axioma_app',oid,'UPDATE'),has_table_privilege('axioma_app',oid,'DELETE')
          FROM pg_class WHERE oid=to_regclass($1) AND relrowsecurity AND relforcerowsecurity AND row_security_active(oid)")
            .bind(table).fetch_one(pool).await?;
        assert_eq!(grants, (true, true, !worm, !worm), "{table}");
        let policies:Vec<(String,String,bool,String,String)>=sqlx::query_as(
            "SELECT polname::text,polcmd::text,polpermissive,coalesce(pg_get_expr(polqual,polrelid),''),coalesce(pg_get_expr(polwithcheck,polrelid),'')
             FROM pg_policy WHERE polrelid=to_regclass($1) AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY polname")
             .bind(table).fetch_all(pool).await?;
        let expect = [
            ("axg_scope_delete", "d", true),
            ("axg_scope_insert", "a", true),
            ("axg_scope_select", "r", true),
            ("axg_scope_update", "w", true),
            ("axg_tenant", "*", false),
        ];
        assert_eq!(policies.len(), expect.len());
        for ((name, op, permissive, using, check), expected) in policies.iter().zip(expect) {
            assert_eq!((name.as_str(), op.as_str(), *permissive), expected);
            match op.as_str() {
                "*" => {
                    for expr in [using, check] {
                        assert!(
                            expr.contains("org_id =") && expr.contains("current_org_id()"),
                            "{expr}"
                        );
                    }
                }
                "r" => assert!(using.contains("current_actor_id()"), "{using}"),
                "a" => assert!(check.contains("current_active_persona()"), "{check}"),
                "w" if !worm => assert!(
                    using.contains("current_actor_id()") && check.contains("current_org_id()"),
                    "{using} / {check}"
                ),
                _ => assert_eq!(using, "false"),
            }
        }
        let keys:Vec<String>=sqlx::query_scalar("SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid=to_regclass($1) AND contype IN ('f','p') ORDER BY 1")
            .bind(table).fetch_all(pool).await?;
        let mut expected = vec!["PRIMARY KEY (org_id, id)".to_owned()];
        for (t, col, parent) in FKS {
            if t == table {
                expected.push(format!(
                    "FOREIGN KEY (org_id, {col}) REFERENCES {parent}(org_id, id)"
                ));
            }
        }
        expected.sort();
        assert_eq!(keys, expected);
    }
    let indexes:Vec<String>=sqlx::query_scalar("SELECT indexdef FROM pg_indexes WHERE schemaname='public' AND indexname IN ('agt_step_key_uq','agt_step_receipt_uq','org_memory_pattern_uq') ORDER BY indexname").fetch_all(pool).await?;
    assert_eq!(
        indexes,
        [
            "CREATE UNIQUE INDEX agt_step_key_uq ON public.agt_idempotency_records USING btree (org_id, idempotency_key)",
            "CREATE UNIQUE INDEX agt_step_receipt_uq ON public.agt_idempotency_records USING btree (org_id, receipt_id)",
            "CREATE UNIQUE INDEX org_memory_pattern_uq ON public.org_categorization_memory USING btree (org_id, account_id, party_id, purpose_key, category)"
        ]
    );
    Ok(())
}

async fn inspect(pool: &PgPool, c: &TenantCtx, b: &Batch, keys: &[&str]) -> Check<Vec<Effect>> {
    let mut tx = begin_write_tx(
        pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?,
    )
    .await?;
    let progress = sqlx::query_as::<_, Progress>(PROGRESS)
        .bind(ORG)
        .bind(RUN)
        .fetch_all(tx.conn())
        .await?;
    let rows = sqlx::query_as::<_, Effect>(EFFECTS)
        .bind(ORG)
        .bind(RUN)
        .fetch_all(tx.conn())
        .await?;
    verify(b, &progress, &rows, keys)?;
    tx.rollback().await?;
    Ok(rows)
}

async fn isolation(pool: &PgPool, contexts: &[&TenantCtx], rows: &[Effect]) -> Check {
    catalog(pool).await?;
    let mut own = begin_write_tx(
        pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(contexts[0], 1, false)?,
    )
    .await?;
    let (account, party): (String, String) =
        sqlx::query_as("SELECT account_id,party_id FROM org_categorization_memory WHERE org_id=$1")
            .bind(ORG)
            .fetch_one(own.conn())
            .await?;
    own.rollback().await?;
    for c in contexts {
        let local = c.org_id.as_str() == ORG;
        let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
        let mut tx = begin_write_tx(pool, &p).await?;
        let n = if local { 1_i64 } else { 0 };
        for table in TABLES {
            let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                "SELECT count(*) FROM {table} WHERE org_id=$1"
            )))
            .bind(ORG)
            .fetch_one(tx.conn())
            .await?;
            assert_eq!(
                count,
                if table == TABLES[1] {
                    n * i64::try_from(rows.len())?
                } else {
                    n
                },
                "{table}"
            );
            if table != TABLES[1] {
                let updated = sqlx::query(AssertSqlSafe(format!(
                    "UPDATE {table} SET id=id WHERE org_id=$1"
                )))
                .bind(ORG)
                .execute(tx.conn())
                .await?;
                assert_eq!(updated.rows_affected(), u64::from(local));
            }
        }
        let joined:i64=sqlx::query_scalar("SELECT count(*) FROM agt_idempotency_records i JOIN agt_scenario_runs r ON r.id=i.scenario_run_id JOIN cmd_receipt c ON c.id=i.receipt_id WHERE r.id=$1")
            .bind(RUN).fetch_one(tx.conn()).await?;
        assert_eq!(joined, n * i64::try_from(rows.len())?);
        tx.rollback().await?;
        if local {
            continue;
        }
        // With a valid local parent the only remaining violation is the foreign receipt.
        let mut tx = begin_write_tx(pool, &p).await?;
        let org = c.org_id.as_str();
        sqlx::query(agent_events::SESSION)
            .bind(org)
            .bind(c.session_id.as_str())
            .bind(c.actor_id.as_str())
            .bind(1_i64)
            .execute(tx.conn())
            .await?;
        sqlx::query(agent_events::RUN)
            .bind(org)
            .bind(LOCAL_RUN)
            .bind(c.session_id.as_str())
            .bind(1_i64)
            .bind(c.actor_id.as_str())
            .execute(tx.conn())
            .await?;
        sqlx::query(INSERT_RUN)
            .bind(org)
            .bind(LOCAL_RUN)
            .execute(tx.conn())
            .await?;
        let err = sqlx::query(INSERT_STEP)
            .bind(org)
            .bind(LOCAL_RUN)
            .bind(&rows[0].2)
            .execute(tx.conn())
            .await
            .err()
            .ok_or("foreign receipt accepted")?;
        assert_eq!(
            err.as_database_error().and_then(|d| d.code()).as_deref(),
            Some("23503"),
            "{err}"
        );
        tx.rollback().await?;
        for (sql, ids) in [
            (INSERT_RUN, vec![RUN]),
            (INSERT_STEP, vec![RUN, rows[0].2.as_str()]),
            (INSERT_MEMORY, vec![&party, &account]),
            (INSERT_TERMS, vec![&account]),
        ] {
            for (org, code) in [(ORG, "42501"), (c.org_id.as_str(), "23503")] {
                let mut tx = begin_write_tx(pool, &p).await?;
                let mut q = sqlx::query(sql).bind(org);
                for id in &ids {
                    q = q.bind(*id);
                }
                let err = q
                    .execute(tx.conn())
                    .await
                    .err()
                    .ok_or("cross-scope insert succeeded")?;
                assert_eq!(
                    err.as_database_error().and_then(|d| d.code()).as_deref(),
                    Some(code),
                    "{sql}: {err}"
                );
                tx.rollback().await?;
            }
        }
    }
    Ok(())
}

async fn host(pg: &TestPg19, c: &TenantCtx) -> Check<(PgPool, Router)> {
    Ok(open_http_host(
        pg,
        DB,
        c,
        placement,
        |bus, _| Ok(bus),
        &[("operator", "chief_accountant")],
        |_| {},
    )
    .await?)
}

type Response = (StatusCode, bool, Bytes);
fn problem(
    (status, replayed, raw): Response,
    expected_status: u16,
    code: &str,
    kind: &str,
) -> Check {
    let v: Value = serde_json::from_slice(&raw)?;
    assert_eq!((status.as_u16(), replayed), (expected_status, false), "{v}");
    assert_eq!(v["status"], expected_status);
    assert_eq!(v["code"], code);
    assert_eq!(v["type"], format!("urn:axioma:problem:{kind}"));
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&v)?);
    Ok(())
}

async fn race(a: &Router, b: &Router) -> Check<(&'static str, Bytes)> {
    let barrier = tokio::sync::Barrier::new(2);
    let cursor = json!({"runId":RUN,"txId":NEXT});
    let send = async |app: &Router, key: &str| {
        barrier.wait().await;
        http_post_as(app, "operator", PATH, key, &cursor).await
    };
    let (left, right) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::try_join!(send(a, KEYS[0]), send(b, KEYS[1]))
    })
    .await??;
    let (key, win, loss) = if left.0 == StatusCode::OK {
        (KEYS[0], left, right)
    } else {
        (KEYS[1], right, left)
    };
    assert_eq!((win.0.as_u16(), win.1), (200, false), "{win:?} {loss:?}");
    problem(
        loss,
        422,
        "aifina.validation.invalid_payload",
        "validation:invalid-payload",
    )?;
    Ok((key, win.2))
}

async fn same_key_race(a: &Router, b: &Router) -> Check<Bytes> {
    let barrier = tokio::sync::Barrier::new(2);
    let cursor = json!({"runId":RUN,"txId":THIRD});
    let send = async |app: &Router| {
        barrier.wait().await;
        http_post_as(app, "operator", PATH, SAME_KEY, &cursor).await
    };
    let (left, right) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::try_join!(send(a), send(b))
    })
    .await??;
    let (win, retry, retry_app) = if left.0 == StatusCode::OK && !left.1 {
        (left, right, b)
    } else {
        (right, left, a)
    };
    assert_eq!((win.0.as_u16(), win.1), (200, false), "{win:?} {retry:?}");
    let replay = if retry.0 == StatusCode::CONFLICT {
        problem(
            retry,
            409,
            "aifina.idempotency.command_in_progress",
            "idempotency:command-in-progress",
        )?;
        http_post_as(retry_app, "operator", PATH, SAME_KEY, &cursor).await?
    } else {
        retry
    };
    assert_eq!((replay.0.as_u16(), replay.1), (200, true), "{replay:?}");
    assert_eq!(replay.2, win.2);
    Ok(win.2)
}

#[tokio::test]
async fn scenario_receipt_exclusion_after_upgrade() -> Check {
    if !child("scenario_receipt_exclusion_after_upgrade")? {
        return Ok(());
    }
    let pg = PG
        .get_or_init(|| TestPg19::start("scenario", DB, "metadata_admin"))
        .as_ref()
        .map_err(String::as_str)?;
    let owner = TenantCtx {
        org_id: OrgId::parse(ORG)?,
        ..ctx()
    };
    let peer = TenantCtx {
        tenant_id: owner.tenant_id.to_owned(),
        ..ctx()
    };
    let foreign = ctx();
    let contexts = [&owner, &peer, &foreign];
    let admin = initialize(pg, &contexts).await?;
    let (pool, bus, reads) = open(pg, &contexts).await?;
    let bus = pg_session::SessionBus::new(bus, journal_host::placement(&pool, &contexts))?;
    catalog(&pool).await?;
    sqlx::raw_sql(PREDECESSOR).execute(&admin).await?;
    let b = batch(&owner, true)?;
    let mut seed = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(cash_and_receivable_accounts(ORG, "USD")))
        .execute(&mut *seed)
        .await?;
    for (sql, args) in &b.seed {
        let mut q = sqlx::query(*sql);
        for arg in args {
            q = q.bind(arg);
        }
        q.execute(&mut *seed).await?;
    }
    seed.commit().await?;
    let (entry, replayed) = command(
        &bus,
        &owner,
        Call::new(scenario::START, "bank-start", b.signed.to_owned()),
    )
    .await?;
    assert!(!replayed);
    let first = inspect(&pool, &owner, &b, &[]).await?;
    assert_eq!(first[0].4, entry);
    for _ in 0..2 {
        apply_data_plane_p23_migrations(&admin).await?;
        let credits:(i64,i64)=sqlx::query_as("SELECT reserved_microcredits,captured_microcredits FROM agt_run WHERE org_id=$1 AND id=$2")
          .bind(ORG).bind(RUN).fetch_one(&admin).await?;
        assert_eq!(credits, (0, 0));
        assert_eq!(inspect(&pool, &owner, &b, &[]).await?, first);
        isolation(&pool, &contexts, &first).await?;
    }
    drop((bus, reads));
    admin.close().await;
    pool.close().await;

    let (pool, a) = host(pg, &owner).await?;
    let (other, bus) = host(pg, &owner).await?;
    let (key, body) = race(&a, &bus).await?;
    let second = inspect(&pool, &owner, &b, &[key]).await?;
    assert_eq!(second[0], first[0]);
    assert_eq!(body.as_ref(), second[1].7.as_bytes());
    let response: Value = serde_json::from_slice(&body)?;
    assert_eq!(response["meta"]["cmdReceiptId"], second[1].2);
    let same_body = same_key_race(&a, &bus).await?;
    let saved = inspect(&pool, &owner, &b, &[key, SAME_KEY]).await?;
    assert_eq!(saved[..2], second[..2]);
    assert_eq!(same_body.as_ref(), saved[2].7.as_bytes());
    let same_response: Value = serde_json::from_slice(&same_body)?;
    assert_eq!(same_response["meta"]["cmdReceiptId"], saved[2].2);
    drop((a, bus));
    pool.close().await;
    other.close().await;

    let (pool, app) = host(pg, &owner).await?;
    isolation(&pool, &contexts, &saved).await?;
    assert_eq!(inspect(&pool, &owner, &b, &[key, SAME_KEY]).await?, saved);
    for (idemp, valid, expected) in [(key, NEXT, &body), (SAME_KEY, THIRD, &same_body)] {
        for step in [valid, FIRST, valid] {
            let result = http_post_as(
                &app,
                "operator",
                PATH,
                idemp,
                &json!({"runId":RUN,"txId":step}),
            )
            .await?;
            if step == valid {
                assert_eq!((result.0.as_u16(), result.1), (200, true));
                assert_eq!(result.2, *expected);
            } else {
                problem(
                    result,
                    422,
                    "aifina.idempotency.fingerprint_mismatch",
                    "idempotency:fingerprint-mismatch",
                )?;
            }
            assert_eq!(inspect(&pool, &owner, &b, &[key, SAME_KEY]).await?, saved);
        }
    }
    problem(
        http_post_as(
            &app,
            "operator",
            "/api/v1/bank/scenarios/resume",
            "resume-completed-pivot",
            &json!({"runId":RUN,"txId":THIRD}),
        )
        .await?,
        422,
        "aifina.validation.invalid_payload",
        "validation:invalid-payload",
    )?;
    assert_eq!(inspect(&pool, &owner, &b, &[key, SAME_KEY]).await?, saved);
    let reads = aifina_store_pg::PgSemanticQuery::new(placement(&pool, &contexts));
    for c in contexts {
        let v = query(
            &reads,
            c,
            scenario::DIGEST,
            json!({"posted_on":"2026-03-15"}),
        )
        .await?;
        digest(
            &v,
            &c.org_id,
            if c.org_id == owner.org_id {
                &saved
            } else {
                &[]
            },
        )?;
    }
    drop((app, reads));
    pool.close().await;
    Ok(())
}
