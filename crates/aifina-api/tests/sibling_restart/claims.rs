use super::*;
use aifina_bridges::sibling::Claim;

impl Cluster {
    pub(super) async fn race(
        &self,
        path: &str,
        key: &str,
        body: &Value,
        tokens: [String; 2],
    ) -> Result<[Reply; 2]> {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let [left, right] = tokens;
        let launch = |r: &Replica, token: String| {
            let barrier = barrier.clone();
            let r = Replica {
                state: r.state.clone(),
                app: r.app.clone(),
            };
            let (path, key, body) = (path.to_owned(), key.to_owned(), body.to_owned());
            tokio::spawn(async move {
                barrier.wait().await;
                r.send(&path, &key, &body, &token)
                    .await
                    .map_err(|e| e.to_string())
            })
        };
        let (a, b) = tokio::join!(launch(&self.a, left), launch(&self.b, right));
        Ok([a??, b??])
    }
}
pub(super) fn other(c: &mut Value) {
    c["account_id"] = json!(TEN);
    c["company_id"] = json!(OTHER);
    c["subject_id"] = json!(USER);
    c["target_policy_epoch"] = json!(1);
}
pub(super) async fn race(f: &Cluster) -> Result {
    let signed = launch::sign("old", 7, &launch::claims("replica", NOW))?;
    let mut replies = f
        .race(LIST, "", &Value::Null, [signed.to_owned(), signed])
        .await?;
    replies.sort_by_key(|r| r.status);
    replies[0].check(200, "");
    replies[1].check(401, "axioma.auth.sibling_token_replayed");
    let token = token(|c| {
        other(c);
        c["jti"] = json!("replica");
    })?;
    f.b.send(LIST, "", &Value::Null, &token)
        .await?
        .check(401, "axioma.auth.sibling_token_replayed");
    Ok(())
}
async fn claim(
    f: &Cluster,
    id: &str,
    ms: i64,
) -> Result<std::result::Result<(), aifina_core::ProblemDetails>> {
    let claim = Claim {
        jti: id,
        sibling_policy_epoch: 29,
        correlation_id: &CommandReceiptId::generate(),
    };
    Ok(if let Some(h) = &f.host {
        local::sibling::claim(h, &claim, ms).await
    } else {
        pg::adapters::sibling::claim(f.cp()?, &claim, ms).await
    })
}
pub(super) async fn expiry(f: &Cluster) -> Result {
    let now = NOW * 1000 + 60_000;
    let e = claim(f, "replica", now - 1)
        .await?
        .err()
        .ok_or("admitted an unexpired nonce")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (401, "axioma.auth.sibling_token_replayed")
    );
    claim(f, "replica", now).await??;
    let table = registry(f.host.is_none());
    let mut sql = String::new();
    for i in 0..97 {
        let exp = now - i * 2000;
        sql.push_str(&format!("INSERT INTO {table}(jti,expires_at_utc_ms,sibling_policy_epoch,correlation_id) VALUES('expired-{i}',{exp},'9','cmd_01J00000000000000000000001');"));
    }
    for (i, remaining) in [97, 65, 33, 1, 0].into_iter().enumerate() {
        if i == 0 {
            f.fixture(&sql).await?;
        } else {
            claim(f, &format!("live-{i}"), now).await??;
        }
        let query = format!(
            "SELECT count(*) FILTER(WHERE jti LIKE 'expired-%'),count(*) FILTER(WHERE expires_at_utc_ms>{now} AND sibling_policy_epoch='29') FROM {table}"
        );
        let counts: (i64, i64) = if let Some(h) = &f.host {
            let tx = h.begin_immediate_write().await?;
            tx.conn()?.query_row(&query, [], |r| r.try_into())?
        } else {
            sqlx::query_as(AssertSqlSafe(query))
                .fetch_one(f.cp()?)
                .await?
        };
        assert_eq!(counts, (remaining, i64::try_from(i)? + 1));
    }
    Ok(())
}

pub(super) async fn outage(f: &Cluster) -> Result {
    let check = "SELECT CAST(count(*) AS TEXT) FROM cmd_receipt";
    let before = f.rows(check).await?;
    if let Some(h) = &f.host {
        h.suspend_or_shutdown(true).await?;
    } else {
        // Release the long-lived LISTEN session before draining the CP pool.
        f.stop.cancel();
        f.cp()?.close().await;
    }
    f.a.call(LIST, "unavailable-store", &invoices::form()?)
        .await?
        .check(503, "axioma.infra.upstream_unavailable");
    if let Some(h) = &f.host {
        let restarted = Cluster::start(Some(h.db_path())).await?;
        assert_eq!(restarted.rows(check).await?, before);
        restarted.close().await?;
    } else {
        assert_eq!(f.rows(check).await?, before);
    }
    Ok(())
}

const REVISIONS: [&str; 4] = ["fresh", "69f2f477", "5aec88ce", "a558ca8e"];
fn predecessor(dir: &Path, rev: &str, pg: bool) -> Result<String> {
    if rev == "fresh" {
        return Ok(if pg {
            pg::PG19_SDK_BASELINE_TABLES_RLS_SQL
        } else {
            BASE
        }
        .into());
    }
    let path = if pg {
        "pg/0003_sdk_baseline_tables_paired_force_rls.sql"
    } else {
        "sqlite/0003_sdk_baseline_tables_strict.sql"
    };
    let file = dir.join(format!("{rev}-{pg}.sql"));
    let result = Command::new("git")
        .args(["show", &format!("{rev}:migrations/{path}")])
        .stdout(std::fs::File::create(&file)?)
        .status()?;
    assert!(result.success(), "{rev} {path}");
    Ok(std::fs::read_to_string(file)?)
}
const RUN: &str = "run_01J00000000000000000000001";
const PLAN: &str = r#"{"amount":{"currency":"RUB","minor":"14884"},"version":1}"#;
fn history(rev: &str, pg: bool) -> Result<String> {
    let mut sql=seed()?+&format!("INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
 VALUES('pty_01J00000000000000000000001','{ORG}',1,'legal_entity','Buyer','buyer','{{}}',TRUE,FALSE,'/');
 INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active)
 VALUES('cnt_01J00000000000000000000001','{ORG}',1,'pty_01J00000000000000000000001','418','2026-03-10','USD',TRUE);
 INSERT INTO agt_session(org_id,id,actor_id,created_at_ms) VALUES('{ORG}','ses_01J00000000000000000000001','{USER}',1);
 INSERT INTO agt_run(org_id,id,session_id,started_at_ms,disclosed_tools_count) VALUES('{ORG}','{RUN}','ses_01J00000000000000000000001',1,0);
 INSERT INTO agt_scenario_runs(org_id,id,run_id,scenario_code,plan_jcs,total_steps,completed_steps,status)
 VALUES('{ORG}','{RUN}','{RUN}','closing','{PLAN}',2,1,'running');");
    if has_registry(rev) {
        let table = registry(pg);
        // The global registry is generated separately from the baseline. Use the
        // installed revision's column name without embedding a producer profile.
        let old = Command::new("git")
            .args([
                "grep",
                "-h",
                "-F",
                r#"_policy_epoch", LogicalType::CanonicalText"#,
                rev,
                "--",
                ":(top,glob)**/aifina-schema-gen/src/*.rs",
            ])
            .output()?;
        assert!(old.status.success(), "{rev}");
        let source = String::from_utf8(old.stdout)?;
        assert_eq!(source.lines().count(), 1);
        let epoch = source.split('"').nth(1).ok_or("legacy epoch column")?;
        assert!(
            epoch.ends_with("_policy_epoch")
                && epoch.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        );
        sql += &aifina_schema_gen::sibling_replay::replay_schema(pg)?
            .replace("sibling_policy_epoch", epoch);
        sql += &format!(
            "INSERT INTO {table}(jti,{epoch},correlation_id,expires_at_utc_ms) VALUES('retained','19','cmd_01J00000000000000000000001',1800000060000);"
        );
    }
    Ok(sql)
}
fn has_registry(rev: &str) -> bool {
    matches!(rev, "5aec88ce" | "a558ca8e")
}
fn registry(pg: bool) -> &'static str {
    if pg {
        "aifina_cp.auth_jti_seen"
    } else {
        "auth_jti_seen"
    }
}
fn snapshot() -> String {
    format!("SELECT s.plan_jcs||':'||s.completed_steps||':'||s.status||':'||d.id||':'||l.external_id||':'||c.contract_number FROM agt_scenario_runs s
 JOIN doc_header d ON d.org_id=s.org_id JOIN ext_identity_link l ON l.org_id=d.org_id AND l.entity_kind='deal'
 JOIN cat_contract c ON c.org_id=l.org_id AND c.party_id='pty_01J00000000000000000000001'
 WHERE s.org_id='{ORG}' AND s.id='{RUN}'")
}
const FK: [&str; 6] = [
    "agt_idempotency_records:agt_scenario_runs:org_id:org_id",
    "agt_idempotency_records:agt_scenario_runs:scenario_run_id:id",
    "agt_idempotency_records:cmd_receipt:org_id:org_id",
    "agt_idempotency_records:cmd_receipt:receipt_id:id",
    "agt_scenario_runs:agt_run:org_id:org_id",
    "agt_scenario_runs:agt_run:run_id:id",
];
fn expect_snapshot() -> String {
    format!("{PLAN}:1:running:doc_00000000000000000000000005:{DEAL}:418")
}
fn sqlite_catalog(db: &rusqlite::Connection) -> Result<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    let mut fk = Vec::new();
    for child in ["agt_idempotency_records", "agt_scenario_runs"] {
        let mut stmt=db.prepare(&format!("SELECT \"table\"||':'||\"from\"||':'||\"to\" FROM pragma_foreign_key_list('{child}') ORDER BY \"table\",seq"))?;
        for r in stmt.query_map([], |r| r.get::<_, String>(0))? {
            fk.push(format!("{child}:{}", r?));
        }
    }
    assert_eq!(fk, FK);
    assert_eq!(
        db.query_row(
            "SELECT name FROM pragma_table_info('auth_jti_seen') WHERE pk=1",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "jti"
    );
    assert_eq!(
        db.query_row(
            "SELECT name FROM pragma_index_info('auth_jti_seen_expiry')",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "expires_at_utc_ms"
    );
    let mut stmt=db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name IN ('agt_idempotency_records','agt_scenario_runs','auth_jti_seen') AND type IN ('trigger','index') AND sql IS NOT NULL ORDER BY name")?;
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert!(rows.iter().any(|s| s.contains("ERR_WORM_IMMUTABLE")));
    Ok(rows)
}

#[tokio::test]
async fn encrypted_upgrades() -> Result {
    let dir = tempfile::tempdir()?;
    let mut fresh = None;
    for rev in REVISIONS {
        let path = dir.path().join(rev);
        bootstrap(&path, &predecessor(dir.path(), rev, false)?)?;
        let h = open(&path, 7)?;
        let tx = h.begin_immediate_write().await?;
        let db = tx.conn()?;

        db.execute_batch(&history(rev, false)?)?;
        assert_eq!(
            db.query_row(&snapshot(), [], |r| r.get::<_, String>(0))?,
            expect_snapshot(),
            "{rev}"
        );
        tx.commit()?;
        for _ in 0..2 {
            let tx = h.begin_immediate_write().await?;
            local::apply_data_plane_migrations(tx.conn()?)?;
            tx.commit()?;
        }
        h.suspend_or_shutdown(true).await?;
        drop(h);
        let reopened = open(&path, 7)?;
        let tx = reopened.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(
            db.query_row(&snapshot(), [], |r| r.get::<_, String>(0))?,
            expect_snapshot(),
            "{rev}"
        );
        let catalog = sqlite_catalog(db)?;
        if let Some(expected) = &fresh {
            assert_eq!(&catalog, expected, "{rev}");
        } else {
            fresh = Some(catalog);
        }
        if has_registry(rev) {
            assert_eq!(db.query_row("SELECT sibling_policy_epoch||':'||expires_at_utc_ms FROM auth_jti_seen WHERE jti='retained'",[],|r|r.get::<_,String>(0))?,"19:1800000060000");
        }
    }
    Ok(())
}

async fn pg_catalog(admin: &PgPool) -> Result<Vec<String>> {
    let forced:i64=sqlx::query_scalar("SELECT count(*) FROM pg_class WHERE oid IN ('tax_filing_unit'::regclass,'tax_period_lock'::regclass,'tax_regime'::regclass) AND relrowsecurity AND relforcerowsecurity").fetch_one(admin).await?;
    assert_eq!(forced, 3);
    let fk:Vec<String>=sqlx::query_scalar("SELECT c.relname||':'||p.relname||':'||a.attname||':'||b.attname
 FROM pg_constraint k JOIN pg_class c ON c.oid=k.conrelid JOIN pg_class p ON p.oid=k.confrelid
 CROSS JOIN LATERAL unnest(k.conkey,k.confkey) WITH ORDINALITY AS f(child,parent,n)
 JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=f.child
 JOIN pg_attribute b ON b.attrelid=p.oid AND b.attnum=f.parent
 WHERE c.relname IN ('agt_idempotency_records','agt_scenario_runs') AND k.contype='f' ORDER BY c.relname,p.relname,f.n").fetch_all(admin).await?;
    assert_eq!(fk, FK);
    let rows:Vec<String>=sqlx::query_scalar("SELECT indexdef FROM pg_indexes WHERE tablename IN ('agt_scenario_runs','agt_idempotency_records','auth_jti_seen')
 UNION ALL SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE NOT tgisinternal AND tgrelid IN ('agt_scenario_runs'::regclass,'agt_idempotency_records'::regclass) ORDER BY 1").fetch_all(admin).await?;
    for marker in [
        "auth_jti_seen_pkey ON aifina_cp.auth_jti_seen USING btree (jti)",
        "auth_jti_seen_expiry ON aifina_cp.auth_jti_seen USING btree (expires_at_utc_ms)",
        "fn_worm_append_only_guard",
        "agt_step_receipt_uq",
        "agt_step_key_uq",
    ] {
        assert!(
            rows.iter().any(|s| s.contains(marker)),
            "{marker}: {rows:?}"
        );
    }
    Ok(rows)
}
#[tokio::test]
async fn postgres_upgrades() -> Result {
    let dir = tempfile::tempdir()?;
    let mut fresh = None;
    for rev in REVISIONS {
        let ddl = predecessor(dir.path(), rev, true)?;
        // Predecessor views must belong to the same deployment role that replaces them.
        let baseline = format!("SET ROLE aifina_migrator;\n{ddl}\nRESET ROLE;");
        let (db, admin) = TestDatabase::with_baseline(rev, false, &baseline).await?;
        sqlx::raw_sql(pg::CONTROL_PLANE_DDL_SQL)
            .execute(&admin)
            .await?;
        sqlx::raw_sql(AssertSqlSafe(history(rev, true)?))
            .execute(&admin)
            .await?;
        let snapshot = async || -> Result<String> {
            Ok(sqlx::query_scalar(AssertSqlSafe(snapshot()))
                .fetch_one(&admin)
                .await?)
        };
        assert_eq!(snapshot().await?, expect_snapshot(), "{rev}");
        // Bootstrap the cluster-level permission required by the data-plane lineage DDL.
        sqlx::query("GRANT SET ON PARAMETER session_replication_role TO aifina_migrator")
            .execute(&admin)
            .await?;
        let migrator = PgPool::connect(&db.dsn("aifina_migrator", "aifina_mig_pw")).await?;
        for _ in 0..2 {
            pg::apply_control_plane_migrations(&admin).await?;
            pg::apply_data_plane_p23_migrations(&migrator).await?;
        }
        let catalog = pg_catalog(&admin).await?;
        if let Some(expected) = &fresh {
            assert_eq!(&catalog, expected, "{rev}");
        } else {
            fresh = Some(catalog);
        }
        assert_eq!(snapshot().await?, expect_snapshot(), "{rev}");
        let cp = PgPool::connect(&db.dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
        pg::adapters::sibling::check_registry(&cp).await?;
        if has_registry(rev) {
            let value:String=sqlx::query_scalar("SELECT sibling_policy_epoch||':'||expires_at_utc_ms FROM aifina_cp.auth_jti_seen WHERE jti='retained'").fetch_one(&cp).await?;
            assert_eq!(value, "19:1800000060000");
        }
        cp.close().await;
        migrator.close().await;
        admin.close().await;
    }
    Ok(())
}

pub(super) async fn isolation(f: &Cluster) -> Result {
    if let Some(h) = &f.host {
        let tx = h.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM agt_scenario_runs WHERE org_id=?1",
                [OTHER],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        let mut foreign = ctx()?;
        foreign.tenant_id = aifina_core::TenantId::parse(FOREIGN_TENANT)?;
        let error = local::scenario::sibling::read(
            db,
            &foreign,
            local::scenario::sibling::SETTLEMENT,
            &aifina_core::canonicalize_jcs_string(&json!({"dealUuid":DEAL}))?,
            NOW * 1000,
        )
        .err()
        .ok_or("foreign tenant read succeeded")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
        return Ok(());
    }
    let pool = f.router()?.rw_pool_for_pod("sibling").ok_or("pool")?;
    let mut tx = pg::begin_read_tx(
        &pool,
        &TenantPrologueCtx::from_verified_tenant_ctx(&ctx()?, 1, false)?,
    )
    .await?;
    let member:bool=sqlx::query_scalar("SELECT current_user='aifina_runtime' AND pg_has_role(current_user,'axioma_app','member') AND NOT rolbypassrls FROM pg_roles WHERE rolname=current_user").fetch_one(tx.conn()).await?;
    assert!(member);
    let tables:Vec<String>=sqlx::query_scalar("SELECT c.relname::text FROM pg_class c JOIN pg_policies p ON c.relname=p.tablename
 WHERE p.schemaname='public' AND c.relrowsecurity AND c.relforcerowsecurity AND p.roles=ARRAY['axioma_app']::name[]
 AND c.relname IN ('agt_scenario_runs','agt_idempotency_records','doc_draft_entry','ext_identity_link')
 GROUP BY c.relname HAVING bool_or(p.permissive='RESTRICTIVE' AND p.cmd='ALL') AND bool_or(p.permissive='PERMISSIVE' AND p.cmd='SELECT') AND bool_or(p.permissive='PERMISSIVE' AND p.cmd='INSERT') ORDER BY 1").fetch_all(tx.conn()).await?;
    assert_eq!(
        tables,
        [
            "agt_idempotency_records",
            "agt_scenario_runs",
            "doc_draft_entry",
            "ext_identity_link"
        ]
    );
    tx.commit().await?;
    for foreign in [false, true] {
        let mut c = ctx()?;
        c.org_id = aifina_core::OrgId::parse(OTHER)?;
        if foreign {
            c.tenant_id = aifina_core::TenantId::parse(FOREIGN_TENANT)?;
            c.org_id = aifina_core::OrgId::parse(FOREIGN_ORG)?;
        }
        let mut tx = pg::TenantTx::begin(
            &pool,
            pg::TenantTxPrologue::write(TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?),
        )
        .await?;
        let rows:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM agt_scenario_runs)+(SELECT count(*) FROM agt_idempotency_records)+(SELECT count(*) FROM doc_draft_entry)+(SELECT count(*) FROM doc_primary_header)").fetch_one(tx.conn()).await?;
        assert_eq!(rows, 0);
        let err=sqlx::query("INSERT INTO agt_scenario_runs(org_id,id,run_id,scenario_code,plan_jcs,total_steps,completed_steps,status) VALUES($1,$2,$2,'test','{}',1,0,'running')").bind(ORG).bind(RUN).execute(tx.conn()).await.err().ok_or("cross-organization insert succeeded")?;
        assert_eq!(
            err.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501")
        );
    }
    Ok(())
}
