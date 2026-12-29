//! Dual-DB (SQLite 3.54+ STRICT & PG 19 FORCE RLS) production verification of
//! `422 WASM_FLOAT_FORBIDDEN`, 6-phase posting savepoints, quarantine backlog, and UI L1 Kill-Switch.
#![forbid(unsafe_code)]
use aifina_core::*;
use aifina_docs::posting_sandbox::PostingSandbox;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{adapters::metadata::apply_metadata_migration as pg_mig, *};
use aifina_store_sqlite::adapters::metadata::{apply_metadata_migration as sq_mig, dispatch};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_studio::ui_plugin_l1::*;
use aifina_testkit::{TestPg19, journal_fixture::*, posting_guest as pg_w};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, atomic::AtomicU8, atomic::Ordering};
use std::time::Instant;
use wasm_encoder::{Instruction::*, MemArg};
use zeroize::Zeroizing;
type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
type S = SqliteLifecycleHost;
type C = TenantCtx;
type D = DocumentId;
type P = ProblemDetails;
static PG19: OnceLock<Result<TestPg19, String>> = OnceLock::new();
const SQ_ST: &str = "SELECT (SELECT status FROM doc_header WHERE id=?1)||','||(SELECT COUNT(*) FROM fin_journal_entry)||','||(SELECT COUNT(*) FROM fin_journal_line)||','||(SELECT COUNT(*) FROM fin_entry_seal)||','||(SELECT COUNT(*) FROM ext_quarantine_backlog)";
const PG_ST: &str = "SELECT (SELECT status FROM public.doc_header WHERE id=$1)||','||(SELECT COUNT(*) FROM public.fin_journal_entry)||','||(SELECT COUNT(*) FROM public.fin_journal_line)||','||(SELECT COUNT(*) FROM public.fin_entry_seal)||','||(SELECT COUNT(*) FROM public.ext_quarantine_backlog)";
const T_HDR: &str = "INSERT INTO public.axioma_ref_tombstone (tenant_id,ref_id,entity_type,display_code,display_name,archived_at,is_sensitive,direction_scope) VALUES";
const SQ_ALL: &str = "SELECT (SELECT status FROM doc_header WHERE id=?1)||','||(SELECT COUNT(*) FROM fin_journal_entry)||','||(SELECT COUNT(*) FROM fin_journal_line)||','||(SELECT COUNT(*) FROM fin_entry_seal)||','||(SELECT COUNT(*) FROM ext_quarantine_backlog)||'#'||(SELECT group_concat(x,'|') FROM (SELECT l.side||','||l.account_version_id||','||l.amount_minor||','||l.currency AS x FROM fin_journal_line l JOIN fin_journal_entry e ON e.id=l.entry_id WHERE e.document_id=?1 AND l.book_code='RSBU' ORDER BY l.line_no))||'#'||(SELECT substr(id,1,4)||','||hook_phase||','||error_code||','||error_detail||','||status||','||failure_count FROM ext_quarantine_backlog WHERE document_id=?1)";
const PG_ALL: &str = "SELECT (SELECT status FROM public.doc_header WHERE id=$1)||','||(SELECT COUNT(*) FROM public.fin_journal_entry)||','||(SELECT COUNT(*) FROM public.fin_journal_line)||','||(SELECT COUNT(*) FROM public.fin_entry_seal)||','||(SELECT COUNT(*) FROM public.ext_quarantine_backlog)||'#'||(SELECT string_agg(l.side||','||l.account_version_id||','||l.amount_minor||','||l.currency,'|' ORDER BY l.line_no) FROM public.fin_journal_line l JOIN public.fin_journal_entry e ON e.id=l.entry_id WHERE e.document_id=$1 AND l.book_code='RSBU')||'#'||(SELECT hook_phase||','||error_code||','||error_detail||','||status||','||failure_count FROM public.ext_quarantine_backlog WHERE document_id=$1)";
const SQ_LQ: &str = "SELECT status||','||failure_count FROM ext_quarantine_backlog ORDER BY created_at_ms DESC LIMIT 1";
const SQ_RQ: &str =
    "SELECT status||','||row_version FROM ext_quarantine_backlog WHERE document_id=?1";
const PG_QN: &str = "SELECT CAST(COUNT(*) AS TEXT) FROM public.ext_quarantine_backlog";
const PG_RLS: &str = "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE relname=$1";
const PG_INIT: &str = include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
fn err(e: impl ToString) -> P {
    P::from_code("aifina.storage.error", e.to_string())
}
fn is_err(e: P, st: u16, code: &str) {
    assert_eq!((e.status, e.code.as_str()), (st, code));
}
fn sc(c: &C) -> Res<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?)
}
fn man(w: &[u8], p: i32, c: bool) -> Res<String> {
    let h = hex::encode(w);
    let v = json!({"postingHook":{"priority":p,"componentHex":h,"accountingCritical":c}});
    Ok(canonicalize_jcs_string(&v)?)
}
fn doc_ops(c: &C, d: &D, post: bool) -> Result<Vec<(&'static str, Value)>, P> {
    if post {
        let e = JournalEntryId::generate();
        let (o, a, ei) = (c.org_id.as_str(), c.actor_id.as_str(), e.as_str());
        let mut f = JournalFixture::new(o, a, ei, "2026-03-15", CASH_VERSION, RECEIVABLE_VERSION);
        (f.amount, f.currency, f.statutory, f.document) = (43, "USD", true, Some(d.clone()));
        let j = f.posting().map_err(err)?;
        let v = json!({"docId":d,"expectedDraftRevision":1,"journal":j});
        return Ok(vec![("doc.primary.post", v)]);
    }
    let l = PrefixedUlid::generate("lin").map_err(err)?;
    let c0 = json!({"docId":d,"directionId":"dir_01J00000000000000000000011","currency":"USD","docType":"REGISTER_AND_JOURNAL","economicDate":"2026-03-15"});
    let p0 = json!({"docId":d,"expectedDraftRevision":0,"updatedLines":[],"removedLineIds":[],"addedLines":[{"id":l,"lineNo":1,"quantity":"10000000","amount":{"minor":"43","currency":"USD"},"tax":{"minor":"0","currency":"USD"},"resource":{"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000011","itemVariantId":"sku_01J00000000000000000000011"}}]});
    Ok(vec![
        ("doc.draft.create", c0),
        ("doc.draft.patch_lines", p0),
    ])
}
async fn sq(h: &S, c: &C, k: &str, v: &Value, t: i64) -> Result<(), P> {
    let tx = h.begin_immediate_write().await.map_err(err)?;
    let mut x = c.clone();
    x.correlation_id = CommandReceiptId::generate();
    let (cn, id) = (tx.conn().map_err(err)?, x.correlation_id.as_str());
    dispatch(cn, &x, k, v, id, t, false)?;
    tx.commit().map_err(err)
}
async fn sq_exec(h: &S, c: Option<&C>, sql: &str) -> Res {
    let tx = h.begin_immediate_write().await?;
    if let Some(c) = c {
        aifina_store_sqlite::tenant_isolation::bind_tenant_context(tx.conn()?, c)?;
    }
    tx.conn()?.execute_batch(sql)?;
    Ok(tx.commit()?)
}
async fn sq_doc(h: &S, c: &C, d: &D, t: i64, post: bool) -> Result<(), P> {
    for (k, v) in doc_ops(c, d, post)? {
        sq(h, c, k, &v, t).await?;
    }
    Ok(())
}
async fn sq1(h: &S, c: &C, s: &'static str, a: &str) -> Res<String> {
    let arg = (!a.is_empty()).then(|| a.to_owned());
    let f = move |cn: &rusqlite::Connection, _: &C| match arg {
        Some(v) => cn.query_row(s, [v], |r| r.get(0)).map_err(err),
        None => cn.query_row(s, [], |r| r.get(0)).map_err(err),
    };
    Ok(h.with_tenant_reader(c, err, f).await?)
}
async fn pg(b: &impl CommandBus, c: &C, k: &str, payload: Value) -> Result<(), P> {
    let mut x = c.clone();
    x.correlation_id = CommandReceiptId::generate();
    let idempotency_key = x.correlation_id.to_string();
    let env = CommandEnvelope {
        command_key: k.into(),
        idempotency_key,
        payload,
    };
    b.dispatch(&x, env).await.map(|_| ())
}
async fn pg_doc(b: &impl CommandBus, c: &C, d: &D, post: bool) -> Result<(), P> {
    for (k, v) in doc_ops(c, d, post)? {
        pg(b, c, k, v).await?;
    }
    Ok(())
}
async fn pg_exec(p: &PgPool, c: Option<&C>, sql: String) -> Res {
    if let Some(c) = c {
        let mut tx = begin_write_tx(p, &sc(c)?).await?;
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;
        tx.commit().await?;
    } else {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(p).await?;
    }
    Ok(())
}
async fn pg1(p: &PgPool, c: &C, sql: &'static str, a: &str) -> Res<String> {
    let mut tx = begin_read_tx(p, &sc(c)?).await?;
    let q = sqlx::query_scalar::<_, String>(sql);
    let r = if a.is_empty() {
        q.fetch_one(tx.conn()).await?
    } else {
        q.bind(a).fetch_one(tx.conn()).await?
    };
    tx.commit().await?;
    Ok(r)
}
#[tokio::test]
async fn dual_db_six_phase_posting_savepoints_float_guard_and_force_rls() -> Res {
    let prof = aifina_wasm_host::DeploymentProfile::OfficeDesktop4GiB;
    let rt = aifina_wasm_host::WasmHostRuntime::new(prof, false)?;
    let fw = *b"\0asm\x01\0\0\0\x01\x04\x01`\0\0\x03\x02\x01\0\x0a\x08\x01\x06\0B\x01\xbf\x1a\x0b";
    let fe = PostingSandbox::prepare_checked(&rt, &fw, "{}".into()).err();
    is_err(fe.ok_or("f")?, 422, "WASM_FLOAT_FORBIDDEN");
    let m0 = MemArg {
        offset: 0,
        align: 2,
        memory_index: 0,
    };
    let mut m1 = m0;
    m1.align = 0;
    let (ok_w, bad_b) = (pg_w::guest(43, "USD")?, pg_w::guest(99, "USD")?);
    let bad_o = pg_w::metered_guest(43, "USD", 1, &[I32Const(112), I64Const(16), I64Store(m0)])?;
    let o2 = [I32Const(220), I32Const(0x39), I32Store8(m1)];
    let bad_a = pg_w::metered_guest(43, "USD", 1, &o2)?;
    let hc = || aifina_testkit::human_ctx("chief_accountant");
    let (ca, mut ca2, cb) = (hc(), hc(), hc());
    ca2.tenant_id = ca.tenant_id.clone();
    let (e1, e2) = (ExtensionId::generate(), ExtensionId::generate());
    let u = |id, m| format!("UPDATE ext_plugin SET manifest='{m}' WHERE id='{id}';");
    let (mc1, mc2) = (man(&bad_b, 1, false)?, man(&bad_o, 2, true)?);
    let (mc3, md1) = (man(&bad_a, 2, true)?, man(&bad_o, 1, false)?);
    let (md2, ma1) = (man(&ok_w, 2, true)?, man(&bad_a, 1, false)?);
    let (oa, ta) = (ca.org_id.as_str(), ca.tenant_id.as_str());
    let tb = cb.tenant_id.as_str();
    let ins_p = format!(
        "INSERT INTO ext_plugin VALUES('{e1}',1,'nc','1','1','{mc1}','ACTIVE','third_party_wasm',FALSE),('{e2}',1,'cr','1','1','{mc2}','ACTIVE','third_party_wasm',FALSE);"
    );
    let ins_o = format!(
        "INSERT INTO ext_plugin_org VALUES('{e1}','{oa}',1,'nc',TRUE,NULL,NULL),('{e2}','{oa}',1,'cr',TRUE,NULL,NULL);"
    );
    let (upd_ca, upd_na) = (u(&e2, &mc3), u(&e1, &ma1));
    let upd_p = format!("{}{}", u(&e1, &md1), u(&e2, &md2));
    let rsbu = format!(
        "debit,{CASH_VERSION},43,USD|credit,{RECEIVABLE_VERSION},43,USD|debit,{CASH_VERSION},17,USD|credit,{RECEIVABLE_VERSION},17,USD"
    );
    let open = json!({"date":"2026-03-01"});
    let inv = "aifina.validation.invalid_payload";
    let q_unk = "delta_validate,aifina.validation.invalid_payload,Unknown hook account,PENDING,2";
    let q_bal = "delta_validate,posting-error,posting-error,PENDING,1";
    // 1. SQLite 3.54+ STRICT production host (`SqliteLifecycleHost` + `LocalImmediateTx`).
    let (dir, dek) = (tempfile::tempdir()?, Zeroizing::new([0x44; 32]));
    let dp = dir.path().join("p.aifina");
    let host = S::open(dp, &dek, SyncProfile::Normal, DeviceProfile::Desktop, 1)?;
    let acc = cash_and_receivable_accounts(oa, "USD");
    let seed = format!(
        "CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT; INSERT INTO _aifina_authority_state VALUES(1,'NODE_A'); CREATE TABLE sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT; INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{oa}','{ta}',1,'Co','US','USD','LEGAL_ENTITY',1,'ACTIVE','{{}}'); {acc} {ins_p} {ins_o}"
    );
    let tx = host.begin_immediate_write().await?;
    sq_mig(tx.conn()?)?;
    aifina_store_sqlite::apply_journal_migration(tx.conn()?)?;
    tx.conn()?.execute_batch(&seed)?;
    tx.commit()?;
    let (h, c) = (&host, &ca);
    let t0 = 1_700_000_000_000_i64;
    sq(h, c, "register.period.open", &open, t0).await?;
    let (d1, d2, d3) = (D::generate(), D::generate(), D::generate());
    let s1 = d1.as_str();
    sq_doc(h, c, &d1, t0 + 100, false).await?;
    let e = sq_doc(h, c, &d1, t0 + 1000, true).await.unwrap_err();
    is_err(e, 422, "posting-error");
    assert_eq!(sq1(h, c, SQ_ST, s1).await?, "DRAFT,0,0,0,0");
    sq_exec(h, None, &upd_ca).await?;
    let e = sq_doc(h, c, &d1, t0 + 1500, true).await.unwrap_err();
    is_err(e, 422, inv);
    assert_eq!(sq1(h, c, SQ_ST, s1).await?, "DRAFT,0,0,0,0");
    sq_exec(h, None, &upd_p).await?;
    sq_doc(h, c, &d1, t0 + 2000, true).await?;
    let e1 = format!("POSTED,2,8,2,1#{rsbu}#qbl_,{q_bal}");
    assert_eq!(sq1(h, c, SQ_ALL, s1).await?, e1);
    sq_exec(h, None, &upd_na).await?;
    sq_doc(h, c, &d2, t0 + 3500, false).await?;
    sq_doc(h, c, &d2, t0 + 4000, true).await?;
    let e2 = format!("POSTED,4,16,4,2#{rsbu}#qbl_,{q_unk}");
    assert_eq!(sq1(h, c, SQ_ALL, d2.as_str()).await?, e2);
    sq_doc(h, c, &d3, t0 + 4500, false).await?;
    sq_doc(h, c, &d3, t0 + 5000, true).await?;
    assert_eq!(sq1(h, c, SQ_LQ, "").await?, "QUARANTINED,3");
    let uq = format!(
        "UPDATE ext_quarantine_backlog SET status='REPLAYED',row_version=row_version+1 WHERE tenant_id='{ta}' AND document_id='{s1}'"
    );
    sq_exec(h, Some(c), &uq).await?;
    assert_eq!(sq1(h, c, SQ_RQ, s1).await?, "REPLAYED,2");
    // 2. PG 19 production host (`PgCommandBus` + `TenantTx` + `aifina_runtime` NOBYPASSRLS).
    let start = || TestPg19::start("posting_savepoint", "aifina", "aifina_test");
    let pg19 = PG19.get_or_init(start).as_ref().map_err(Clone::clone)?;
    let adm = PgPool::connect(&pg19.dsn("aifina", "postgres", "aifina_test")).await?;
    let init = format!("{PG_INIT}\nALTER ROLE aifina_runtime PASSWORD 'app_pass';");
    pg_exec(&adm, None, init).await?;
    metadata_database::apply_dp_ddl(&adm).await?;
    pg_mig(&adm).await?;
    for u in [&ca, &ca2, &cb] {
        let (t, o) = (u.tenant_id.as_str(), u.org_id.as_str());
        metadata_database::seed_pg_org_and_accounts(&adm, t, o, 1, "ACTIVE", false).await?;
    }
    pg_exec(&adm, Some(c), acc).await?;
    for t in ["axioma_ref_tombstone", "ext_quarantine_backlog"] {
        let fl: (bool, bool) = sqlx::query_as(PG_RLS).bind(t).fetch_one(&adm).await?;
        assert_eq!(fl, (true, true));
    }
    let app = PgPool::connect(&pg19.dsn("aifina", "aifina_runtime", "app_pass")).await?;
    let (da, db) = (
        "dir_01J00000000000000000000011",
        "dir_01J00000000000000000000022",
    );
    let s1 = format!(
        "{T_HDR} ('{ta}','prj_01J00000000000000000000001','ent_project','P1','A-Pub',1700000000000,false,'{da}'),('{ta}','prj_01J00000000000000000000002','ent_project','P1','A-Sec',1700000000000,true,'{da}')"
    );
    let s2 = format!(
        "{T_HDR} ('{tb}','prj_01J00000000000000000000003','ent_project','P1','B-Pub',1700000000000,false,'{db}')"
    );
    pg_exec(&app, Some(c), s1).await?;
    pg_exec(&app, Some(&cb), s2).await?;
    let mut sca = ca.clone();
    (sca.read_sensitive, sca.visible_direction_ids) = (false, da.into());
    let mut txa = begin_write_tx(&app, &sc(&sca)?).await?;
    let qt = "SELECT display_name FROM public.axioma_ref_tombstone ORDER BY ref_id";
    let qv = sqlx::query_scalar::<_, String>(qt);
    assert_eq!(qv.fetch_all(txa.conn()).await?, vec!["A-Pub"]);
    let bt = format!(
        "{T_HDR} ('{tb}','prj_01J00000000000000000000099','ent_project','P1','X',1700000000000,false,'{da}')"
    );
    let q_b = sqlx::raw_sql(AssertSqlSafe(bt));
    let re = q_b.execute(txa.conn()).await.unwrap_err();
    let code = re.as_database_error().and_then(|e| e.code());
    assert_eq!(code.as_deref(), Some("42501"));
    drop(txa);
    let rtr = Arc::new(PlacementRouter::new_empty());
    rtr.register_pod_pools("aifina", app.clone(), app.clone());
    rtr.seed_l1_route(PodRoute {
        org_id: oa.into(),
        pod_id: "aifina".into(),
        db_name: "aifina".into(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: app.clone(),
        ro_pool: app.clone(),
    });
    let bus = seated_bus::SeatedBus::open(rtr, c, true).await?;
    pg_exec(&adm, None, ins_p).await?;
    pg_exec(&adm, Some(c), ins_o).await?;
    pg(&bus, c, "register.period.open", open).await?;
    let (pd, pd2, b, a) = (D::generate(), D::generate(), &bus, &app);
    pg_doc(b, c, &pd, false).await?;
    let e = pg_doc(b, c, &pd, true).await.unwrap_err();
    is_err(e, 422, "posting-error");
    assert_eq!(pg1(a, c, PG_ST, pd.as_str()).await?, "DRAFT,0,0,0,0");
    pg_exec(&adm, None, upd_ca).await?;
    let e = pg_doc(b, c, &pd, true).await.unwrap_err();
    is_err(e, 422, inv);
    assert_eq!(pg1(a, c, PG_ST, pd.as_str()).await?, "DRAFT,0,0,0,0");
    pg_exec(&adm, None, upd_p).await?;
    pg_doc(b, c, &pd, true).await?;
    let p1 = format!("POSTED,2,8,2,1#{rsbu}#{q_bal}");
    assert_eq!(pg1(a, c, PG_ALL, pd.as_str()).await?, p1);
    pg_exec(&adm, None, upd_na).await?;
    pg_doc(b, c, &pd2, false).await?;
    pg_doc(b, c, &pd2, true).await?;
    let p2 = format!("POSTED,4,16,4,2#{rsbu}#{q_unk}");
    assert_eq!(pg1(a, c, PG_ALL, pd2.as_str()).await?, p2);
    for o in [&ca2, &cb] {
        assert_eq!(pg1(a, o, PG_QN, "").await?, "0");
    }
    Ok(())
}
#[test]
fn ui_plugin_l1_forbids_sidebar_for_third_party_and_kill_switch_under_50ms() -> Res {
    use PluginTrustTier::{Community, Verified};
    use aifina_studio::ui_plugin_l1::ModuleEpochStatus::{Active, Parked, SecurityRevoked};
    let reg = ContributionRegistry::default();
    let ok = json!({"component":"AfSection","id":"sec","children":[{"component":"AfCard","id":"c","children":[]}]});
    let bad = json!({"component":"AfSection","id":"s1","tenant_id":"forged"});
    let (tab, wb) = ("doc.sales_invoice.tabs", "doc.waybill.tabs");
    let (fb, ban) = (FALLBACK_EXTRA_ATTRIBUTES_SLOT, FORBIDDEN_THIRD_PARTY_SLOT);
    let mk = |id, trust_tier, slot: &str, v: &Value| UiPluginContributionV1 {
        extension_ulid: ExtensionId::from_parts(1, 0, id),
        extension_slug: format!("pubhub.acme.e{id}"),
        module_id: format!("mod.acme.e{id}"),
        trust_tier,
        target_slot: slot.into(),
        priority: 5,
        ui_schema_v2: v.clone(),
    };
    let e1 = reg.register(mk(71, Community, ban, &ok)).unwrap_err();
    is_err(e1, 403, "aifina.ui_plugin.slot_forbidden");
    let e2 = reg.register(mk(72, Verified, tab, &bad)).unwrap_err();
    is_err(e2, 403, "aifina.ui_plugin.forbidden_boundary_key");
    for (id, t, s, x) in [
        (73, Verified, tab, tab),
        (74, Community, "doc.x", fb),
        (75, Verified, wb, wb),
    ] {
        assert_eq!(reg.register(mk(id, t, s, &ok))?, x);
    }
    let flag = Arc::new(AtomicU8::new(0));
    reg.bind_kill_flag("mod.acme.e73", Arc::clone(&flag));
    let ep = |m: &str, g, s| PlgModuleEpoch {
        module_id: m.into(),
        generation: g,
        state: s,
    };
    let exp = |m: &str, g| BTreeMap::from([(m.into(), g)]);
    reg.apply_module_epoch(ep("mod.acme.e73", 1, Active));
    assert_eq!(reg.resolve_slot(tab, &exp("mod.acme.e73", 1)).len(), 1);
    let t0 = Instant::now();
    reg.apply_module_epoch(ep("mod.acme.e73", 2, SecurityRevoked));
    assert!(reg.resolve_slot(tab, &exp("mod.acme.e73", 1)).is_empty());
    let killed = flag.load(Ordering::Acquire) == KILL_SWITCH_HARD_REVOKED;
    assert!(killed && t0.elapsed().as_millis() < 50);
    for (m, g, s, sl, eg) in [
        ("mod.acme.e73", 1, Active, tab, 1),
        ("mod.acme.e73", 3, Active, tab, 3),
        ("mod.acme.e75", 2, Parked, wb, 2),
        ("mod.acme.e75", 1, Active, wb, 2),
    ] {
        reg.apply_module_epoch(ep(m, g, s));
        assert!(reg.resolve_slot(sl, &exp(m, eg)).is_empty());
    }
    Ok(())
}

#[path = "../../api/tests/support/journal_command.rs"]
mod journal_host;
#[path = "../../api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../api/tests/support/seated_bus.rs"]
mod seated_bus;
