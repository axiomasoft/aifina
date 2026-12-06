//! Isolated `SAVEPOINT` runners for S05.04 §3 RLS mutants `M01..M07` (`P2.2 §3.4`).

use aifina_store_pg::{
    DataPlanePoolFactory, PoolFactoryConfig, PoolProfile, TenantPrologueCtx, TenantTx,
    TenantTxPrologue,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::catalog_audit::{RlsSeedIds, is_sqlstate};

/// Execution result of a single S05.04 §3 RLS mutant (`M01..M14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutantOutcome {
    /// Exact canonical S05.04 §3 mutant ID (`M01`..`M14`).
    pub id: String,
    /// Short descriptive mutant title.
    pub name: String,
    /// `true` iff the security control / detector caught and killed this mutant.
    pub killed: bool,
    /// Evidence detail including positive & negative controls.
    pub detail: String,
}

pub(crate) struct LocalGucParams<'a> {
    pub(crate) org_id: &'a str,
    pub(crate) actor_id: &'a str,
    pub(crate) persona: &'a str,
    pub(crate) dirs: &'a str,
    pub(crate) read_sensitive: bool,
    pub(crate) sandbox: bool,
}

pub(crate) async fn set_local_8guc(
    conn: &mut sqlx::PgConnection,
    seed: &RlsSeedIds,
    params: &LocalGucParams<'_>,
) -> Result<(), String> {
    sqlx::query(
        "SELECT \
            set_config('axioma.tenant_id',             $1, true), \
            set_config('axioma.org_id',                $2, true), \
            set_config('axioma.actor_id',              $3, true), \
            set_config('axioma.active_persona',        $4, true), \
            set_config('axioma.visible_direction_ids', $5, true), \
            set_config('axioma.read_sensitive',        $6, true), \
            set_config('axioma.sandbox',               $7, true), \
            set_config('axioma.placement_epoch',       '1', true)",
    )
    .bind(&seed.tenant_id)
    .bind(params.org_id)
    .bind(params.actor_id)
    .bind(params.persona)
    .bind(params.dirs)
    .bind(if params.read_sensitive {
        "true"
    } else {
        "false"
    })
    .bind(if params.sandbox { "true" } else { "false" })
    .execute(&mut *conn)
    .await
    .map_err(|e| format!("set_local_8guc failed: {e}"))?;
    Ok(())
}

/// `M01`: Strip `FORCE ROW LEVEL SECURITY` (`ENABLE` without `FORCE`) inside a savepoint ->
/// detected by `pg_class.relforcerowsecurity == false`.
pub async fn run_m01(su_pool: &PgPool) -> Result<MutantOutcome, String> {
    let mut tx = su_pool
        .begin()
        .await
        .map_err(|e| format!("M01 begin: {e}"))?;
    let clean_force: bool = sqlx::query_scalar(
        "SELECT c.relforcerowsecurity FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relname = 'ref_article'",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| format!("M01 positive control: {e}"))?;

    sqlx::query("SAVEPOINT sp_m01")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M01 savepoint: {e}"))?;
    sqlx::query("ALTER TABLE public.ref_article NO FORCE ROW LEVEL SECURITY")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M01 mutate: {e}"))?;

    let mutated_force: bool = sqlx::query_scalar(
        "SELECT c.relforcerowsecurity FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relname = 'ref_article'",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| format!("M01 detect: {e}"))?;

    sqlx::query("ROLLBACK TO SAVEPOINT sp_m01")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M01 rollback sp: {e}"))?;
    let _ = tx.rollback().await;

    let killed = clean_force && !mutated_force;
    Ok(MutantOutcome {
        id: "M01".to_owned(),
        name: "Strip FORCE ROW LEVEL SECURITY detected in pg_class".to_owned(),
        killed,
        detail: format!("clean_force={clean_force}, mutated_force={mutated_force}"),
    })
}

/// `M02` (`Premortem K4` #1): Drop `PERMISSIVE` `axg_scope_select` while retaining `RESTRICTIVE`
/// `axg_tenant` -> authorized tenant owner loses seeded row (`count 1 -> 0`).
pub async fn run_m02(su_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let mut tx = su_pool
        .begin()
        .await
        .map_err(|e| format!("M02 begin: {e}"))?;
    sqlx::query("SAVEPOINT sp_m02")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M02 sp: {e}"))?;

    // Positive control: authorized owner sees seeded Alpha plain row BEFORE mutation
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M02 set role 1: {e}"))?;
    set_local_8guc(
        &mut tx,
        seed,
        &LocalGucParams {
            org_id: &seed.org_alpha,
            actor_id: &seed.actor_alpha,
            persona: "builtin.owner",
            dirs: "*",
            read_sensitive: true,
            sandbox: false,
        },
    )
    .await?;
    let before_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.ref_article WHERE id = $1")
            .bind(&seed.art_alpha_plain)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("M02 before count: {e}"))?;

    // Inject M02 mutant as owner
    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M02 reset role: {e}"))?;
    sqlx::query("DROP POLICY axg_scope_select ON public.ref_article")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M02 drop policy: {e}"))?;

    // Negative control: same authorized owner loses the seeded row (0 rows!)
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M02 set role 2: {e}"))?;
    let after_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.ref_article WHERE id = $1")
            .bind(&seed.art_alpha_plain)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("M02 after count: {e}"))?;

    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M02 reset role 2: {e}"))?;
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m02")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M02 rollback sp: {e}"))?;
    let _ = tx.rollback().await;

    let killed = before_count == 1 && after_count == 0;
    Ok(MutantOutcome {
        id: "M02".to_owned(),
        name: "Premortem K4 #1: dropping PERMISSIVE axg_scope_select loses seeded authorized row"
            .to_owned(),
        killed,
        detail: format!("before_authorized_rows={before_count}, after_mutant_rows={after_count}"),
    })
}

/// `M03` (`Premortem K4` #2): Change `axg_tenant` from `RESTRICTIVE` to `PERMISSIVE` under broad
/// `axg_scope_select` -> exposes seeded foreign `Org_Beta` row to `Org_Alpha`.
pub async fn run_m03(su_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let mut tx = su_pool
        .begin()
        .await
        .map_err(|e| format!("M03 begin: {e}"))?;
    sqlx::query("SAVEPOINT sp_m03")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M03 sp: {e}"))?;

    // Positive control: clean RESTRICTIVE policy shows 0 foreign Beta rows and >=1 own row
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M03 set role 1: {e}"))?;
    set_local_8guc(
        &mut tx,
        seed,
        &LocalGucParams {
            org_id: &seed.org_alpha,
            actor_id: &seed.actor_alpha,
            persona: "builtin.owner",
            dirs: "*",
            read_sensitive: true,
            sandbox: false,
        },
    )
    .await?;
    let before_foreign: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.ref_article WHERE org_id = $1")
            .bind(&seed.org_beta)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("M03 before foreign: {e}"))?;
    let before_own: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.ref_article WHERE org_id = $1")
            .bind(&seed.org_alpha)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("M03 before own: {e}"))?;

    // Inject M03 mutant: convert axg_tenant from RESTRICTIVE to PERMISSIVE
    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M03 reset role: {e}"))?;
    sqlx::query("DROP POLICY axg_tenant ON public.ref_article")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M03 drop tenant policy: {e}"))?;
    sqlx::query(
        "CREATE POLICY axg_tenant ON public.ref_article AS PERMISSIVE FOR ALL TO axioma_app \
         USING (org_id = (SELECT axioma.current_org_id())) \
         WITH CHECK (org_id = (SELECT axioma.current_org_id()))",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("M03 create permissive tenant policy: {e}"))?;

    // Negative control: foreign Org_Beta row is now exposed via OR with axg_scope_select!
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M03 set role 2: {e}"))?;
    let after_foreign: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.ref_article WHERE org_id = $1")
            .bind(&seed.org_beta)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| format!("M03 after foreign: {e}"))?;

    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M03 reset role 2: {e}"))?;
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m03")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M03 rollback sp: {e}"))?;
    let _ = tx.rollback().await;

    let killed = before_own >= 1 && before_foreign == 0 && after_foreign >= 1;
    Ok(MutantOutcome {
        id: "M03".to_owned(),
        name: "Premortem K4 #2: PERMISSIVE axg_tenant leaks seeded foreign org row".to_owned(),
        killed,
        detail: format!(
            "before_own={before_own}, before_foreign={before_foreign}, after_foreign_exposed={after_foreign}"
        ),
    })
}

/// `M04`: Absent or empty (`''`) `axioma.org_id` yields `0` tenant rows and `42501` on `INSERT`.
pub async fn run_m04(runtime_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    // Subcase A: completely unset prologue
    let mut tx_unset = runtime_pool
        .begin()
        .await
        .map_err(|e| format!("M04 begin unset: {e}"))?;
    sqlx::query("SAVEPOINT sp_m04_unset")
        .execute(&mut *tx_unset)
        .await
        .map_err(|e| format!("M04 sp unset: {e}"))?;
    let unset_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.ref_article")
        .fetch_one(&mut *tx_unset)
        .await
        .map_err(|e| format!("M04 unset select: {e}"))?;
    let unset_ins = sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
         VALUES ('art_01J00000000000000000000401', $1, 1000, 'NoGuc', 'noguc', TRUE, '/', FALSE, 'PNL_EXP', 'FULL')",
    )
    .bind(&seed.org_alpha)
    .execute(&mut *tx_unset)
    .await;
    let unset_42501 = is_sqlstate(&unset_ins, "42501");
    let _ = sqlx::query("ROLLBACK TO SAVEPOINT sp_m04_unset")
        .execute(&mut *tx_unset)
        .await;
    let _ = tx_unset.rollback().await;

    // Subcase B: explicitly empty string `''` for axioma.org_id
    let mut tx_empty = runtime_pool
        .begin()
        .await
        .map_err(|e| format!("M04 begin empty: {e}"))?;
    sqlx::query("SAVEPOINT sp_m04_empty")
        .execute(&mut *tx_empty)
        .await
        .map_err(|e| format!("M04 sp empty: {e}"))?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', '', true), set_config('axioma.actor_id', $1, true)",
    )
    .bind(&seed.actor_alpha)
    .execute(&mut *tx_empty)
    .await
    .map_err(|e| format!("M04 set empty: {e}"))?;
    let empty_app_org: Option<String> = sqlx::query_scalar("SELECT public.app_org_id()")
        .fetch_one(&mut *tx_empty)
        .await
        .map_err(|e| format!("M04 empty app_org_id: {e}"))?;
    let empty_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.ref_article")
        .fetch_one(&mut *tx_empty)
        .await
        .map_err(|e| format!("M04 empty select: {e}"))?;
    let empty_ins = sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
         VALUES ('art_01J00000000000000000000402', $1, 1000, 'EmptyGuc', 'emptyguc', TRUE, '/', FALSE, 'PNL_EXP', 'FULL')",
    )
    .bind(&seed.org_alpha)
    .execute(&mut *tx_empty)
    .await;
    let empty_42501 = is_sqlstate(&empty_ins, "42501");
    let _ = sqlx::query("ROLLBACK TO SAVEPOINT sp_m04_empty")
        .execute(&mut *tx_empty)
        .await;
    let _ = tx_empty.rollback().await;

    let killed =
        unset_rows == 0 && unset_42501 && empty_app_org.is_none() && empty_rows == 0 && empty_42501;
    Ok(MutantOutcome {
        id: "M04".to_owned(),
        name: "Absent or empty axioma.org_id fails closed (0 rows + 42501 on INSERT)".to_owned(),
        killed,
        detail: format!(
            "unset_rows={unset_rows}, unset_42501={unset_42501}, empty_org_null={}, empty_rows={empty_rows}, empty_42501={empty_42501}",
            empty_app_org.is_none()
        ),
    })
}

/// `M05`: Cross-org `INSERT` AND `UPDATE` of a visible own row to a foreign `org_id` rejected
/// by `axg_tenant` `WITH CHECK` with `SQLSTATE 42501`.
pub async fn run_m05(runtime_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let ctx = TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };
    let mut tx = TenantTx::begin(runtime_pool, TenantTxPrologue::write(ctx))
        .await
        .map_err(|e| format!("M05 TenantTx: {e}"))?;

    // Positive control: own row IS visible
    let own_visible: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.ref_article WHERE id = $1")
            .bind(&seed.art_alpha_plain)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| format!("M05 own visible: {e}"))?;

    // Attack 1: cross-org INSERT
    sqlx::query("SAVEPOINT sp_m05_ins")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M05 sp ins: {e}"))?;
    let ins_res = sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
         VALUES ('art_01J00000000000000000000501', $1, 1000, 'CrossOrg', 'crossorg', TRUE, '/', FALSE, 'PNL_EXP', 'FULL')",
    )
    .bind(&seed.org_beta)
    .execute(tx.conn())
    .await;
    let ins_42501 = is_sqlstate(&ins_res, "42501");
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m05_ins")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M05 rb ins: {e}"))?;

    // Attack 2: UPDATE of a VISIBLE OWN ROW to foreign org_beta (exercises WITH CHECK!)
    sqlx::query("SAVEPOINT sp_m05_upd")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M05 sp upd: {e}"))?;
    let upd_res =
        sqlx::query("UPDATE public.ref_article SET org_id = $1 WHERE id = $2 AND org_id = $3")
            .bind(&seed.org_beta)
            .bind(&seed.art_alpha_plain)
            .bind(&seed.org_alpha)
            .execute(tx.conn())
            .await;
    let upd_42501 = is_sqlstate(&upd_res, "42501");
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m05_upd")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M05 rb upd: {e}"))?;

    let _ = tx.rollback().await;

    let killed = own_visible == 1 && ins_42501 && upd_42501;
    Ok(MutantOutcome {
        id: "M05".to_owned(),
        name: "Foreign-org INSERT and visible-own-row UPDATE blocked by WITH CHECK (42501)"
            .to_owned(),
        killed,
        detail: format!(
            "own_visible={own_visible}, insert_42501={ins_42501}, update_42501={upd_42501}"
        ),
    })
}

/// `M06`: Two independent client connections multiplexed through **Yandex Odyssey** (`pool "transaction"`)
/// onto the SAME physical PG 19 backend (`pg_backend_pid()`) observe `app_org_id() IS NULL` and `0`
/// tenant rows after `COMMIT`, `ROLLBACK`, and `statement_timeout`; a session-level GUC leak is caught.
pub async fn run_m06(
    odyssey_runtime_dsn: &str,
    seed: &RlsSeedIds,
) -> Result<MutantOutcome, String> {
    // Two distinct client pools connected to Odyssey (`pool_size 1` on Odyssey server pool):
    // client_a runs transactions while client_b is a separate client connection multiplexed by
    // Odyssey onto the EXACT SAME physical PostgreSQL backend (`pg_backend_pid()`).
    let client_a = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: odyssey_runtime_dsn.to_owned(),
        profile: PoolProfile::HttpOltp,
        max_connections: 1,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| format!("M06 connect Odyssey client_a: {e}"))?;

    let client_b = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: odyssey_runtime_dsn.to_owned(),
        profile: PoolProfile::HttpOltp,
        max_connections: 1,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| format!("M06 connect Odyssey client_b: {e}"))?;

    let ctx = TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };

    // 1. After COMMIT on client_a -> client_b receives the SAME PG backend via Odyssey transaction pooling
    let mut tx1 = TenantTx::begin(&client_a, TenantTxPrologue::read(ctx.clone()))
        .await
        .map_err(|e| format!("M06 tx1: {e}"))?;
    let pid_commit: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(tx1.conn())
        .await
        .map_err(|e| format!("M06 pid1: {e}"))?;
    tx1.commit()
        .await
        .map_err(|e| format!("M06 commit1: {e}"))?;
    let (pid_after_commit, org_after_commit, rows_after_commit) =
        probe_clean_backend(&client_b).await?;

    // 2. After explicit ROLLBACK on client_a -> client_b probes SAME PG backend via Odyssey
    let mut tx2 = TenantTx::begin(&client_a, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| format!("M06 tx2: {e}"))?;
    let pid_rb: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(tx2.conn())
        .await
        .map_err(|e| format!("M06 pid2: {e}"))?;
    tx2.rollback().await.map_err(|e| format!("M06 rb2: {e}"))?;
    let (pid_after_rb, org_after_rb, rows_after_rb) = probe_clean_backend(&client_b).await?;

    // 3. After statement_timeout abort + rollback on client_a -> client_b probes SAME PG backend via Odyssey
    let mut tx3 = TenantTx::begin(
        &client_a,
        TenantTxPrologue::read(ctx.clone()).with_statement_timeout_ms(120),
    )
    .await
    .map_err(|e| format!("M06 tx3: {e}"))?;
    let pid_to: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(tx3.conn())
        .await
        .map_err(|e| format!("M06 pid3: {e}"))?;
    let sleep_err = tx3.sleep_ms_in_tx(350).await;
    let timeout_fired = sleep_err.is_err();
    let _ = tx3.rollback().await;
    let (pid_after_to, org_after_to, rows_after_to) = probe_clean_backend(&client_b).await?;

    // 4. Mutant control: session-scoped GUC (`is_local = false` via bind parameter $2) on client_a
    //    LEAKS across Odyssey transaction reuse onto client_b on the same physical PG backend!
    let mut tx_mut = client_a
        .begin()
        .await
        .map_err(|e| format!("M06 tx_mut: {e}"))?;
    let is_local_session_mutant = false;
    sqlx::query("SELECT set_config('axioma.org_id', $1, $2)")
        .bind(&seed.org_alpha)
        .bind(is_local_session_mutant)
        .execute(&mut *tx_mut)
        .await
        .map_err(|e| format!("M06 session mutant set: {e}"))?;
    tx_mut
        .commit()
        .await
        .map_err(|e| format!("M06 session mutant commit: {e}"))?;

    let (pid_mutant, org_mutant_leak, _) = probe_clean_backend(&client_b).await?;
    let leak_detected = org_mutant_leak.as_deref() == Some(seed.org_alpha.as_str());

    // Clean up session GUC before closing pools
    let _ = sqlx::query("SELECT set_config('axioma.org_id', '', $1)")
        .bind(is_local_session_mutant)
        .execute(&client_a)
        .await;
    client_a.close().await;
    client_b.close().await;

    let same_pid = pid_commit == pid_after_commit
        && pid_rb == pid_after_rb
        && pid_to == pid_after_to
        && pid_commit == pid_mutant;
    let clean_after_all = org_after_commit.is_none()
        && rows_after_commit == 0
        && org_after_rb.is_none()
        && rows_after_rb == 0
        && org_after_to.is_none()
        && rows_after_to == 0;
    let killed = same_pid && timeout_fired && clean_after_all && leak_detected;

    Ok(MutantOutcome {
        id: "M06".to_owned(),
        name: "Odyssey transaction-pooling reuse clean across 2 clients after COMMIT/ROLLBACK/timeout; session leak caught"
            .to_owned(),
        killed,
        detail: format!(
            "odyssey_same_pid={same_pid} (pids={pid_commit}/{pid_after_commit}/{pid_after_rb}/{pid_after_to}/{pid_mutant}), timeout_fired={timeout_fired}, clean_after_all={clean_after_all}, session_leak_detected={leak_detected}"
        ),
    })
}

async fn probe_clean_backend(pool: &PgPool) -> Result<(i32, Option<String>, i64), String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("M06 probe begin: {e}"))?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("M06 probe pid: {e}"))?;
    let app_org: Option<String> = sqlx::query_scalar("SELECT public.app_org_id()")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("M06 probe app_org_id: {e}"))?;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.ref_article")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("M06 probe rows: {e}"))?;
    let _ = tx.rollback().await;
    Ok((pid, app_org, rows))
}

/// `M07`: Complex `WITH cte AS (...) LEFT JOIN` query lacking an inner `org_id` filter returns
/// zero foreign rows under PG 19 `FORCE RLS`.
pub async fn run_m07(runtime_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let ctx = TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };
    let mut tx = TenantTx::begin(runtime_pool, TenantTxPrologue::read(ctx))
        .await
        .map_err(|e| format!("M07 TenantTx: {e}"))?;

    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "WITH cte_articles AS ( \
             SELECT id, org_id, name FROM public.ref_article \
         ), cte_docs AS ( \
             SELECT id, org_id, direction_id FROM public.doc_document \
         ) \
         SELECT a.org_id, d.org_id \
         FROM cte_articles a \
         LEFT JOIN cte_docs d ON d.org_id <> a.org_id",
    )
    .fetch_all(tx.conn())
    .await
    .map_err(|e| format!("M07 CTE query: {e}"))?;

    tx.commit().await.map_err(|e| format!("M07 commit: {e}"))?;

    let own_seen = rows.iter().any(|(a_org, _)| a_org == &seed.org_alpha);
    let foreign_leaked = rows
        .iter()
        .any(|(a_org, d_org)| a_org != &seed.org_alpha || d_org.is_some());
    let killed = own_seen && !foreign_leaked;

    Ok(MutantOutcome {
        id: "M07".to_owned(),
        name: "CTE / LEFT JOIN without inner org_id filter leaks zero foreign rows".to_owned(),
        killed,
        detail: format!(
            "rows_returned={}, own_seen={own_seen}, foreign_leaked={foreign_leaked}",
            rows.len()
        ),
    })
}
