//! Dual-DB integration tests (`PG 19.0` + `SQLite 3.54+ STRICT`) for `aifina-org` L0..L3
//! hierarchy (`core_organization`, `ref_direction`, `ext_identity_link`, `ext_identity_alias`).

use std::str::FromStr;

use aifina_core::{OrgId, PartyId, PrefixedUlid, TenantId};
use aifina_org::{
    CoreOrganization, ExtIdentityAlias, ExtIdentityLink, ExternalSystemCode, OrgDomainError,
    OrgKind, PG19_HIERARCHY_DDL, RefDirection, SQLITE_STRICT_HIERARCHY_DDL, WriteFenceState,
    compute_hierarchy_path, rebase_subtree_path, reject_binary_uuid_as_prefixed_ulid,
    resolve_temporal_identity_across_merges, validate_non_overlapping_links,
};
use aifina_store_sqlite::rusqlite::Connection as SqliteConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const PG19_BOOTSTRAP_SQL: &str = include_str!(
    "../../../plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"
);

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
    // erp-sdk v2: the prefixes are the moved node's old and new paths, so a subtree moves
    // with its own node as the last segment; collapsing into the bare org root is invalid.
    let other_root_id =
        PrefixedUlid::from_parts("dir", 1_775_000_000_000, 0, 12).map_err(|e| e.to_string())?;
    let grandchild_id =
        PrefixedUlid::from_parts("dir", 1_775_000_000_000, 0, 13).map_err(|e| e.to_string())?;
    let org_s = org_id.as_str();
    let grandchild_path = format!("{child_path}{}/", grandchild_id.as_str());
    let moved_child = format!("/{org_s}/{}/{}/", other_root_id.as_str(), child_id.as_str());
    let rebased = rebase_subtree_path(&grandchild_path, &child_path, &moved_child)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        rebased,
        format!(
            "/{org_s}/{}/{}/{}/",
            other_root_id.as_str(),
            child_id.as_str(),
            grandchild_id.as_str()
        )
    );
    assert!(rebase_subtree_path(&child_path, &root_path, &format!("/{org_s}/")).is_err());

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
    let system = ExternalSystemCode::parse("EXT_CRM").map_err(|e| e.to_string())?;
    let link = ExtIdentityLink {
        id: link_id.clone(),
        org_id: org_id.clone(),
        external_system: system.clone(),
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
        external_system: system.clone(),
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
            &system,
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
            &system,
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
        external_system: system.clone(),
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
            &system,
            "counterparty",
            "0195a0b4-5c20-7000-8000-000000000001",
            1800
        ),
        Err(OrgDomainError::OverlappingTemporalIdentity { .. })
    ));

    Ok(())
}

#[path = "hierarchy/postgres.rs"]
mod postgres;
#[path = "support/postgres.rs"]
mod postgres_host;
#[path = "hierarchy/sqlite.rs"]
mod sqlite;

struct Hierarchy {
    ten_id: TenantId,
    org_a: OrgId,
    org_b: OrgId,
    org_elim: OrgId,
    actor_id: &'static str,
    dir_root: PrefixedUlid,
    dir_root_b: PrefixedUlid,
    dir_child: PrefixedUlid,
    dir_grandchild: PrefixedUlid,
    dir_b_child: PrefixedUlid,
    root_path: String,
    root_b_path: String,
    child_path: String,
    grandchild_path: String,
    pty_canonical: PrefixedUlid,
    pty_conflict: PrefixedUlid,
    link_old_id: PrefixedUlid,
    link_new_id: PrefixedUlid,
    link_overlap_id: PrefixedUlid,
    alias_id: PrefixedUlid,
}

impl Hierarchy {
    fn new() -> Result<Self, String> {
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

        Ok(Self {
            ten_id,
            org_a,
            org_b,
            org_elim,
            actor_id,
            dir_root,
            dir_root_b,
            dir_child,
            dir_grandchild,
            dir_b_child,
            root_path,
            root_b_path,
            child_path,
            grandchild_path,
            pty_canonical,
            pty_conflict,
            link_old_id,
            link_new_id,
            link_overlap_id,
            alias_id,
        })
    }
}
