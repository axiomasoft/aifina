use super::*;
#[path = "../../../aifina-testkit/fixtures/payroll/insurance_case.rs"]
mod insurance_case;
#[path = "../../../aifina-testkit/fixtures/payroll/insurance_ledger.rs"]
mod insurance_ledger;
use aifina_core::TenantCtx;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PerOrgTokenBucket, PgPool, adapters::payroll::delivery_claim::PgClaims,
    apply_data_plane_p23_migrations,
};
use aifina_testkit::payroll_egress::ReceiptJournal;
use insurance_case::*;
use insurance_ledger::*;
use sqlx::AssertSqlSafe;
const UPGRADE: &str = "insurance_lite";

async fn catalog(db: &PgPool) -> Check<Vec<String>> {
    let mut schema = vec![];
    for table in TABLES {
        let objects:Vec<String>=sqlx::query_scalar("SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid=to_regclass($1) AND convalidated
        UNION ALL SELECT indexdef FROM pg_indexes WHERE tablename=$1
        UNION ALL SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE tgrelid=to_regclass($1) AND NOT tgisinternal ORDER BY 1").bind(table).fetch_all(db).await?;
        let keys = objects
            .iter()
            .filter(|v| v.starts_with("FOREIGN KEY"))
            .collect::<Vec<_>>();
        if table == "pay_sedo_message_log" {
            assert!(keys.iter().any(|k|k.contains("(org_id, case_id, employment_id, direction_id) REFERENCES pay_sedo_eln_case(org_id, id, employment_id, direction_id)")));
        } else {
            assert!(keys.iter().any(|k| k.contains(
                "(org_id, employment_id, person_id) REFERENCES hr_employment(org_id, id, person_id)"
            )));
            assert!(keys.iter().any(|k| {
                k.contains("(org_id, direction_id) REFERENCES ref_direction(org_id, id)")
            }));
        }
        schema.extend(objects);
    }
    Ok(schema)
}
async fn install(pg: &TestPg19, owner: &TenantCtx) -> Check<PgPool> {
    let fresh = ensure_schema_and_orgs(pg, &[], 1, 1).await?;
    let expected = catalog(&fresh).await?;
    sqlx::query("CREATE DATABASE insurance_lite")
        .execute(&fresh)
        .await?;
    fresh.close().await;
    let db = PgPool::connect(&pg.dsn(UPGRADE, "postgres", "metadata_admin")).await?;
    let temp = tempfile::tempdir()?;
    for sql in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql").into(),
        aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.into(),
        baseline(temp.path(), true)?,
        aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL.into(),
        lite(owner, true)?,
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&db).await?;
    }
    let history = history(owner)?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(AssertSqlSafe(history.as_str()))
            .fetch_one(&db)
            .await?,
        12
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass('pay_earnings_posting') IS NULL")
            .fetch_one(&db)
            .await?
    );
    // Check deployment of the new payroll tables as the ordinary schema migrator.
    // Roll back before exercising the complete incremental installer on the untouched Lite DB.
    let mut ddl = db.begin().await?;
    sqlx::query("SET LOCAL ROLE aifina_migrator")
        .execute(&mut *ddl)
        .await?;
    for spec in aifina_schema_gen::payroll_tables::new_tables()
        .into_iter()
        .filter(|s| TABLES.contains(&s.name))
    {
        let sql = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&spec)?;
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&mut *ddl).await?;
    }
    ddl.rollback().await?;
    // Match metadata_database::apply_dp_ddl. Journal history restoration requires
    // an offline admin migration pool (SET LOCAL row_security = off on tax_period_lock).
    for _ in 0..2 {
        apply_data_plane_p23_migrations(&db).await?;
        assert_eq!(catalog(&db).await?, expected);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(AssertSqlSafe(history.as_str()))
                .fetch_one(&db)
                .await?,
            12
        );
    }
    database::seed_pg_org_and_accounts(
        &db,
        owner.tenant_id.as_str(),
        owner.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let mut tx = TenantTx::begin(
        &db,
        TenantTxPrologue::write(TenantPrologueCtx::from_verified_tenant_ctx(
            owner, 1, false,
        )?),
    )
    .await?;
    sqlx::raw_sql(AssertSqlSafe(setup(owner, true)?))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(db)
}
async fn send_as(bus: &crate::pg_session::SessionBus, c: &TenantCtx, call: Call) -> Outcome {
    let key = call.key;
    bus.dispatch(
        c,
        CommandEnvelope {
            command_key: key.into(),
            idempotency_key: call.idempotency,
            payload: call.body,
        },
    )
    .await
    .map(|r| r.idempotency_replayed)
    .map_err(|e| (e.status, e.code))
}
async fn read<'a>(pool: &'a PgPool, c: &TenantCtx) -> Check<TenantTx<'a>> {
    Ok(TenantTx::begin(
        pool,
        TenantTxPrologue::read(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?),
    )
    .await?)
}
async fn verify(pool: &PgPool, c: &TenantCtx) -> Check {
    let mut tx = read(pool, c).await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT pg_has_role(current_user,'axioma_app','MEMBER')")
            .fetch_one(tx.conn())
            .await?
    );
    for table in TABLES {
        let rules: Vec<String> = sqlx::query_scalar(
            "SELECT polname||'/'||polcmd::text||'/'||polpermissive::text
             FROM pg_class c JOIN pg_policy p ON p.polrelid=c.oid WHERE c.oid=to_regclass($1)
             AND c.relrowsecurity AND c.relforcerowsecurity AND row_security_active(c.oid)
             AND polroles=ARRAY['axioma_app'::regrole::oid] ORDER BY 1",
        )
        .bind(table)
        .fetch_all(tx.conn())
        .await?;
        assert_eq!(
            rules,
            [
                "axg_scope_delete/d/true",
                "axg_scope_insert/a/true",
                "axg_scope_select/r/true",
                "axg_scope_update/w/true",
                "axg_tenant/*/false"
            ],
            "{table}"
        );
    }
    assert_postings(
        sqlx::query_as::<_, Posting>(POSTINGS)
            .fetch_all(tx.conn())
            .await?,
        sqlx::query_scalar(ENTRIES).fetch_all(tx.conn()).await?,
    )?;
    for (sql, expected) in checks(c)? {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql.as_str()))
                .fetch_one(tx.conn())
                .await?,
            expected,
            "{sql}"
        );
    }
    tx.commit().await?;
    let mut peer = ctx();
    peer.org_id = aifina_core::OrgId::parse(PEER)?;
    peer.tenant_id = c.tenant_id.clone();
    let mut limited = c.clone();
    limited.visible_direction_ids = PrefixedUlid::generate("dir")?.to_string();
    let mut unprivileged = c.clone();
    unprivileged.read_sensitive = false;
    for denied in [ctx(), peer, limited, unprivileged] {
        let mut tx = read(pool, &denied).await?;
        for table in TABLES {
            assert_eq!(
                sqlx::query_scalar::<_, i64>(AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {table}"
                )))
                .fetch_one(tx.conn())
                .await?,
                0,
                "{table}"
            );
        }
        tx.commit().await?;
        let mut tx = TenantTx::begin(
            pool,
            TenantTxPrologue::write(TenantPrologueCtx::from_verified_tenant_ctx(
                &denied, 1, false,
            )?),
        )
        .await?;
        let e=sqlx::query("INSERT INTO pay_sedo_eln_case(org_id,id,employment_id,direction_id,person_id,external_eln_id,status,certified,awaiting_earnings,revision)
        VALUES($1,'eln_01J00000000000000000000123',$2,$3,'pty_01J00000000000000000000014','foreign','Open',FALSE,FALSE,1)").bind(c.org_id.as_str()).bind(EMP).bind(DIR).execute(tx.conn()).await.unwrap_err();
        assert_eq!(
            e.as_database_error().and_then(|d| d.code()).as_deref(),
            Some("42501"),
            "{e}"
        );
        tx.rollback().await?;
    }
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_delivery() -> Check {
    let pg = shared_pg()?;
    let owner = ctx();
    let mut hr = owner.clone();
    hr.active_role_id = "hr_payroll".into();
    let db = install(pg, &owner).await?;
    let operator = Arc::new(ReceiptJournal::default());
    let mut pending = None;
    let mut case = None;
    let mut receipt = None;
    for phase in 0..4 {
        let (pool, bus, reads) = open_in(pg, &[&owner], UPGRADE).await?;
        let router = placement_in(&pool, &[&owner], UPGRADE);
        let bus = licensed_bus(bus, router.clone())?
            .with_payroll_handler(payroll_handler(operator.clone()));
        let bus = crate::pg_session::SessionBus::new(bus, router.clone())?;
        let send = async |c: Call| send_as(&bus, &hr, c).await;
        let claims = PgClaims(&router, &PerOrgTokenBucket::new(), &hr);
        if let Some(key) = pending.take() {
            reconcile(&claims, &hr, &key, &operator).await?;
        }
        match phase {
            0 => {
                licensed_bus::activate_license(&bus, &owner, 42).await?;
                bootstrap(&async |c| send_as(&bus, &owner, c).await).await;
                let (http_pool, app) = open_http_host_with_owner(
                    pg,
                    UPGRADE,
                    &owner,
                    |p, c| placement_in(p, c, UPGRADE),
                    payroll_handler(operator.clone()),
                )
                .await?;
                let (st, _, body) = http_post_as(
                    &app,
                    "payroll-session",
                    "/api/v1/payroll/statutory/reply/prepare-sign",
                    "insurance-missing-proof",
                    &json!({}),
                )
                .await?;
                let problem: Value = serde_json::from_slice(&body)?;
                assert_eq!(st, StatusCode::FORBIDDEN, "{problem}");
                assert_eq!(problem["code"], "aifina.auth.ai_execution_forbidden");
                assert_eq!(problem["status"], 403);
                drop(app);
                http_pool.close().await;
                let start = event("certificate.open", "10910", "opened");
                assert_eq!(
                    inbound(&owner, start, &async |c| send_as(&bus, &owner, c).await).await,
                    Err((403, "aifina.authz.access_denied".into()))
                );
                for pii in [false, true] {
                    let mut limited = hr.clone();
                    limited.read_sensitive = pii;
                    limited.visible_direction_ids = PrefixedUlid::generate("dir")?.to_string();
                    let expected = if pii {
                        Err((422, "aifina.payroll.invalid_adjustment".into()))
                    } else {
                        denied()
                    };
                    let call = event("certificate.open", "10910", "opened");
                    assert_eq!(
                        inbound(&limited, call, &async |c| send_as(&bus, &limited, c).await).await,
                        expected
                    );
                }
                insurance_case::open(&hr, &send).await;
                sqlx::query("ALTER TABLE pay_sedo_message_log ADD CONSTRAINT reject_charge CHECK (external_message_id<>'certified')").execute(&db).await?;
                assert_eq!(
                    inbound(&hr, certified(), &send).await,
                    Err((500, "aifina.tax.storage_error".into()))
                );
                let mut tx = read(&pool, &hr).await?;
                assert_eq!(sqlx::query_scalar::<_,i64>("SELECT (SELECT count(*) FROM pay_earnings_posting)+(SELECT count(*) FROM fin_entry_seal)").fetch_one(tx.conn()).await?,0);
                case = Some(PrefixedUlid::parse(
                    &sqlx::query_scalar::<_, String>(
                        "SELECT id FROM pay_sedo_eln_case WHERE status='Open'",
                    )
                    .fetch_one(tx.conn())
                    .await?,
                )?);
                tx.commit().await?;
                sqlx::query("ALTER TABLE pay_sedo_message_log DROP CONSTRAINT reject_charge")
                    .execute(&db)
                    .await?;
                request(&hr, &send).await;
            }
            1 => {
                replay(&hr, &send, "axioma.idempotency.fingerprint_mismatch").await;
                verdict(&hr, false, &send).await;
            }
            2 => {
                verdict(&hr, true, &send).await;
                Box::pin(close(
                    &async |c| send_as(&bus, &owner, c).await,
                    async |k: &str, v| query(&reads, &owner, k, v).await,
                ))
                .await?;
            }
            _ => verify(&pool, &hr).await?,
        }
        if phase < 2 {
            let mut tx = read(&pool, &hr).await?;
            let id=sqlx::query_scalar::<_,String>("SELECT id FROM cmd_receipt WHERE idempotency_key='metadata-contract-certified' AND status='COMPLETED'").fetch_one(tx.conn()).await?;
            if phase == 0 {
                receipt = Some(id);
            } else {
                assert_eq!(Some(id), receipt);
                assert_eq!(
                    sqlx::query_scalar::<_, i64>(REJECTED)
                        .fetch_one(tx.conn())
                        .await?,
                    1
                );
            }
            tx.commit().await?;
            let key = reply(&hr, case.as_ref().unwrap(), phase == 1, &send).await?;
            let mut denied = hr.clone();
            denied.read_sensitive = false;
            restricted(&denied, &key, &PgClaims(&router, claims.1, &denied)).await?;
            denied.read_sensitive = true;
            denied.visible_direction_ids = PrefixedUlid::generate("dir")?.to_string();
            restricted(&denied, &key, &PgClaims(&router, claims.1, &denied)).await?;
            race(&claims, &hr, &key, &operator).await?;
            pending = Some(key);
        }
        drop((bus, reads, router));
        pool.close().await;
    }
    db.close().await;
    Ok(())
}
