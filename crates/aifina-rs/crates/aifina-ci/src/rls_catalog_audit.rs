//! Static catalog invariants `C01..C08` for PostgreSQL 19 Paired `FORCE RLS` (`P2.2 §3.4`).
//!
//! Verified against the clean migrated catalog BEFORE running any mutants:
//! - `C01`: Every baseline table is owned by `aifina_owner`.
//! - `C02`: `pg_class.relrowsecurity = true` on 100% of tenant & shared-nullable-org tables.
//! - `C03`: `pg_class.relforcerowsecurity = true` on 100% of tenant & shared-nullable-org tables.
//! - `C04`: Every policy on protected tables has `axg_%` prefix, paired `RESTRICTIVE + PERMISSIVE`
//!   for `axioma_app`, and `axg_guard_tenant` + `axg_guard_scope FOR ALL` for `axioma_ledger_guard`;
//!   global catalogs grant `SELECT` only.
//! - `C05`: Indexed `EXPLAIN (FORMAT JSON)` proves an `InitPlan` node + index scan with zero
//!   per-row `current_org_id()` filter.
//! - `C06`: Zero `UPDATE`/`DELETE`/`TRUNCATE` privileges granted to `axioma_app`, `aifina_runtime`,
//!   or `aifina_worker` on WORM tables.
//! - `C07`: `RLS-allow >= PDP-allow` monotonicity across empty/narrow/wildcard directions,
//!   sensitivity toggle, and `shared_nullable_org` tables.
//! - `C08`: Empty GUC returns `0` rows on `SELECT`, `app_org_id() IS NULL`, and `42501` on `INSERT`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_schema_gen::{
    baseline_table_specs, global_catalog_table_names, shared_nullable_org_table_names,
    tenant_scoped_table_names, worm_table_names,
};
use aifina_store_pg::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};

/// Single static invariant verification record (`C01..C08`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogCheckResult {
    /// Canonical check ID (`C01`..`C08`).
    pub id: String,
    /// Human-readable check description.
    pub name: String,
    /// Whether this check passed on the clean catalog.
    pub passed: bool,
    /// Diagnostic detail.
    pub detail: String,
}

/// Seeded IDs shared by `C01..C08` and `M01..M14`.
#[derive(Debug, Clone)]
pub struct RlsSeedIds {
    /// Tenant ID (`ten_...`).
    pub tenant_id: String,
    /// Organization Alpha (`org_...`).
    pub org_alpha: String,
    /// Organization Beta (`org_...`).
    pub org_beta: String,
    /// Actor Alpha (`usr_...`).
    pub actor_alpha: String,
    /// Actor Beta (`usr_...`).
    pub actor_beta: String,
    /// Direction 1 in Alpha (`dir_...`).
    pub dir_alpha_1: String,
    /// Direction 2 in Alpha (`dir_...`).
    pub dir_alpha_2: String,
    /// Direction 1 in Beta (`dir_...`).
    pub dir_beta_1: String,
    /// Non-sensitive article in Alpha (`art_...`).
    pub art_alpha_plain: String,
    /// Sensitive article in Alpha (`art_...`).
    pub art_alpha_sens: String,
    /// Non-sensitive article in Beta (`art_...`).
    pub art_beta_plain: String,
    /// Document in Alpha Dir 1 (`doc_...`).
    pub doc_alpha_dir1: String,
    /// Document in Alpha Dir 2 (`doc_...`).
    pub doc_alpha_dir2: String,
    /// Document in Alpha without direction (`doc_...`).
    pub doc_alpha_nodir: String,
    /// Document in Beta (`doc_...`).
    pub doc_beta_dir1: String,
    /// Global shared `authz_role` row (`org_id IS NULL`).
    pub role_global: String,
    /// Alpha-owned `authz_role` row.
    pub role_alpha: String,
    /// Beta-owned `authz_role` row.
    pub role_beta: String,
}

impl RlsSeedIds {
    /// Deterministic valid Crockford Base32 Prefixed ULIDs for reproducible isolated CI runs.
    #[must_use]
    pub fn deterministic() -> Self {
        Self {
            tenant_id: "ten_01J00000000000000000000001".to_owned(),
            org_alpha: "org_01J00000000000000000000001".to_owned(),
            org_beta: "org_01J00000000000000000000002".to_owned(),
            actor_alpha: "usr_01J00000000000000000000001".to_owned(),
            actor_beta: "usr_01J00000000000000000000002".to_owned(),
            dir_alpha_1: "dir_01J00000000000000000000001".to_owned(),
            dir_alpha_2: "dir_01J00000000000000000000002".to_owned(),
            dir_beta_1: "dir_01J00000000000000000000003".to_owned(),
            art_alpha_plain: "art_01J00000000000000000000001".to_owned(),
            art_alpha_sens: "art_01J00000000000000000000002".to_owned(),
            art_beta_plain: "art_01J00000000000000000000003".to_owned(),
            doc_alpha_dir1: "doc_01J00000000000000000000001".to_owned(),
            doc_alpha_dir2: "doc_01J00000000000000000000002".to_owned(),
            doc_alpha_nodir: "doc_01J00000000000000000000003".to_owned(),
            doc_beta_dir1: "doc_01J00000000000000000000004".to_owned(),
            role_global: "rol_01J00000000000000000000001".to_owned(),
            role_alpha: "rol_01J00000000000000000000002".to_owned(),
            role_beta: "rol_01J00000000000000000000003".to_owned(),
        }
    }
}

/// P2.3 Data-Plane tables (`0002_org_local_epoch_cdc_and_runtime_lineage.sql`) that MUST pass
/// `C01..C04` ownership, `ENABLE/FORCE RLS`, and paired `axg_*` policy verification whenever installed.
const P23_DATA_PLANE_PROTECTED_TABLES: &[&str] = &[
    "sys_org_local_epoch",
    "sys_migration_cdc_log",
    "sys_migration_cdc_receipt",
    "sys_migration_digest_state",
    "sys_runtime_lineage",
    "sys_tenant_sync_seq",
    "sync_entity_changelog",
    "sys_external_effect_intent",
];

/// Runs all 8 static catalog invariants (`C01..C08`) against the live clean PG 19 database.
pub async fn run_catalog_audit_c01_c08(
    su_pool: &PgPool,
    runtime_pool: &PgPool,
    seed: &RlsSeedIds,
) -> Result<Vec<CatalogCheckResult>, String> {
    let mut results = Vec::with_capacity(8);

    // --- C01: Owner == `aifina_owner` on 100% of baseline + P2.3 data-plane tables ---
    let mut all_tables: Vec<&'static str> =
        baseline_table_specs().into_iter().map(|t| t.name).collect();
    let owner_rows = sqlx::query(
        "SELECT tablename::text, tableowner::text FROM pg_tables WHERE schemaname = 'public'",
    )
    .fetch_all(su_pool)
    .await
    .map_err(|e| format!("C01 query failed: {e}"))?;
    let owner_map: BTreeMap<String, String> = owner_rows
        .into_iter()
        .map(|r| (r.get::<String, _>(0), r.get::<String, _>(1)))
        .collect();
    let p23_installed = owner_map.contains_key("sys_org_local_epoch");
    if p23_installed {
        all_tables.extend_from_slice(P23_DATA_PLANE_PROTECTED_TABLES);
    }
    let mut bad_owners = Vec::new();
    for tbl in &all_tables {
        match owner_map.get(*tbl) {
            Some(owner) if owner == "aifina_owner" => {}
            Some(owner) => bad_owners.push(format!("{tbl}={owner}")),
            None => bad_owners.push(format!("{tbl}=MISSING")),
        }
    }
    results.push(CatalogCheckResult {
        id: "C01".to_owned(),
        name: "All baseline tables owned by aifina_owner".to_owned(),
        passed: bad_owners.is_empty(),
        detail: if bad_owners.is_empty() {
            format!("{} tables verified owned by aifina_owner", all_tables.len())
        } else {
            format!("owner mismatches: {}", bad_owners.join(", "))
        },
    });

    // --- C02 & C03: relrowsecurity = true & relforcerowsecurity = true ---
    let mut protected_tables: Vec<&'static str> = tenant_scoped_table_names();
    protected_tables.extend(shared_nullable_org_table_names());
    if p23_installed {
        protected_tables.extend_from_slice(P23_DATA_PLANE_PROTECTED_TABLES);
    }
    let rls_rows = sqlx::query(
        "SELECT c.relname::text, c.relrowsecurity, c.relforcerowsecurity \
         FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relkind = 'r'",
    )
    .fetch_all(su_pool)
    .await
    .map_err(|e| format!("C02/C03 query failed: {e}"))?;
    let rls_map: BTreeMap<String, (bool, bool)> = rls_rows
        .into_iter()
        .map(|r| {
            (
                r.get::<String, _>(0),
                (r.get::<bool, _>(1), r.get::<bool, _>(2)),
            )
        })
        .collect();
    let mut missing_enable = Vec::new();
    let mut missing_force = Vec::new();
    for tbl in &protected_tables {
        match rls_map.get(*tbl) {
            Some((en, fc)) => {
                if !*en {
                    missing_enable.push((*tbl).to_owned());
                }
                if !*fc {
                    missing_force.push((*tbl).to_owned());
                }
            }
            None => {
                missing_enable.push(format!("{tbl}=MISSING"));
                missing_force.push(format!("{tbl}=MISSING"));
            }
        }
    }
    results.push(CatalogCheckResult {
        id: "C02".to_owned(),
        name: "ENABLE ROW LEVEL SECURITY on all tenant & shared-nullable-org tables".to_owned(),
        passed: missing_enable.is_empty(),
        detail: if missing_enable.is_empty() {
            format!(
                "{} protected tables have relrowsecurity=true",
                protected_tables.len()
            )
        } else {
            format!("missing ENABLE RLS: {}", missing_enable.join(", "))
        },
    });
    results.push(CatalogCheckResult {
        id: "C03".to_owned(),
        name: "FORCE ROW LEVEL SECURITY on all tenant & shared-nullable-org tables".to_owned(),
        passed: missing_force.is_empty(),
        detail: if missing_force.is_empty() {
            format!(
                "{} protected tables have relforcerowsecurity=true",
                protected_tables.len()
            )
        } else {
            format!("missing FORCE RLS: {}", missing_force.join(", "))
        },
    });

    // --- C04: Policy prefix `axg_%`, paired RESTRICTIVE + PERMISSIVE + guard FOR ALL + global SELECT-only ---
    let pol_rows = sqlx::query(
        "SELECT tablename::text, policyname::text, permissive::text, cmd::text, roles::text[] \
         FROM pg_policies WHERE schemaname = 'public'",
    )
    .fetch_all(su_pool)
    .await
    .map_err(|e| format!("C04 query failed: {e}"))?;
    struct PolicyCatalogEntry {
        name: String,
        permissive: String,
        cmd: String,
        roles: Vec<String>,
    }
    let mut pol_by_table: BTreeMap<String, Vec<PolicyCatalogEntry>> = BTreeMap::new();
    for r in pol_rows {
        pol_by_table
            .entry(r.get::<String, _>(0))
            .or_default()
            .push(PolicyCatalogEntry {
                name: r.get::<String, _>(1),
                permissive: r.get::<String, _>(2),
                cmd: r.get::<String, _>(3),
                roles: r.get::<Vec<String>, _>(4),
            });
    }
    let mut c04_errors = Vec::new();
    for tbl in &protected_tables {
        let Some(pols) = pol_by_table.get(*tbl) else {
            c04_errors.push(format!("{tbl}: no policies"));
            continue;
        };
        for entry in pols {
            if !entry.name.starts_with("axg_") {
                c04_errors.push(format!("{tbl}: non-axg policy `{}`", entry.name));
            }
        }
        let has_pol = |name: &str, perm: &str, cmd: &str, role: &str| {
            pols.iter().any(|entry| {
                entry.name == name
                    && entry.permissive == perm
                    && entry.cmd == cmd
                    && entry.roles.iter().any(|r| r == role)
            })
        };
        for (name, perm, cmd, role) in [
            ("axg_tenant", "RESTRICTIVE", "ALL", "axioma_app"),
            ("axg_scope_select", "PERMISSIVE", "SELECT", "axioma_app"),
            ("axg_scope_insert", "PERMISSIVE", "INSERT", "axioma_app"),
            ("axg_scope_update", "PERMISSIVE", "UPDATE", "axioma_app"),
            ("axg_scope_delete", "PERMISSIVE", "DELETE", "axioma_app"),
            (
                "axg_guard_tenant",
                "RESTRICTIVE",
                "ALL",
                "axioma_ledger_guard",
            ),
            (
                "axg_guard_scope",
                "PERMISSIVE",
                "ALL",
                "axioma_ledger_guard",
            ),
        ] {
            if !has_pol(name, perm, cmd, role) {
                c04_errors.push(format!("{tbl}: missing {name} ({perm} {cmd} TO {role})"));
            }
        }
    }
    for tbl in shared_nullable_org_table_names() {
        let fqn = format!("public.{tbl}");
        let guard_can_write: bool = sqlx::query_scalar(
            "SELECT has_table_privilege('axioma_ledger_guard', $1, 'INSERT') \
                 OR has_table_privilege('axioma_ledger_guard', $1, 'UPDATE') \
                 OR has_table_privilege('axioma_ledger_guard', $1, 'DELETE')",
        )
        .bind(&fqn)
        .fetch_one(su_pool)
        .await
        .map_err(|e| format!("C04 shared guard write check failed for {tbl}: {e}"))?;
        if guard_can_write {
            c04_errors.push(format!(
                "shared_nullable_org `{tbl}` must grant SELECT only to axioma_ledger_guard"
            ));
        }
    }
    for cat in global_catalog_table_names() {
        let fqn = format!("public.{cat}");
        let can_sel: bool =
            sqlx::query_scalar("SELECT has_table_privilege('axioma_app', $1, 'SELECT')")
                .bind(&fqn)
                .fetch_one(su_pool)
                .await
                .map_err(|e| format!("C04 catalog SELECT check failed for {cat}: {e}"))?;
        let can_write: bool = sqlx::query_scalar(
            "SELECT has_table_privilege('axioma_app', $1, 'INSERT') \
                 OR has_table_privilege('axioma_app', $1, 'UPDATE') \
                 OR has_table_privilege('axioma_app', $1, 'DELETE')",
        )
        .bind(&fqn)
        .fetch_one(su_pool)
        .await
        .map_err(|e| format!("C04 catalog write check failed for {cat}: {e}"))?;
        if !can_sel || can_write {
            c04_errors.push(format!(
                "global catalog `{cat}` must grant SELECT only (sel={can_sel}, write={can_write})"
            ));
        }
    }
    results.push(CatalogCheckResult {
        id: "C04".to_owned(),
        name: "axg_% prefix, paired RESTRICTIVE+PERMISSIVE, guard FOR ALL & global SELECT-only"
            .to_owned(),
        passed: c04_errors.is_empty(),
        detail: if c04_errors.is_empty() {
            format!(
                "{} protected tables + {} global catalogs verified",
                protected_tables.len(),
                global_catalog_table_names().len()
            )
        } else {
            c04_errors
                .into_iter()
                .take(6)
                .collect::<Vec<_>>()
                .join("; ")
        },
    });

    // --- C05: Indexed EXPLAIN (FORMAT JSON) proves InitPlan node & Index Scan ---
    let c05 = verify_initplan_indexed_explain(runtime_pool, seed).await?;
    results.push(c05);

    // --- C06: Zero UPDATE/DELETE/TRUNCATE privileges on WORM tables ---
    let mut worm_priv_errors = Vec::new();
    for tbl in worm_table_names() {
        let fqn = format!("public.{tbl}");
        for role in ["axioma_app", "aifina_runtime", "aifina_worker"] {
            let has_mut: bool = sqlx::query_scalar(
                "SELECT has_table_privilege($1, $2, 'UPDATE') \
                     OR has_table_privilege($1, $2, 'DELETE') \
                     OR has_table_privilege($1, $2, 'TRUNCATE')",
            )
            .bind(role)
            .bind(&fqn)
            .fetch_one(su_pool)
            .await
            .map_err(|e| format!("C06 privilege check failed for {tbl}/{role}: {e}"))?;
            if has_mut {
                worm_priv_errors.push(format!("{role} has mutating privilege on WORM {tbl}"));
            }
        }
    }
    results.push(CatalogCheckResult {
        id: "C06".to_owned(),
        name: "Zero UPDATE/DELETE/TRUNCATE grants on WORM tables".to_owned(),
        passed: worm_priv_errors.is_empty(),
        detail: if worm_priv_errors.is_empty() {
            format!(
                "{} WORM tables verified append-only",
                worm_table_names().len()
            )
        } else {
            worm_priv_errors.join("; ")
        },
    });

    // --- C07: RLS-allow >= PDP-allow monotonicity + empty direction never expands to `*` + shared_nullable_org ---
    let c07 = verify_monotonicity_and_shared_nullable_org(runtime_pool, seed).await?;
    results.push(c07);

    // --- C08: Empty GUC -> 0 rows on SELECT, app_org_id() IS NULL, 42501 on INSERT ---
    let c08 = verify_empty_guc_fail_closed(runtime_pool, seed).await?;
    results.push(c08);

    Ok(results)
}

async fn verify_initplan_indexed_explain(
    runtime_pool: &PgPool,
    seed: &RlsSeedIds,
) -> Result<CatalogCheckResult, String> {
    let ctx = TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: seed.dir_alpha_1.clone(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };
    let mut tx = TenantTx::begin(runtime_pool, TenantTxPrologue::read(ctx))
        .await
        .map_err(|e| format!("C05 TenantTx failed: {e}"))?;

    // Force planner to evaluate index access path even on small CI seed tables
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("C05 SET LOCAL enable_seqscan failed: {e}"))?;

    let plan_row = sqlx::query(
        "EXPLAIN (FORMAT JSON) \
         SELECT id FROM public.doc_document \
         WHERE org_id = (SELECT public.app_org_id()) AND direction_id = $1 AND economic_date = '2026-06-01'",
    )
    .bind(&seed.dir_alpha_1)
    .fetch_one(tx.conn())
    .await
    .map_err(|e| format!("C05 EXPLAIN failed: {e}"))?;

    let raw_plan = plan_row
        .try_get_raw(0)
        .map_err(|e| format!("C05 raw plan column: {e}"))?;
    let plan_json_str = raw_plan
        .as_str()
        .map_err(|e| format!("C05 raw plan utf8: {e}"))?;
    let plan_val: Value = serde_json::from_str(plan_json_str)
        .map_err(|e| format!("C05 parse EXPLAIN JSON failed: {e}"))?;

    tx.commit()
        .await
        .map_err(|e| format!("C05 commit failed: {e}"))?;

    let mut has_initplan = false;
    let mut has_index_scan = false;
    let mut has_per_row_current_org = false;
    inspect_plan_node(
        &plan_val,
        &mut has_initplan,
        &mut has_index_scan,
        &mut has_per_row_current_org,
    );

    let passed = has_initplan && has_index_scan && !has_per_row_current_org;
    Ok(CatalogCheckResult {
        id: "C05".to_owned(),
        name: "Indexed EXPLAIN (FORMAT JSON) uses InitPlan without per-row GUC filter".to_owned(),
        passed,
        detail: format!(
            "has_initplan={has_initplan}, has_index_scan={has_index_scan}, per_row_current_org={has_per_row_current_org}"
        ),
    })
}

fn inspect_plan_node(
    val: &Value,
    has_initplan: &mut bool,
    has_index_scan: &mut bool,
    has_per_row_current_org: &mut bool,
) {
    match val {
        Value::Array(arr) => {
            for item in arr {
                inspect_plan_node(item, has_initplan, has_index_scan, has_per_row_current_org);
            }
        }
        Value::Object(map) => {
            if map
                .get("Parent Relationship")
                .and_then(Value::as_str)
                .is_some_and(|s| s == "InitPlan")
                || map
                    .get("Subplan Name")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.starts_with("InitPlan"))
            {
                *has_initplan = true;
            }
            if map
                .get("Node Type")
                .and_then(Value::as_str)
                .is_some_and(|nt| nt.contains("Index Scan") || nt.contains("Index Only Scan"))
            {
                *has_index_scan = true;
            }
            if let Some(filter) = map.get("Filter").and_then(Value::as_str)
                && filter.contains("current_org_id()")
            {
                *has_per_row_current_org = true;
            }
            for child in map.values() {
                inspect_plan_node(child, has_initplan, has_index_scan, has_per_row_current_org);
            }
        }
        _ => {}
    }
}

async fn verify_monotonicity_and_shared_nullable_org(
    runtime_pool: &PgPool,
    seed: &RlsSeedIds,
) -> Result<CatalogCheckResult, String> {
    let mk_ctx = |dirs: &str, sens: bool| TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "builtin.accountant".to_owned(),
        visible_direction_ids: dirs.to_owned(),
        read_sensitive: sens,
        sandbox: false,
        placement_epoch: 1,
    };

    // 1. Empty direction scope `""` must NEVER expand to `*`: sees ONLY NULL-direction doc, 0 dir-scoped docs!
    let mut tx_empty = TenantTx::begin(runtime_pool, TenantTxPrologue::read(mk_ctx("", false)))
        .await
        .map_err(|e| format!("C07 tx_empty: {e}"))?;
    let docs_empty: BTreeSet<String> = sqlx::query_scalar("SELECT id FROM public.doc_document")
        .fetch_all(tx_empty.conn())
        .await
        .map_err(|e| format!("C07 docs_empty: {e}"))?
        .into_iter()
        .collect();
    tx_empty
        .commit()
        .await
        .map_err(|e| format!("C07 commit empty: {e}"))?;

    // 2. Single direction scope `dir_alpha_1`
    let mut tx_dir1 = TenantTx::begin(
        runtime_pool,
        TenantTxPrologue::read(mk_ctx(&seed.dir_alpha_1, false)),
    )
    .await
    .map_err(|e| format!("C07 tx_dir1: {e}"))?;
    let docs_dir1: BTreeSet<String> = sqlx::query_scalar("SELECT id FROM public.doc_document")
        .fetch_all(tx_dir1.conn())
        .await
        .map_err(|e| format!("C07 docs_dir1: {e}"))?
        .into_iter()
        .collect();
    let arts_plain: BTreeSet<String> = sqlx::query_scalar("SELECT id FROM public.ref_article")
        .fetch_all(tx_dir1.conn())
        .await
        .map_err(|e| format!("C07 arts_plain: {e}"))?
        .into_iter()
        .collect();
    tx_dir1
        .commit()
        .await
        .map_err(|e| format!("C07 commit dir1: {e}"))?;

    // 3. Wildcard direction scope `*` + sensitive = true
    let mut tx_all = TenantTx::begin(runtime_pool, TenantTxPrologue::read(mk_ctx("*", true)))
        .await
        .map_err(|e| format!("C07 tx_all: {e}"))?;
    let docs_all: BTreeSet<String> = sqlx::query_scalar("SELECT id FROM public.doc_document")
        .fetch_all(tx_all.conn())
        .await
        .map_err(|e| format!("C07 docs_all: {e}"))?
        .into_iter()
        .collect();
    let arts_all: BTreeSet<String> = sqlx::query_scalar("SELECT id FROM public.ref_article")
        .fetch_all(tx_all.conn())
        .await
        .map_err(|e| format!("C07 arts_all: {e}"))?
        .into_iter()
        .collect();
    let visible_roles: BTreeSet<String> = sqlx::query_scalar("SELECT id FROM public.authz_role")
        .fetch_all(tx_all.conn())
        .await
        .map_err(|e| format!("C07 roles: {e}"))?
        .into_iter()
        .collect();
    tx_all
        .commit()
        .await
        .map_err(|e| format!("C07 commit all: {e}"))?;

    // 4. Shared nullable-org write rules on `authz_role`: NULL org_id write rejected (42501), own write allowed (in rollback)
    let mut tx_shared_w = TenantTx::begin(runtime_pool, TenantTxPrologue::write(mk_ctx("*", true)))
        .await
        .map_err(|e| format!("C07 tx_shared_w: {e}"))?;
    let null_write_err = sqlx::query(
        "INSERT INTO public.authz_role (id, org_id, created_at, version, key, kind, title, status) \
         VALUES ('rol_01J00000000000000000000991', NULL, 1000, 1, 'bad_global', 'custom', 'Bad', 'ACTIVE')",
    )
    .execute(tx_shared_w.conn())
    .await;
    let null_write_42501 = is_sqlstate(&null_write_err, "42501");
    tx_shared_w
        .rollback()
        .await
        .map_err(|e| format!("C07 rollback shared: {e}"))?;

    let mut tx_shared_own =
        TenantTx::begin(runtime_pool, TenantTxPrologue::write(mk_ctx("*", true)))
            .await
            .map_err(|e| format!("C07 tx_shared_own: {e}"))?;
    let own_write_ok = sqlx::query(
        "INSERT INTO public.authz_role (id, org_id, created_at, version, key, kind, title, status) \
         VALUES ('rol_01J00000000000000000000992', $1, 1000, 1, 'own_ok', 'custom', 'Own', 'ACTIVE')",
    )
    .bind(&seed.org_alpha)
    .execute(tx_shared_own.conn())
    .await
    .is_ok();
    tx_shared_own
        .rollback()
        .await
        .map_err(|e| format!("C07 rollback shared own: {e}"))?;

    // Verify `builtin.auditor` AND `external_auditor` are blocked with 42501 on writes
    let mut auditor_writes_blocked = true;
    for persona in ["builtin.auditor", "external_auditor"] {
        let mut aud_ctx = mk_ctx("*", false);
        aud_ctx.active_persona = persona.to_owned();
        let mut tx_aud = TenantTx::begin(runtime_pool, TenantTxPrologue::write(aud_ctx))
            .await
            .map_err(|e| format!("C07 tx_aud ({persona}): {e}"))?;
        let res = sqlx::query(
            "INSERT INTO public.ref_article \
             (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
             VALUES ('art_01J00000000000000000000995', $1, 1000, 'AudBad', 'audbad', TRUE, '/', FALSE, 'PNL_EXP', 'FULL')",
        )
        .bind(&seed.org_alpha)
        .execute(tx_aud.conn())
        .await;
        if !is_sqlstate(&res, "42501") {
            auditor_writes_blocked = false;
        }
        let _ = tx_aud.rollback().await;
    }

    let dir_empty_ok = docs_empty.contains(&seed.doc_alpha_nodir)
        && !docs_empty.contains(&seed.doc_alpha_dir1)
        && !docs_empty.contains(&seed.doc_alpha_dir2)
        && !docs_empty.contains(&seed.doc_beta_dir1);
    let monotonic_dir_ok = docs_empty.is_subset(&docs_dir1)
        && docs_dir1.is_subset(&docs_all)
        && docs_dir1.contains(&seed.doc_alpha_dir1)
        && !docs_dir1.contains(&seed.doc_alpha_dir2)
        && docs_all.contains(&seed.doc_alpha_dir2)
        && !docs_all.contains(&seed.doc_beta_dir1);
    let monotonic_sens_ok = arts_plain.contains(&seed.art_alpha_plain)
        && !arts_plain.contains(&seed.art_alpha_sens)
        && arts_all.contains(&seed.art_alpha_sens)
        && !arts_all.contains(&seed.art_beta_plain);
    let shared_roles_ok = visible_roles.contains(&seed.role_global)
        && visible_roles.contains(&seed.role_alpha)
        && !visible_roles.contains(&seed.role_beta)
        && null_write_42501
        && own_write_ok;

    let passed = dir_empty_ok
        && monotonic_dir_ok
        && monotonic_sens_ok
        && shared_roles_ok
        && auditor_writes_blocked;
    Ok(CatalogCheckResult {
        id: "C07".to_owned(),
        name: "RLS-allow >= PDP-allow monotonicity, empty-dir fail-closed, auditor write ban & shared_nullable_org"
            .to_owned(),
        passed,
        detail: format!(
            "dir_empty_ok={dir_empty_ok}, monotonic_dir_ok={monotonic_dir_ok}, monotonic_sens_ok={monotonic_sens_ok}, shared_roles_ok={shared_roles_ok}, auditor_writes_blocked={auditor_writes_blocked}"
        ),
    })
}

async fn verify_empty_guc_fail_closed(
    runtime_pool: &PgPool,
    seed: &RlsSeedIds,
) -> Result<CatalogCheckResult, String> {
    let mut tx = runtime_pool
        .begin()
        .await
        .map_err(|e| format!("C08 begin: {e}"))?;
    let guc_org: Option<String> = sqlx::query_scalar("SELECT public.app_org_id()")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("C08 app_org_id: {e}"))?;
    let cnt: i64 = sqlx::query_scalar("SELECT count(*) FROM public.ref_article")
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| format!("C08 select count: {e}"))?;
    let ins_res = sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
         VALUES ('art_01J00000000000000000000999', $1, 1000, 'Bad', 'bad', TRUE, '/', FALSE, 'PNL_EXP', 'FULL')",
    )
    .bind(&seed.org_alpha)
    .execute(&mut *tx)
    .await;
    let ins_42501 = is_sqlstate(&ins_res, "42501");
    let _ = tx.rollback().await;

    let passed = guc_org.is_none() && cnt == 0 && ins_42501;
    Ok(CatalogCheckResult {
        id: "C08".to_owned(),
        name: "Empty GUC returns NULL app_org_id, 0 rows on SELECT, and 42501 on INSERT".to_owned(),
        passed,
        detail: format!("guc_org={guc_org:?}, select_count={cnt}, insert_42501={ins_42501}"),
    })
}

/// Returns `true` iff a `sqlx` error is a PostgreSQL database error matching `expected_code`.
#[must_use]
pub fn is_sqlstate<T>(res: &Result<T, sqlx::Error>, expected_code: &str) -> bool {
    match res {
        Err(sqlx::Error::Database(db_err)) => db_err.code().as_deref() == Some(expected_code),
        _ => false,
    }
}
