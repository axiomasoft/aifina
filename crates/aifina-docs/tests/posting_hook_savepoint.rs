//! Dual-DB (SQLite 3.54+ STRICT & PG 19 FORCE RLS) verification of `422 WASM_FLOAT_FORBIDDEN`,
//! 6-phase posting savepoints, quarantine backlog, and UI L1 Kill-Switch.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU8, Ordering},
};
use std::time::Instant;

use aifina_core::{
    CurrencyCode, DocumentId, ExtensionId, Money, OrgId, PrefixedUlid, ProblemDetails, TenantId,
    WireMoney,
};
use aifina_docs::posting_pipeline::{
    PostingHookRegistration, PostingPipelineInput, PostingSavepointTx, QuarantineStatus,
    SixPhasePostingPipeline,
};
use aifina_docs::posting_sandbox::PostingSandbox;
use aifina_ports::{BoxFuture, SqlParam};
use aifina_schema_gen::entity_envelope;
use aifina_studio::hooks::lifecycle_runner::{Hook, PostingLine};
use aifina_studio::ui_plugin_l1::{
    ContributionRegistry, FALLBACK_EXTRA_ATTRIBUTES_SLOT, FORBIDDEN_THIRD_PARTY_SLOT,
    KILL_SWITCH_HARD_REVOKED, ModuleEpochStatus, PlgModuleEpoch, PluginTrustTier,
    UiPluginContributionV1,
};
use aifina_testkit::{TestPg19, posting_guest};
use aifina_wasm_host::{DeploymentProfile, WASM_FLOAT_FORBIDDEN_CODE, WasmHostRuntime};
use rusqlite::{Connection, Transaction, TransactionBehavior, params, types::Value as SqlVal};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool, Postgres};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
type PRes<T> = Result<T, ProblemDetails>;
static PG19: OnceLock<Result<TestPg19, String>> = OnceLock::new();

fn inp<'a>(
    tenant_id: &'a TenantId,
    org_id: &'a OrgId,
    document_id: &'a DocumentId,
    base_lines: &'a [PostingLine],
    now_ms: i64,
) -> PostingPipelineInput<'a> {
    let total = WireMoney::new(43, CurrencyCode::USD);
    PostingPipelineInput {
        tenant_id,
        org_id,
        document_id,
        total,
        base_lines,
        now_ms,
    }
}
fn db_err(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.error", e.to_string()).with_status(500)
}
fn reg<'a>(p: i32, id: u64, c: bool, sb: &'a PostingSandbox<'a>) -> PostingHookRegistration<'a> {
    let hook = Hook {
        priority: p,
        extension_id: ExtensionId::from_parts(1, 0, id),
    };
    PostingHookRegistration {
        hook,
        accounting_critical: c,
        sandbox: sb,
        kill_state: Arc::new(AtomicU8::new(0)),
    }
}
fn sq_vals(p: &[SqlParam]) -> Vec<SqlVal> {
    p.iter()
        .map(|x| match x {
            SqlParam::Text(s) | SqlParam::Json(s) => SqlVal::Text(s.clone()),
            SqlParam::Int(i) => SqlVal::Integer(*i),
            _ => SqlVal::Null,
        })
        .collect()
}

struct SqliteTx<'a>(&'a Transaction<'a>);
impl PostingSavepointTx for SqliteTx<'_> {
    const IS_POSTGRES: bool = false;
    const STAGE_LINE_SQL: &'static str = "INSERT INTO t_lines VALUES (?1,?2,?3,?4,?5)";
    const SEAL_DOC_SQL: &'static str = "INSERT INTO t_seals VALUES (?1,?2)";
    fn exec<'a>(&'a mut self, sql: &'a str, p: Vec<SqlParam>) -> BoxFuture<'a, PRes<()>> {
        let r = if p.is_empty() {
            self.0.execute_batch(sql)
        } else {
            self.0
                .execute(sql, rusqlite::params_from_iter(sq_vals(&p)))
                .map(|_| ())
        };
        Box::pin(std::future::ready(r.map_err(db_err)))
    }
    fn query_i64<'a>(&'a mut self, sql: &'a str, p: Vec<SqlParam>) -> BoxFuture<'a, PRes<i64>> {
        let ps = rusqlite::params_from_iter(sq_vals(&p));
        Box::pin(std::future::ready(
            self.0.query_row(sql, ps, |r| r.get(0)).map_err(db_err),
        ))
    }
}

macro_rules! pg_bind {
    ($q:expr, $ps:expr) => {{
        let mut q = $q;
        for v in $ps {
            q = match v {
                SqlParam::Text(s) | SqlParam::Json(s) => q.bind(s),
                SqlParam::Int(i) => q.bind(i),
                _ => q.bind(Option::<String>::None),
            };
        }
        q
    }};
}

struct PgTx<'a>(&'a mut sqlx::Transaction<'static, Postgres>);
impl PostingSavepointTx for PgTx<'_> {
    const IS_POSTGRES: bool = true;
    const STAGE_LINE_SQL: &'static str = "INSERT INTO public.t_pg_lines VALUES ($1,$2,$3,$4,$5)";
    const SEAL_DOC_SQL: &'static str = "INSERT INTO public.t_pg_seals VALUES ($1,$2)";
    fn exec<'a>(&'a mut self, sql: &'a str, p: Vec<SqlParam>) -> BoxFuture<'a, PRes<()>> {
        let s = AssertSqlSafe(sql.to_owned());
        Box::pin(async move {
            let r = if p.is_empty() {
                sqlx::raw_sql(s).execute(&mut **self.0).await
            } else {
                pg_bind!(sqlx::query(s), p).execute(&mut **self.0).await
            };
            r.map(|_| ()).map_err(db_err)
        })
    }
    fn query_i64<'a>(&'a mut self, sql: &'a str, p: Vec<SqlParam>) -> BoxFuture<'a, PRes<i64>> {
        let s = AssertSqlSafe(sql.to_owned());
        Box::pin(async move {
            pg_bind!(sqlx::query_scalar::<_, i64>(s), p)
                .fetch_one(&mut **self.0)
                .await
                .map_err(db_err)
        })
    }
}

async fn pg_tx(
    app: &PgPool,
    t: &TenantId,
    o: &OrgId,
    d: &str,
    s: &str,
) -> Res<sqlx::Transaction<'static, Postgres>> {
    let mut tx = app.begin().await?;
    let q = "SELECT set_config('axioma.tenant_id',$1,true),set_config('axioma.org_id',$2,true),set_config('axioma.actor_id','act_01J00000000000000000000001',true),set_config('axioma.active_persona','owner',true),set_config('axioma.visible_direction_ids',$3,true),set_config('axioma.read_sensitive',$4,true),set_config('axioma.sandbox','false',true)";
    sqlx::query(q)
        .bind(t.as_str())
        .bind(o.as_str())
        .bind(d)
        .bind(s)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

#[tokio::test]
async fn dual_db_six_phase_posting_savepoints_float_guard_and_force_rls() -> Res {
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    let w: &[u8] = &[
        0, 97, 115, 109, 1, 0, 0, 0, 1, 4, 1, 96, 0, 0, 3, 2, 1, 0, 10, 8, 1, 6, 0, 66, 1, 191, 26,
        11,
    ];
    let fe = PostingSandbox::prepare_checked(&rt, w, "{}".into())
        .err()
        .ok_or("f")?;
    assert_eq!(
        (fe.status, fe.code.as_str()),
        (422, WASM_FLOAT_FORBIDDEN_CODE)
    );

    let ok_g =
        PostingSandbox::prepare_checked(&rt, &posting_guest::guest(43, "USD")?, "{}".into())?;
    let fail_g =
        PostingSandbox::prepare_checked(&rt, &posting_guest::guest(99, "USD")?, "{}".into())?;
    let c = CurrencyCode::USD;
    let mk_l = |n, d, r| -> Res<PostingLine> {
        let lid = PrefixedUlid::from_parts("jln", 1, 0, n)?;
        let aid = PrefixedUlid::from_parts("acc", 1, 0, n)?;
        Ok(PostingLine {
            line_id: lid,
            account_id: aid,
            debit: Money::new(d, c)?,
            credit: Money::new(r, c)?,
        })
    };
    let base = vec![mk_l(1, 43, 0)?, mk_l(2, 0, 43)?];

    // SQLite 3.54+ STRICT: critical rollback, non-critical quarantine, 3-trap escalation, replay.
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch(&entity_envelope::compile_extension_isolation_ddl(false)?)?;
    conn.execute_batch("CREATE TABLE t_lines (id TEXT PRIMARY KEY, acc TEXT NOT NULL, dr INTEGER NOT NULL, cr INTEGER NOT NULL, ccy TEXT NOT NULL) STRICT; CREATE TABLE t_seals (id TEXT PRIMARY KEY, n INTEGER NOT NULL) STRICT;")?;
    let (ta, tb) = (TenantId::generate(), TenantId::generate());
    let (oa, ob) = (OrgId::generate(), OrgId::generate());

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let d1 = DocumentId::generate();
    let i1 = inp(&ta, &oa, &d1, &base, 1_700_000_001_000);
    let h1 = [reg(1, 10, false, &ok_g), reg(2, 20, true, &fail_g)];
    let e = SixPhasePostingPipeline::execute(&mut SqliteTx(&tx), &i1, &h1)
        .await
        .err()
        .ok_or("c")?;
    assert_eq!((e.status, e.code.as_str()), (422, "posting-error"));
    tx.rollback()?;
    let q0 = "SELECT (SELECT COUNT(*) FROM t_lines)+(SELECT COUNT(*) FROM t_seals)+(SELECT COUNT(*) FROM ext_quarantine_backlog)";
    assert_eq!(conn.query_row(q0, [], |r| r.get::<_, i64>(0))?, 0);

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let doc_ok = DocumentId::generate();
    let i2 = inp(&ta, &oa, &doc_ok, &base, 1_700_000_002_000);
    let h2 = [reg(1, 10, false, &fail_g), reg(2, 20, true, &ok_g)];
    let out = SixPhasePostingPipeline::execute(&mut SqliteTx(&tx), &i2, &h2).await?;
    tx.commit()?;
    assert_eq!(
        (out.http_status, out.completed_phases[0]),
        (200, "PRE_ENRICH")
    );
    assert_eq!(out.quarantine_entries[0].1, QuarantineStatus::Pending);
    assert!(
        out.savepoint_trace
            .iter()
            .any(|s| s == "ROLLBACK TO SAVEPOINT hook_1")
    );
    assert!(
        out.savepoint_trace
            .iter()
            .any(|s| s == "RELEASE SAVEPOINT hook_2")
    );
    let sums: (i64, i64, i64) =
        conn.query_row("SELECT SUM(dr),SUM(cr),COUNT(*) FROM t_lines", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    assert_eq!(sums, (60, 60, 4));

    for step in 2_i64..=3 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let doc = DocumentId::generate();
        let i3 = inp(&ta, &oa, &doc, &[], 1_700_000_002_000 + step * 1_000);
        let h3 = [reg(1, 10, false, &fail_g)];
        let o = SixPhasePostingPipeline::execute(&mut SqliteTx(&tx), &i3, &h3).await?;
        tx.commit()?;
        let exp = if step == 3 {
            QuarantineStatus::Quarantined
        } else {
            QuarantineStatus::Pending
        };
        assert_eq!(o.quarantine_entries[0].1, exp);
    }
    let up = "UPDATE ext_quarantine_backlog SET status='REPLAYED',row_version=row_version+1 WHERE tenant_id=?1 AND document_id=?2";
    assert_eq!(conn.execute(up, params![ta.as_str(), doc_ok.as_str()])?, 1);

    // PG 19 Docker: InitPlan FORCE RLS + 6-phase per-hook savepoints + cross-tenant isolation.
    let pg = PG19
        .get_or_init(|| TestPg19::start("posting_savepoint", "aifina", "aifina_test"))
        .as_ref()
        .map_err(Clone::clone)?;
    let admin = PgPool::connect(&pg.dsn("aifina", "postgres", "aifina_test")).await?;
    let boot = "CREATE SCHEMA IF NOT EXISTS axioma; DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='aifina_owner') THEN CREATE ROLE aifina_owner NOLOGIN; END IF; IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='axioma_app') THEN CREATE ROLE axioma_app LOGIN PASSWORD 'app_pass' NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS; END IF; IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='axioma_ledger_guard') THEN CREATE ROLE axioma_ledger_guard NOLOGIN NOBYPASSRLS; END IF; IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='aifina_runtime') THEN CREATE ROLE aifina_runtime NOLOGIN; END IF; IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='aifina_worker') THEN CREATE ROLE aifina_worker NOLOGIN; END IF; END $$; GRANT USAGE ON SCHEMA axioma, public TO axioma_app, axioma_ledger_guard; CREATE TABLE IF NOT EXISTS public.t_pg_lines (id TEXT PRIMARY KEY, acc TEXT NOT NULL, dr BIGINT NOT NULL, cr BIGINT NOT NULL, ccy TEXT NOT NULL); CREATE TABLE IF NOT EXISTS public.t_pg_seals (id TEXT PRIMARY KEY, n BIGINT NOT NULL); GRANT SELECT, INSERT, UPDATE, DELETE ON public.t_pg_lines, public.t_pg_seals TO axioma_app;";
    sqlx::raw_sql(boot).execute(&admin).await?;
    let m2 = include_str!(
        "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
    );
    sqlx::raw_sql(m2).execute(&admin).await?;
    let ddl = entity_envelope::compile_extension_isolation_ddl(true)?;
    sqlx::raw_sql(AssertSqlSafe(ddl)).execute(&admin).await?;
    for tbl in ["axioma_ref_tombstone", "ext_quarantine_backlog"] {
        let q = "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE relname=$1";
        let f: (bool, bool) = sqlx::query_as(q).bind(tbl).fetch_one(&admin).await?;
        assert_eq!(f, (true, true));
    }
    let app = PgPool::connect(&pg.dsn("aifina", "axioma_app", "app_pass")).await?;
    let ins = "INSERT INTO public.axioma_ref_tombstone (tenant_id,ref_id,entity_type,display_code,display_name,archived_at,is_sensitive,direction_scope) VALUES ($1,$2,'ent_project','P1',$3,1700000000000,$4,$5)";
    for (k, name, sens, dir) in [
        (1, "A-Pub", false, "dir_A"),
        (2, "A-Sec", true, "dir_A"),
        (3, "B-Pub", false, "dir_B"),
    ] {
        let (t, o) = if k < 3 { (&ta, &oa) } else { (&tb, &ob) };
        let mut tx = pg_tx(&app, t, o, "*", "true").await?;
        sqlx::query(ins)
            .bind(t.as_str())
            .bind(format!("prj_01J0000000000000000000000{k}"))
            .bind(name)
            .bind(sens)
            .bind(dir)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    let mut tx_a = pg_tx(&app, &ta, &oa, "dir_A", "false").await?;
    let vis: Vec<String> =
        sqlx::query_scalar("SELECT display_name FROM public.axioma_ref_tombstone ORDER BY ref_id")
            .fetch_all(&mut *tx_a)
            .await?;
    assert_eq!(vis, vec!["A-Pub"]);
    let bad = "INSERT INTO public.axioma_ref_tombstone (tenant_id,ref_id,entity_type,display_code,display_name,archived_at) VALUES ($1,'prj_01J00000000000000000000099','ent_project','X','Cross',1700000000000)";
    let err = sqlx::query(bad)
        .bind(tb.as_str())
        .execute(&mut *tx_a)
        .await
        .err()
        .ok_or("RLS")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("42501")
    );
    tx_a.rollback().await?;

    let mut tx_p = pg_tx(&app, &ta, &oa, "*", "true").await?;
    let dp = DocumentId::generate();
    let ip = inp(&ta, &oa, &dp, &base, 1_700_000_010_000);
    let hp = [reg(1, 31, false, &fail_g), reg(2, 32, true, &ok_g)];
    let out = SixPhasePostingPipeline::execute(&mut PgTx(&mut tx_p), &ip, &hp).await?;
    tx_p.commit().await?;
    assert_eq!((out.http_status, out.quarantine_entries.len()), (200, 1));
    let mut tx_b = pg_tx(&app, &tb, &ob, "*", "true").await?;
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.ext_quarantine_backlog")
        .fetch_one(&mut *tx_b)
        .await?;
    assert_eq!(cnt, 0);
    tx_b.rollback().await?;
    Ok(())
}

#[test]
fn ui_plugin_l1_forbids_sidebar_for_third_party_and_kill_switch_under_50ms() -> Res {
    let reg = ContributionRegistry::default();
    let ok = json!({"component":"AfSection","id":"sec","children":[{"component":"AfCard","id":"c","children":[]}]});
    let mk = |id, trust_tier, slot: &str, ui_schema_v2| UiPluginContributionV1 {
        extension_ulid: ExtensionId::from_parts(1, 0, id),
        extension_slug: format!("pubhub.acme.e{id}"),
        module_id: format!("mod.acme.e{id}"),
        trust_tier,
        target_slot: slot.into(),
        priority: 5,
        ui_schema_v2,
    };
    let bad = json!({"component":"AfSection","id":"s1","tenant_id":"forged"});
    let tab = "doc.sales_invoice.tabs";
    let deny = [
        (
            71,
            PluginTrustTier::Community,
            FORBIDDEN_THIRD_PARTY_SLOT,
            ok.clone(),
            "aifina.ui_plugin.slot_forbidden",
        ),
        (
            72,
            PluginTrustTier::Verified,
            tab,
            bad,
            "aifina.ui_plugin.forbidden_boundary_key",
        ),
    ];
    for (id, t, s, v, code) in deny {
        let e = reg.register(mk(id, t, s, v)).err().ok_or(code)?;
        assert_eq!((e.status, e.code.as_str()), (403, code));
    }
    let allow = [
        (73, PluginTrustTier::Verified, tab, ok.clone(), tab),
        (
            74,
            PluginTrustTier::Community,
            "doc.removed.extra",
            ok,
            FALLBACK_EXTRA_ATTRIBUTES_SLOT,
        ),
    ];
    for (id, t, s, v, want) in allow {
        assert_eq!(reg.register(mk(id, t, s, v))?, want);
    }
    let flag = Arc::new(AtomicU8::new(0));
    reg.bind_kill_flag("mod.acme.e73", Arc::clone(&flag));
    let ep = |generation, state| PlgModuleEpoch {
        module_id: "mod.acme.e73".into(),
        generation,
        state,
    };
    reg.apply_module_epoch(ep(1, ModuleEpochStatus::Active));
    let exp = BTreeMap::from([("mod.acme.e73".into(), 1)]);
    assert_eq!(reg.resolve_slot("doc.sales_invoice.tabs", &exp).len(), 1);
    let t0 = Instant::now();
    reg.apply_module_epoch(ep(2, ModuleEpochStatus::SecurityRevoked));
    assert!(reg.resolve_slot("doc.sales_invoice.tabs", &exp).is_empty());
    assert_eq!(flag.load(Ordering::Acquire), KILL_SWITCH_HARD_REVOKED);
    assert!(t0.elapsed().as_millis() < 50);
    Ok(())
}
