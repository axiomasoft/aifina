//! Dual-DB integration tests (`PG 19.0` + `SQLite 3.54+ STRICT`) for `aifina-org` L0..L3
//! hierarchy (`core_organization`, `ref_direction`, `ext_identity_link`, `ext_identity_alias`).

use std::net::TcpListener;
use std::process::Command;
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use aifina_core::{OrgId, PartyId, PrefixedUlid, TenantId};
use aifina_org::{
    CoreOrganization, ExtIdentityAlias, ExtIdentityLink, ExternalSystem, OrgDomainError, OrgKind,
    PG19_HIERARCHY_DDL, RefDirection, SQLITE_STRICT_HIERARCHY_DDL, WriteFenceState,
    compute_hierarchy_path, rebase_subtree_path, reject_binary_uuid_as_prefixed_ulid,
    resolve_temporal_identity_across_merges, validate_non_overlapping_links,
};
use aifina_store_sqlite::rusqlite::Connection as SqliteConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const PG19_BOOTSTRAP_SQL: &str = include_str!(
    "../../../../../plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"
);

struct Pg19TestInstance {
    container_name: Option<String>,
    superuser_dsn: String,
    runtime_dsn: String,
}

impl Drop for Pg19TestInstance {
    fn drop(&mut self) {
        if let Some(name) = &self.container_name {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
    }
}

fn shared_pg19() -> Result<Arc<Pg19TestInstance>, String> {
    static CELL: OnceLock<Mutex<Weak<Pg19TestInstance>>> = OnceLock::new();
    let lock = CELL.get_or_init(|| Mutex::new(Weak::new()));
    let mut guard = lock
        .lock()
        .map_err(|_| "pg19 test mutex poisoned".to_owned())?;
    if let Some(existing) = guard.upgrade() {
        return Ok(existing);
    }

    if let (Ok(su_dsn), Ok(rt_dsn)) = (
        std::env::var("AIFINA_PG19_TEST_SUPERUSER_DSN"),
        std::env::var("AIFINA_PG19_TEST_RUNTIME_DSN"),
    ) {
        let inst = Arc::new(Pg19TestInstance {
            container_name: None,
            superuser_dsn: su_dsn,
            runtime_dsn: rt_dsn,
        });
        *guard = Arc::downgrade(&inst);
        return Ok(inst);
    }

    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);

    let cname = format!("aifina-org-pg19-{}", std::process::id());
    let _ = Command::new("docker").args(["rm", "-f", &cname]).output();

    let out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &cname,
            "-e",
            "POSTGRES_PASSWORD=aifina_test_pw",
            "-e",
            "POSTGRES_DB=aifina_org_test",
            "-p",
            &format!("127.0.0.1:{port}:5432"),
            "postgres:19.0-trixie",
            "postgres",
            "-c",
            "password_encryption=scram-sha-256",
            "-c",
            "timezone=UTC",
        ])
        .output()
        .map_err(|e| format!("failed to launch postgres:19.0-trixie docker: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "docker run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let probe = Command::new("docker")
            .args([
                "exec",
                &cname,
                "psql",
                "-U",
                "postgres",
                "-d",
                "aifina_org_test",
                "-c",
                "SELECT 1",
            ])
            .output();
        if matches!(probe, Ok(o) if o.status.success()) {
            // Confirm port is listening and past initdb restart
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
        }
        if Instant::now() >= deadline {
            let _ = Command::new("docker").args(["rm", "-f", &cname]).output();
            return Err("timed out waiting for pg19 test container".to_owned());
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let inst = Arc::new(Pg19TestInstance {
        container_name: Some(cname),
        superuser_dsn: format!(
            "postgres://postgres:aifina_test_pw@127.0.0.1:{port}/aifina_org_test"
        ),
        runtime_dsn: format!(
            "postgres://aifina_runtime:aifina_runtime_dev@127.0.0.1:{port}/aifina_org_test"
        ),
    });
    *guard = Arc::downgrade(&inst);
    Ok(inst)
}

async fn connect_pg(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

async fn apply_pg_statements(pool: &PgPool, sql: &str) -> Result<(), String> {
    sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(pool)
        .await
        .map_err(|e| format!("pg ddl failed: {e}"))?;
    Ok(())
}

async fn set_pg_org_gucs(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant_id: &str,
    org_id: &str,
    actor_id: &str,
) -> Result<(), String> {
    sqlx::query(
        "SELECT
            set_config('axioma.tenant_id', $1, true),
            set_config('axioma.org_id', $2, true),
            set_config('axioma.actor_id', $3, true),
            set_config('axioma.active_persona', 'chief_accountant', true),
            set_config('axioma.visible_direction_ids', '*', true),
            set_config('axioma.read_sensitive', 'true', true),
            set_config('axioma.sandbox', 'false', true),
            set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(tenant_id)
    .bind(org_id)
    .bind(actor_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn open_sqlite_strict_mem() -> Result<SqliteConnection, String> {
    let conn = SqliteConnection::open_in_memory().map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_STRICT_HIERARCHY_DDL)
        .map_err(|e| e.to_string())?;
    Ok(conn)
}

#[test]
fn domain_model_enforces_l0_l3_invariants_and_uuid_ban() -> Result<(), String> {
    let ten_id = TenantId::from_parts(1_775_000_000_000, 0, 1);
    let org_id = OrgId::from_parts(1_775_000_000_000, 0, 1);
    let other_org_id = OrgId::from_parts(1_775_000_000_000, 0, 2);

    // 1. VIRTUAL_ELIMINATION cannot have self_party_id
    let mut elim = CoreOrganization {
        id: org_id.clone(),
        tenant_account_id: Some(ten_id.clone()),
        org_kind: OrgKind::VirtualElimination,
        name: "Holding Elimination".to_owned(),
        country_jurisdiction_id: "jur_01J00000000000000000000001".to_owned(),
        functional_currency: "RUB".to_owned(),
        self_party_id: Some(PartyId::from_parts(1_775_000_000_000, 0, 1)),
        tax_registration_id: None,
        placement_epoch: 1,
        write_fence_state: WriteFenceState::Active,
        settings_jcs: "{}".to_owned(),
        period_locked_until: None,
        created_at_utc_ms: 1_775_000_000_000,
        deleted_at_utc_ms: None,
    };
    assert_eq!(
        elim.validate(),
        Err(OrgDomainError::VirtualEliminationHasPartyOrTaxId)
    );
    elim.self_party_id = None;
    elim.validate().map_err(|e| e.to_string())?;

    // Monotonic placement_epoch check
    assert!(matches!(
        elim.advance_placement_epoch(0),
        Err(OrgDomainError::PlacementEpochRollback { .. })
    ));
    elim.advance_placement_epoch(2).map_err(|e| e.to_string())?;
    assert_eq!(elim.placement_epoch, 2);

    // 2. Materialized path & cross-org parentage guard
    let root_id =
        PrefixedUlid::from_parts("dir", 1_775_000_000_000, 0, 10).map_err(|e| e.to_string())?;
    let child_id =
        PrefixedUlid::from_parts("dir", 1_775_000_000_000, 0, 11).map_err(|e| e.to_string())?;
    let root_path = compute_hierarchy_path(&org_id, None, &root_id).map_err(|e| e.to_string())?;
    let root_dir = RefDirection {
        id: root_id.clone(),
        org_id: org_id.clone(),
        parent_id: None,
        hierarchy_path: root_path.clone(),
        name: "HQ".to_owned(),
        name_sort_key: "hq".to_owned(),
        tax_sub_code: Some("770101001".to_owned()),
        territory_code: Some("45382000".to_owned()),
        is_active: true,
        created_at_utc_ms: 1_775_000_000_000,
    };
    root_dir.validate().map_err(|e| e.to_string())?;

    let cross_org_child = compute_hierarchy_path(&other_org_id, Some(&root_dir), &child_id);
    assert!(matches!(
        cross_org_child,
        Err(OrgDomainError::InvalidDirectionParentage(_))
    ));

    let child_path =
        compute_hierarchy_path(&org_id, Some(&root_dir), &child_id).map_err(|e| e.to_string())?;
    assert_eq!(
        child_path,
        format!(
            "/{}/{}/{}/",
            org_id.as_str(),
            root_id.as_str(),
            child_id.as_str()
        )
    );
    let rebased = rebase_subtree_path(&child_path, &root_path, &format!("/{}/", org_id.as_str()))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        rebased,
        format!("/{}/{}/", org_id.as_str(), child_id.as_str())
    );

    // 3. UUIDv7 cannot be cast to PrefixedUlid
    let err = reject_binary_uuid_as_prefixed_ulid("pty", "0195a0b4-5c20-7000-8000-000000000001");
    assert!(matches!(
        err,
        Err(OrgDomainError::BinaryUuidCastForbidden(_))
    ));

    // 4. Temporal identity lookup across merges
    let link_id =
        PrefixedUlid::from_parts("ext", 1_775_000_000_000, 0, 20).map_err(|e| e.to_string())?;
    let canonical_pty =
        PrefixedUlid::from_parts("pty", 1_775_000_000_000, 0, 21).map_err(|e| e.to_string())?;
    let link = ExtIdentityLink {
        id: link_id.clone(),
        org_id: org_id.clone(),
        external_system: ExternalSystem::Flexcrm,
        entity_kind: "counterparty".to_owned(),
        external_id: "0195a0b4-5c20-7000-8000-000000000001".to_owned(),
        external_bigint_id: None,
        internal_ulid: canonical_pty.clone(),
        valid_from: 1000,
        valid_to: None,
        superseded_by_link_id: None,
        created_at_utc_ms: 1000,
    };
    let alias = ExtIdentityAlias {
        id: PrefixedUlid::from_parts("ext", 1_775_000_000_000, 0, 22).map_err(|e| e.to_string())?,
        org_id: org_id.clone(),
        external_system: ExternalSystem::Flexcrm,
        entity_kind: "counterparty".to_owned(),
        alias_external_id: "0195a0b4-5c20-7000-8000-000000000099".to_owned(),
        canonical_link_id: link_id,
        canonical_internal_ulid: canonical_pty.clone(),
        merged_at_utc_ms: 2000,
        created_at_utc_ms: 2000,
    };

    assert_eq!(
        resolve_temporal_identity_across_merges(
            std::slice::from_ref(&link),
            std::slice::from_ref(&alias),
            &org_id,
            ExternalSystem::Flexcrm,
            "counterparty",
            "0195a0b4-5c20-7000-8000-000000000099",
            1500
        ),
        Ok(None)
    );
    assert_eq!(
        resolve_temporal_identity_across_merges(
            std::slice::from_ref(&link),
            &[alias],
            &org_id,
            ExternalSystem::Flexcrm,
            "counterparty",
            "0195a0b4-5c20-7000-8000-000000000099",
            2500
        ),
        Ok(Some(canonical_pty.clone()))
    );

    // Overlapping temporal links MUST fail closed (both in validator and in lookup!)
    let other_pty =
        PrefixedUlid::from_parts("pty", 1_775_000_000_000, 0, 29).map_err(|e| e.to_string())?;
    let overlap_link = ExtIdentityLink {
        id: PrefixedUlid::from_parts("ext", 1_775_000_000_000, 0, 23).map_err(|e| e.to_string())?,
        org_id: org_id.clone(),
        external_system: ExternalSystem::Flexcrm,
        entity_kind: "counterparty".to_owned(),
        external_id: "0195a0b4-5c20-7000-8000-000000000001".to_owned(),
        external_bigint_id: None,
        internal_ulid: other_pty,
        valid_from: 1500,
        valid_to: Some(2500),
        superseded_by_link_id: None,
        created_at_utc_ms: 1500,
    };
    assert!(matches!(
        validate_non_overlapping_links(&[link.clone(), overlap_link.clone()]),
        Err(OrgDomainError::OverlappingTemporalIdentity { .. })
    ));
    assert!(matches!(
        resolve_temporal_identity_across_merges(
            &[link, overlap_link],
            &[],
            &org_id,
            ExternalSystem::Flexcrm,
            "counterparty",
            "0195a0b4-5c20-7000-8000-000000000001",
            1800
        ),
        Err(OrgDomainError::OverlappingTemporalIdentity { .. })
    ));

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dual_db_pg19_and_sqlite_strict_hierarchy_parity() -> Result<(), String> {
    let ten_id = TenantId::from_parts(1_775_000_000_100, 0, 1);
    let org_a = OrgId::from_parts(1_775_000_000_100, 0, 1);
    let org_b = OrgId::from_parts(1_775_000_000_100, 0, 2);
    let org_elim = OrgId::from_parts(1_775_000_000_100, 0, 3);
    let actor_id = "usr_01J00000000000000000000001";

    let dir_root =
        PrefixedUlid::from_parts("dir", 1_775_000_000_100, 0, 1).map_err(|e| e.to_string())?;
    let dir_root_b =
        PrefixedUlid::from_parts("dir", 1_775_000_000_100, 0, 4).map_err(|e| e.to_string())?;
    let dir_child =
        PrefixedUlid::from_parts("dir", 1_775_000_000_100, 0, 2).map_err(|e| e.to_string())?;
    let dir_grandchild =
        PrefixedUlid::from_parts("dir", 1_775_000_000_100, 0, 5).map_err(|e| e.to_string())?;
    let dir_b_child =
        PrefixedUlid::from_parts("dir", 1_775_000_000_100, 0, 3).map_err(|e| e.to_string())?;

    let root_path = format!("/{}/{}/", org_a.as_str(), dir_root.as_str());
    let root_b_path = format!("/{}/{}/", org_a.as_str(), dir_root_b.as_str());
    let child_path = format!("{root_path}{}/", dir_child.as_str());
    let grandchild_path = format!("{child_path}{}/", dir_grandchild.as_str());

    let pty_canonical =
        PrefixedUlid::from_parts("pty", 1_775_000_000_100, 0, 10).map_err(|e| e.to_string())?;
    let pty_conflict =
        PrefixedUlid::from_parts("pty", 1_775_000_000_100, 0, 19).map_err(|e| e.to_string())?;
    let link_old_id =
        PrefixedUlid::from_parts("ext", 1_775_000_000_100, 0, 11).map_err(|e| e.to_string())?;
    let link_new_id =
        PrefixedUlid::from_parts("ext", 1_775_000_000_100, 0, 12).map_err(|e| e.to_string())?;
    let link_overlap_id =
        PrefixedUlid::from_parts("ext", 1_775_000_000_100, 0, 14).map_err(|e| e.to_string())?;
    let alias_id =
        PrefixedUlid::from_parts("ext", 1_775_000_000_100, 0, 13).map_err(|e| e.to_string())?;

    // =========================================================================
    // 1. SQLite 3.54+ STRICT verification
    // =========================================================================
    {
        let sq = open_sqlite_strict_mem()?;

        // Major 10: SQLite MUST reject invalid PrefixedUlid strings (punctuation, bad Crockford,
        // embedded NUL bytes, and valid-prefix + NUL + trailing junk!).
        for bad_id in [
            "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!",       // 30-char punctuation string
            "ORG_01J00000000000000000000001",       // uppercase prefix
            "org_81J00000000000000000000001",       // first body char > '7'
            "org_01I00000000000000000000001",       // forbidden Crockford letter 'I'
            "org_01L00000000000000000000001",       // forbidden Crockford letter 'L'
            "org_01O00000000000000000000001",       // forbidden Crockford letter 'O'
            "org_01U00000000000000000000001",       // forbidden Crockford letter 'U'
            "ab_01J00000000000000000000001",        // 2-char prefix
            "abcde_01J000000000000000000001",       // 5-char prefix
            "org_01J00000000000000000000001\0junk", // valid 30-byte ID + NUL + junk (35 bytes!)
            "orgs_01J00000000000000000000001\0junk", // valid 31-byte ID + NUL + junk (36 bytes!)
            "org_01J000000000000000000000\0A",      // 30-byte string with embedded NUL
            "org_01J00000000000000000000001\0",     // trailing NUL byte
        ] {
            let res = sq.execute(
                "INSERT INTO core_organization (id, created_at, name, country_jurisdiction_id, functional_currency)
                 VALUES (?1, 1000, 'Bad ID', 'jur_01J00000000000000000000001', 'RUB')",
                [bad_id],
            );
            assert!(
                res.is_err(),
                "SQLite must reject invalid PrefixedUlid `{bad_id:?}`"
            );
        }

        // Virtual elimination with self_party_id IS NOT NULL MUST fail CHECK
        let bad_elim = sq.execute(
            "INSERT INTO core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, self_party_id, org_kind, tenant_account_id)
             VALUES (?1, 1000, 'Bad Elim', 'jur_01J00000000000000000000001', 'RUB', 'pty_01J00000000000000000000001', 'VIRTUAL_ELIMINATION', ?2)",
            [org_elim.as_str(), ten_id.as_str()],
        );
        assert!(
            bad_elim.is_err(),
            "SQLite must reject VIRTUAL_ELIMINATION with self_party_id"
        );

        // Insert Org A, Org B, and valid VIRTUAL_ELIMINATION
        for (oid, kind, name) in [
            (org_a.as_str(), "LEGAL_ENTITY", "Org A"),
            (org_b.as_str(), "LEGAL_ENTITY", "Org B"),
            (org_elim.as_str(), "VIRTUAL_ELIMINATION", "Elim Entity"),
        ] {
            sq.execute(
                "INSERT INTO core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, self_party_id, org_kind, tenant_account_id)
                 VALUES (?1, 1000, ?2, 'jur_01J00000000000000000000001', 'RUB', NULL, ?3, ?4)",
                [oid, name, kind, ten_id.as_str()],
            )
            .map_err(|e| e.to_string())?;
        }

        // Insert 3-level tree: RootA -> Child -> Grandchild, plus RootB
        sq.execute(
            "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
             VALUES (?1, ?2, NULL, ?3, 'RootA', 'root_a', '770101001', '45382000', 1, 1000)",
            [dir_root.as_str(), org_a.as_str(), &root_path],
        )
        .map_err(|e| e.to_string())?;
        sq.execute(
            "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
             VALUES (?1, ?2, NULL, ?3, 'RootB', 'root_b', '770101003', '45382000', 1, 1000)",
            [dir_root_b.as_str(), org_a.as_str(), &root_b_path],
        )
        .map_err(|e| e.to_string())?;
        sq.execute(
            "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
             VALUES (?1, ?2, ?3, ?4, 'Child', 'child', '770101002', '45382000001', 1, 1000)",
            [dir_child.as_str(), org_a.as_str(), dir_root.as_str(), &child_path],
        )
        .map_err(|e| e.to_string())?;
        sq.execute(
            "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
             VALUES (?1, ?2, ?3, ?4, 'Grandchild', 'grandchild', '770101004', '45382000002', 1, 1000)",
            [dir_grandchild.as_str(), org_a.as_str(), dir_child.as_str(), &grandchild_path],
        )
        .map_err(|e| e.to_string())?;

        // Cross-org parentage MUST fail composite FK (org_id, parent_id)
        let cross_parent = sq.execute(
            "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, is_active, created_at)
             VALUES (?1, ?2, ?3, '/bad/', 'Cross', 'cross', 1, 1000)",
            [dir_b_child.as_str(), org_b.as_str(), dir_root.as_str()],
        );
        assert!(
            cross_parent.is_err(),
            "SQLite must reject cross-org parent_id"
        );

        // Major 10 (NUL-byte hardening on ref_direction, ext_identity_link, ext_identity_alias)
        let nul_dir_id = "dir_01J00000000000000000000099\0junk";
        assert!(
            sq.execute(
                "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, is_active, created_at)
                 VALUES (?1, ?2, NULL, ?3, 'NulDir', 'nul', 1, 1000)",
                [nul_dir_id, org_a.as_str(), &format!("/{}/{nul_dir_id}/", org_a.as_str())],
            )
            .is_err(),
            "SQLite must reject NUL+junk in ref_direction.id"
        );
        let dir_bad_kpp_id = "dir_01J00000000000000000000098";
        assert!(
            sq.execute(
                "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, is_active, created_at)
                 VALUES (?1, ?2, NULL, ?3, 'BadKpp', 'kpp', ?4, 1, 1000)",
                [
                    dir_bad_kpp_id,
                    org_a.as_str(),
                    &format!("/{}/{dir_bad_kpp_id}/", org_a.as_str()),
                    "770101001\0junk",
                ],
            )
            .is_err(),
            "SQLite must reject NUL+junk in ref_direction.kpp"
        );
        assert!(
            sq.execute(
                "INSERT INTO ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, oktmo, is_active, created_at)
                 VALUES (?1, ?2, NULL, ?3, 'BadOktmo', 'oktmo', ?4, 1, 1000)",
                [
                    dir_bad_kpp_id,
                    org_a.as_str(),
                    &format!("/{}/{dir_bad_kpp_id}/", org_a.as_str()),
                    "45382000\0junk",
                ],
            )
            .is_err(),
            "SQLite must reject NUL+junk in ref_direction.oktmo"
        );
        assert!(
            sq.execute(
                "INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, created_at)
                 VALUES (?1, ?2, 'FLEXCRM', 'counterparty', 'ext-nul', ?3, 1, 1)",
                [
                    "ext_01J00000000000000000000099\0junk",
                    org_a.as_str(),
                    pty_canonical.as_str(),
                ],
            )
            .is_err(),
            "SQLite must reject NUL+junk in ext_identity_link.id"
        );
        assert!(
            sq.execute(
                "INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, created_at)
                 VALUES (?1, ?2, 'FLEXCRM', 'counterparty', 'ext-nul-2', ?3, 1, 1)",
                [
                    "ext_01J00000000000000000000097",
                    org_a.as_str(),
                    "pty_01J00000000000000000000099\0junk",
                ],
            )
            .is_err(),
            "SQLite must reject NUL+junk in ext_identity_link.internal_ulid"
        );

        // Major 8: Moving `Child` under `RootB` MUST automatically cascade `hierarchy_path` to `Grandchild`!
        sq.execute(
            "UPDATE ref_direction SET parent_id = ?1 WHERE id = ?2",
            [dir_root_b.as_str(), dir_child.as_str()],
        )
        .map_err(|e| e.to_string())?;
        let child_after_move: String = sq
            .query_row(
                "SELECT hierarchy_path FROM ref_direction WHERE id = ?1",
                [dir_child.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let grandchild_after_move: String = sq
            .query_row(
                "SELECT hierarchy_path FROM ref_direction WHERE id = ?1",
                [dir_grandchild.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let expected_moved_child = format!("{root_b_path}{}/", dir_child.as_str());
        let expected_moved_grandchild =
            format!("{expected_moved_child}{}/", dir_grandchild.as_str());
        assert_eq!(child_after_move, expected_moved_child);
        assert_eq!(
            grandchild_after_move, expected_moved_grandchild,
            "SQLite moving parent MUST rebase descendant hierarchy_path automatically"
        );

        // Cycle move (moving `Child` under its own descendant `Grandchild`) MUST fail!
        let cycle_res = sq.execute(
            "UPDATE ref_direction SET parent_id = ?1 WHERE id = ?2",
            [dir_grandchild.as_str(), dir_child.as_str()],
        );
        assert!(
            cycle_res.is_err(),
            "SQLite must reject moving direction under its own descendant"
        );

        // Move `Child` back to root (NULL), verify BOTH Child and Grandchild rebase
        sq.execute(
            "UPDATE ref_direction SET parent_id = NULL WHERE id = ?1",
            [dir_child.as_str()],
        )
        .map_err(|e| e.to_string())?;
        let gc_under_root: String = sq
            .query_row(
                "SELECT hierarchy_path FROM ref_direction WHERE id = ?1",
                [dir_grandchild.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(
            gc_under_root,
            format!(
                "/{}/{}/{}/",
                org_a.as_str(),
                dir_child.as_str(),
                dir_grandchild.as_str()
            )
        );

        // Move `Child` back under `RootA`
        sq.execute(
            "UPDATE ref_direction SET parent_id = ?1 WHERE id = ?2",
            [dir_root.as_str(), dir_child.as_str()],
        )
        .map_err(|e| e.to_string())?;

        // ON DELETE RESTRICT must block deleting parent with child
        let del_parent = sq.execute(
            "DELETE FROM ref_direction WHERE id = ?1",
            [dir_root.as_str()],
        );
        assert!(
            del_parent.is_err(),
            "SQLite ON DELETE RESTRICT must block parent deletion"
        );

        // Deleting leaf -> child -> roots succeeds
        for id in [
            dir_grandchild.as_str(),
            dir_child.as_str(),
            dir_root.as_str(),
            dir_root_b.as_str(),
        ] {
            sq.execute("DELETE FROM ref_direction WHERE id = ?1", [id])
                .map_err(|e| e.to_string())?;
        }

        // Temporal identity + merge alias lookup
        sq.execute(
            "INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
             VALUES (?1, ?2, 'FLEXCRM', 'counterparty', 'crm-uuid-new', ?3, 200, NULL, NULL, 200)",
            [link_new_id.as_str(), org_a.as_str(), pty_canonical.as_str()],
        )
        .map_err(|e| e.to_string())?;
        sq.execute(
            "INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
             VALUES (?1, ?2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', ?3, 100, 200, ?4, 100)",
            [link_old_id.as_str(), org_a.as_str(), pty_canonical.as_str(), link_new_id.as_str()],
        )
        .map_err(|e| e.to_string())?;

        // Major 9: Overlapping validity window for SAME external_id MUST be rejected in SQLite!
        let sq_overlap = sq.execute(
            "INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
             VALUES (?1, ?2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', ?3, 150, 250, NULL, 150)",
            [link_overlap_id.as_str(), org_a.as_str(), pty_conflict.as_str()],
        );
        assert!(
            sq_overlap.is_err(),
            "SQLite must reject overlapping temporal validity windows for the same external_id"
        );
        // Non-overlapping adjacent window [200, 300) for same external_id is valid (and unique active still enforced)
        let sq_open_superseded = sq.execute(
            "INSERT INTO ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
             VALUES (?1, ?2, 'FLEXCRM', 'counterparty', 'crm-uuid-open-sup', ?3, 100, NULL, ?4, 100)",
            [link_overlap_id.as_str(), org_a.as_str(), pty_conflict.as_str(), link_new_id.as_str()],
        );
        assert!(
            sq_open_superseded.is_err(),
            "SQLite must reject superseded link without finite valid_to"
        );

        sq.execute(
            "INSERT INTO ext_identity_alias (id, org_id, external_system, entity_kind, alias_external_id, canonical_link_id, canonical_internal_ulid, merged_at, created_at)
             VALUES (?1, ?2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', ?3, ?4, 200, 200)",
            [alias_id.as_str(), org_a.as_str(), link_new_id.as_str(), pty_canonical.as_str()],
        )
        .map_err(|e| e.to_string())?;

        let resolved_sq: String = sq
            .query_row(
                "SELECT COALESCE(
                    (SELECT internal_ulid FROM ext_identity_link
                     WHERE org_id = ?1 AND external_system = 'FLEXCRM' AND entity_kind = 'counterparty'
                       AND external_id = 'crm-uuid-old' AND valid_from <= ?2 AND (valid_to IS NULL OR ?2 < valid_to)),
                    (SELECT canonical_internal_ulid FROM ext_identity_alias
                     WHERE org_id = ?1 AND external_system = 'FLEXCRM' AND entity_kind = 'counterparty'
                       AND alias_external_id = 'crm-uuid-old' AND ?2 >= merged_at)
                 )",
                aifina_store_sqlite::rusqlite::params![org_a.as_str(), 250i64],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(resolved_sq, pty_canonical.as_str());
    }

    // =========================================================================
    // 2. PostgreSQL 19.0 verification (live cluster / ephemeral docker PG 19)
    // =========================================================================
    {
        let pg_inst = shared_pg19()?;
        let su_pool = connect_pg(&pg_inst.superuser_dsn).await?;
        apply_pg_statements(&su_pool, CLUSTER_INIT_SQL).await?;
        apply_pg_statements(
            &su_pool,
            "ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_runtime_dev';",
        )
        .await?;
        apply_pg_statements(&su_pool, PG19_BOOTSTRAP_SQL).await?;
        apply_pg_statements(
            &su_pool,
            "INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
             VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
             ON CONFLICT (code) DO NOTHING;",
        )
        .await?;
        apply_pg_statements(&su_pool, PG19_HIERARCHY_DDL).await?;
        apply_pg_statements(
            &su_pool,
            "CALL axioma.install_paired_force_rls('public', 'ref_direction', 'org_id', NULL, NULL, FALSE, TRUE, FALSE);",
        )
        .await?;

        let rt_pool = connect_pg(&pg_inst.runtime_dsn).await?;

        // Test Virtual Elimination constraint in PG 19
        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_elim.as_str(), actor_id).await?;
            let bad_elim = sqlx::query(
                "INSERT INTO public.core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, self_party_id, org_kind, tenant_account_id)
                 VALUES ($1, 1000, 'Bad Elim', 'jur_01J00000000000000000000001', 'RUB', 'pty_01J00000000000000000000001', 'VIRTUAL_ELIMINATION', $2)",
            )
            .bind(org_elim.as_str())
            .bind(ten_id.as_str())
            .execute(&mut *tx)
            .await;
            assert!(
                bad_elim.is_err(),
                "PG 19 must reject VIRTUAL_ELIMINATION with self_party_id"
            );
            tx.rollback().await.map_err(|e| e.to_string())?;
        }

        // Insert Org A & Org B & valid Elim
        for (oid, kind, name) in [
            (org_a.as_str(), "LEGAL_ENTITY", "Org A"),
            (org_b.as_str(), "LEGAL_ENTITY", "Org B"),
            (org_elim.as_str(), "VIRTUAL_ELIMINATION", "Elim Entity"),
        ] {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), oid, actor_id).await?;
            sqlx::query(
                "INSERT INTO public.core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, self_party_id, org_kind, tenant_account_id)
                 VALUES ($1, 1000, $2, 'jur_01J00000000000000000000001', 'RUB', NULL, $3, $4)",
            )
            .bind(oid)
            .bind(name)
            .bind(kind)
            .bind(ten_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
        }

        // Insert 3-level tree in PG 19: RootA -> Child -> Grandchild, plus RootB
        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
            sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, NULL, $3, 'RootA', 'root_a', '770101001', '45382000', TRUE, 1000)",
            )
            .bind(dir_root.as_str())
            .bind(org_a.as_str())
            .bind(&root_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

            sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, NULL, $3, 'RootB', 'root_b', '770101003', '45382000', TRUE, 1000)",
            )
            .bind(dir_root_b.as_str())
            .bind(org_a.as_str())
            .bind(&root_b_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

            sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, $3, $4, 'Child', 'child', '770101002', '45382000001', TRUE, 1000)",
            )
            .bind(dir_child.as_str())
            .bind(org_a.as_str())
            .bind(dir_root.as_str())
            .bind(&child_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

            sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, $3, $4, 'Grandchild', 'grandchild', '770101004', '45382000002', TRUE, 1000)",
            )
            .bind(dir_grandchild.as_str())
            .bind(org_a.as_str())
            .bind(dir_child.as_str())
            .bind(&grandchild_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
        }

        // Cross-org parentage under Org B MUST fail
        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_b.as_str(), actor_id).await?;
            let cross = sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, is_active, created_at)
                 VALUES ($1, $2, $3, '/bad/', 'Cross', 'cross', TRUE, 1000)",
            )
            .bind(dir_b_child.as_str())
            .bind(org_b.as_str())
            .bind(dir_root.as_str())
            .execute(&mut *tx)
            .await;
            assert!(cross.is_err(), "PG 19 must reject cross-org parent_id");
            tx.rollback().await.map_err(|e| e.to_string())?;
        }

        // Major 8: Moving `Child` under `RootB` in PG 19 MUST rebase BOTH `Child` and `Grandchild`!
        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
            sqlx::query("UPDATE public.ref_direction SET parent_id = $1 WHERE id = $2")
                .bind(dir_root_b.as_str())
                .bind(dir_child.as_str())
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;

            let pg_child_path: String =
                sqlx::query_scalar("SELECT hierarchy_path FROM public.ref_direction WHERE id = $1")
                    .bind(dir_child.as_str())
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            let pg_gc_path: String =
                sqlx::query_scalar("SELECT hierarchy_path FROM public.ref_direction WHERE id = $1")
                    .bind(dir_grandchild.as_str())
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            let expected_moved_child = format!("{root_b_path}{}/", dir_child.as_str());
            let expected_moved_gc = format!("{expected_moved_child}{}/", dir_grandchild.as_str());
            assert_eq!(pg_child_path, expected_moved_child);
            assert_eq!(
                pg_gc_path, expected_moved_gc,
                "PG 19 moving parent MUST rebase descendant hierarchy_path automatically"
            );

            // Cycle move MUST be rejected
            let pg_cycle =
                sqlx::query("UPDATE public.ref_direction SET parent_id = $1 WHERE id = $2")
                    .bind(dir_grandchild.as_str())
                    .bind(dir_child.as_str())
                    .execute(&mut *tx)
                    .await;
            assert!(
                pg_cycle.is_err(),
                "PG 19 must reject moving direction under its own descendant"
            );
            tx.rollback().await.map_err(|e| e.to_string())?;
        }

        // Verify ON DELETE RESTRICT and cleanup
        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
            let del_parent = sqlx::query("DELETE FROM public.ref_direction WHERE id = $1")
                .bind(dir_root.as_str())
                .execute(&mut *tx)
                .await;
            assert!(
                del_parent.is_err(),
                "PG 19 ON DELETE RESTRICT must block parent deletion"
            );
            tx.rollback().await.map_err(|e| e.to_string())?;
        }

        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
            for id in [
                dir_grandchild.as_str(),
                dir_child.as_str(),
                dir_root.as_str(),
                dir_root_b.as_str(),
            ] {
                sqlx::query("DELETE FROM public.ref_direction WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            tx.commit().await.map_err(|e| e.to_string())?;
        }

        // Temporal identity + merge alias lookup + Major 9 overlap rejection in PG 19
        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
            sqlx::query(
                "INSERT INTO public.ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', $3, 100, 200, $4, 100)",
            )
            .bind(link_old_id.as_str())
            .bind(org_a.as_str())
            .bind(pty_canonical.as_str())
            .bind(link_new_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            sqlx::query(
                "INSERT INTO public.ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-new', $3, 200, NULL, NULL, 200)",
            )
            .bind(link_new_id.as_str())
            .bind(org_a.as_str())
            .bind(pty_canonical.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            sqlx::query(
                "INSERT INTO public.ext_identity_alias (id, org_id, external_system, entity_kind, alias_external_id, canonical_link_id, canonical_internal_ulid, merged_at, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', $3, $4, 200, 200)",
            )
            .bind(alias_id.as_str())
            .bind(org_a.as_str())
            .bind(link_new_id.as_str())
            .bind(pty_canonical.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
        }

        // Major 9: Overlapping validity window in PG 19 MUST fail GiST EXCLUDE constraint!
        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
            let pg_overlap = sqlx::query(
                "INSERT INTO public.ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', $3, 150, 250, NULL, 150)",
            )
            .bind(link_overlap_id.as_str())
            .bind(org_a.as_str())
            .bind(pty_conflict.as_str())
            .execute(&mut *tx)
            .await;
            assert!(
                pg_overlap.is_err(),
                "PG 19 GiST EXCLUDE constraint must reject overlapping temporal validity windows"
            );
            tx.rollback().await.map_err(|e| e.to_string())?;
        }

        {
            let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
            set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
            let row = sqlx::query(
                "SELECT COALESCE(
                    (SELECT internal_ulid FROM public.ext_identity_link
                     WHERE org_id = $1 AND external_system = 'FLEXCRM' AND entity_kind = 'counterparty'
                       AND external_id = 'crm-uuid-old' AND valid_from <= $2 AND (valid_to IS NULL OR $2 < valid_to)),
                    (SELECT canonical_internal_ulid FROM public.ext_identity_alias
                     WHERE org_id = $1 AND external_system = 'FLEXCRM' AND entity_kind = 'counterparty'
                       AND alias_external_id = 'crm-uuid-old' AND $2 >= merged_at)
                 ) AS resolved",
            )
            .bind(org_a.as_str())
            .bind(250i64)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            let resolved_pg: String = row.get("resolved");
            assert_eq!(resolved_pg, pty_canonical.as_str());
            tx.commit().await.map_err(|e| e.to_string())?;
        }
    }

    Ok(())
}
