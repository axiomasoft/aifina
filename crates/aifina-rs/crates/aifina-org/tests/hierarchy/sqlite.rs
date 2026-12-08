use super::*;

#[test]
fn sqlite_strict_hierarchy() -> Result<(), String> {
    let Hierarchy {
        ten_id,
        org_a,
        org_b,
        org_elim,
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
        ..
    } = Hierarchy::new()?;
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
    let expected_moved_grandchild = format!("{expected_moved_child}{}/", dir_grandchild.as_str());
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

    Ok(())
}
