//! SQLite 3.54 STRICT upgrade migration (pre-P3.2 baseline -> book_scope uniqueness with conflict
//! rollback) and direct SQL trigger / FK / WORM / collision guard checks (`PRAGMA foreign_keys=ON`).

use std::collections::BTreeMap;

use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, SessionId,
    TenantCtx, TenantId, domain::temporal::TemporalSlice,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::dimensions::{ExtraDimTypeCode, canonicalize_extra_dimensions};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use aifina_store_sqlite::adapters::coa::{SqliteCoaRepository, apply_coa_dimensions_migration};
use aifina_store_sqlite::rusqlite::Connection;

const LEGACY_PRE_P32_SQLITE_DDL: &str = r#"
PRAGMA foreign_keys = ON;
CREATE TABLE fin_account (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    created_at INTEGER NOT NULL,
    code TEXT NOT NULL COLLATE BINARY,
    kind TEXT NOT NULL COLLATE BINARY,
    currency TEXT NOT NULL COLLATE BINARY,
    opened_on TEXT NOT NULL COLLATE BINARY,
    closed_on TEXT COLLATE BINARY,
    PRIMARY KEY (org_id, id)
) STRICT;
CREATE UNIQUE INDEX fin_account_org_code_uq ON fin_account (org_id, code);
CREATE TABLE fin_account_version (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    created_at INTEGER NOT NULL,
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31),
    code TEXT NOT NULL COLLATE BINARY,
    account_class TEXT NOT NULL COLLATE BINARY CHECK (account_class IN ('balance', 'off_balance')),
    account_kind TEXT NOT NULL COLLATE BINARY,
    is_postable INTEGER NOT NULL CHECK (is_postable IN (0, 1)),
    name_i18n TEXT NOT NULL CHECK (json_valid(name_i18n) = 1),
    parent_path TEXT NOT NULL COLLATE BINARY,
    valid_from TEXT NOT NULL COLLATE BINARY,
    valid_to TEXT COLLATE BINARY,
    recorded_at INTEGER NOT NULL,
    superseded_by_id TEXT COLLATE BINARY,
    superseded_at INTEGER,
    PRIMARY KEY (org_id, id),
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES fin_account_version (org_id, id) DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE TRIGGER trg_sqlite_fin_account_version_no_overlap BEFORE INSERT ON fin_account_version FOR EACH ROW WHEN NEW.superseded_by_id IS NULL BEGIN
    SELECT CASE WHEN EXISTS (
        SELECT 1 FROM fin_account_version e
        WHERE e.org_id = NEW.org_id AND e.account_id = NEW.account_id AND e.superseded_by_id IS NULL
          AND (e.valid_to IS NULL OR NEW.valid_from < e.valid_to)
          AND (NEW.valid_to IS NULL OR e.valid_from < NEW.valid_to)
    ) THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01') END;
END;
CREATE TABLE party_party (org_id TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (org_id, id)) STRICT;
CREATE TABLE cat_contract (org_id TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (org_id, id)) STRICT;
CREATE TABLE ref_direction (org_id TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (org_id, id)) STRICT;
CREATE TABLE ref_article (org_id TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (org_id, id)) STRICT;
CREATE TABLE fin_journal_line (
    id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    party_id TEXT,
    direction_id TEXT,
    article_id TEXT,
    PRIMARY KEY (org_id, id)
) STRICT;
CREATE INDEX fin_journal_line_org_idx ON fin_journal_line (org_id, id);
CREATE TRIGGER trg_sqlite_worm_fin_journal_line_upd BEFORE UPDATE ON fin_journal_line BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER trg_sqlite_worm_fin_journal_line_del BEFORE DELETE ON fin_journal_line BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
"#;

pub(super) async fn exercise() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let db_path = tmp.path().join("legacy_upgrade.sqlite");
    let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
    conn.execute_batch(LEGACY_PRE_P32_SQLITE_DDL)
        .map_err(|e| e.to_string())?;

    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let legacy_acc = AccountId::generate();
    let legacy_ver = PrefixedUlid::generate("acv").map_err(|e| e.to_string())?;
    let bad_ver = PrefixedUlid::generate("acv").map_err(|e| e.to_string())?;

    conn.execute(
        "INSERT INTO fin_account (id, org_id, created_at, code, kind, currency, opened_on)
         VALUES (?1, ?2, 1000, 'M.CASH', 'active', 'USD', '2025-01-01')",
        aifina_store_sqlite::rusqlite::params![legacy_acc.as_str(), org_a.as_str()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, valid_to, recorded_at)
         VALUES (?1, ?2, 1000, ?3, 'M.CASH', 'balance', 'active', 1, '{\"en\":\"Cash\"}', '/', '2025-01-01', '2026-01-01', 1000)",
        aifina_store_sqlite::rusqlite::params![legacy_ver.as_str(), org_a.as_str(), legacy_acc.as_str()],
    )
    .map_err(|e| e.to_string())?;
    // Conflict row: mismatched code on fin_account_version!
    conn.execute(
        "INSERT INTO fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
         VALUES (?1, ?2, 1001, ?3, 'M.BAD', 'balance', 'active', 1, '{\"en\":\"Bad\"}', '/', '2026-01-01', 1001)",
        aifina_store_sqlite::rusqlite::params![bad_ver.as_str(), org_a.as_str(), legacy_acc.as_str()],
    )
    .map_err(|e| e.to_string())?;

    // 1. Conflict aborts migration BEFORE switching uniqueness!
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let conflict_res = apply_coa_dimensions_migration(&conn);
    conn.execute_batch("ROLLBACK;").map_err(|e| e.to_string())?;
    assert!(conflict_res.is_err(), "conflict must abort SQLite upgrade");
    let has_old_idx: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'fin_account_org_code_uq'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        has_old_idx, 1,
        "old unique index must remain intact on rollback"
    );

    // 2. Fix conflict, run PRODUCTION upgrade entry point (NO manual book map!) -> M.CASH gets MGMT!
    conn.execute(
        "DELETE FROM fin_account_version WHERE id = ?1",
        aifina_store_sqlite::rusqlite::params![bad_ver.as_str()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    apply_coa_dimensions_migration(&conn).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;

    let (kept_id, kept_scope): (String, String) = conn
        .query_row(
            "SELECT id, book_scope FROM fin_account WHERE org_id = ?1 AND code = 'M.CASH'",
            aifina_store_sqlite::rusqlite::params![org_a.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(kept_id, legacy_acc.as_str());
    assert_eq!(kept_scope, "MGMT");

    // Verify PRAGMA foreign_key_list(fin_journal_line) carries all 5 composite ON DELETE RESTRICT FKs!
    let fk_tables: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT \"table\" FROM pragma_foreign_key_list('fin_journal_line')
                 WHERE on_delete = 'RESTRICT' ORDER BY \"table\" ASC;",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    assert_eq!(
        fk_tables,
        vec![
            "cat_contract",
            "fin_dimension_set",
            "party_party",
            "ref_article",
            "ref_direction"
        ],
        "SQLite upgrade must install all composite ON DELETE RESTRICT FKs on fin_journal_line"
    );

    // Verify ON DELETE RESTRICT actually prevents deleting a referenced party_party row!
    let own_party = PrefixedUlid::generate("pty").map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO party_party (org_id, id) VALUES (?1, ?2)",
        aifina_store_sqlite::rusqlite::params![org_a.as_str(), own_party.as_str()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_journal_line (id, org_id, party_id) VALUES (?1, ?2, ?3)",
        aifina_store_sqlite::rusqlite::params![
            PrefixedUlid::generate("jln")
                .map_err(|e| e.to_string())?
                .as_str(),
            org_a.as_str(),
            own_party.as_str()
        ],
    )
    .map_err(|e| e.to_string())?;
    assert!(
        conn.execute(
            "DELETE FROM party_party WHERE org_id = ?1 AND id = ?2",
            aifina_store_sqlite::rusqlite::params![org_a.as_str(), own_party.as_str()],
        )
        .is_err(),
        "ON DELETE RESTRICT composite FK must block deleting referenced party"
    );
    // Preserved index & WORM triggers survive fin_journal_line rebuild, and second migration is idempotent!
    let preserved_objs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE tbl_name = 'fin_journal_line'
             AND name IN ('fin_journal_line_org_idx', 'trg_sqlite_worm_fin_journal_line_upd', 'trg_sqlite_worm_fin_journal_line_del')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        preserved_objs, 3,
        "rebuild must preserve indexes & WORM triggers"
    );
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    apply_coa_dimensions_migration(&conn).map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;

    // 3. Direct SQLite guard checks under PRAGMA foreign_keys = ON:
    // 3a. Fake bridge '000.FAKE' rejected.
    let fake_acc = AccountId::generate();
    conn.execute(
        "INSERT INTO fin_account (id, org_id, created_at, code, book_scope, kind, currency, opened_on)
         VALUES (?1, ?2, 1000, '000.FAKE', 'RSBU', 'off_balance_bridge', 'RUB', '2026-01-01')",
        aifina_store_sqlite::rusqlite::params![fake_acc.as_str(), org_a.as_str()],
    )
    .map_err(|e| e.to_string())?;
    assert!(
        conn.execute(
            "INSERT INTO fin_account_version
             (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
             VALUES (?1, ?2, 1000, ?3, '000.FAKE', 'off_balance', 'off_balance_bridge', 1, '{\"en\":\"Fake\"}', '/', '2026-01-01', 1000)",
            aifina_store_sqlite::rusqlite::params![PrefixedUlid::generate("acv").map_err(|e| e.to_string())?.as_str(), org_a.as_str(), fake_acc.as_str()],
        )
        .is_err(),
        "000.FAKE bridge must be rejected"
    );

    // 3b. Overlap, wrong identity-code link, and double supersede rejected.
    assert!(
        conn.execute(
            "INSERT INTO fin_account_version
             (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
             VALUES (?1, ?2, 2000, ?3, 'M.CASH', 'balance', 'active', 1, '{\"en\":\"Overlap\"}', '/', '2025-06-01', 2000)",
            aifina_store_sqlite::rusqlite::params![PrefixedUlid::generate("acv").map_err(|e| e.to_string())?.as_str(), org_a.as_str(), legacy_acc.as_str()],
        )
        .is_err(),
        "overlapping slice must fail ERR_TEMPORAL_OVERLAP"
    );
    assert!(
        conn.execute(
            "INSERT INTO fin_account_version
             (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
             VALUES (?1, ?2, 2000, ?3, 'M.WRONG', 'balance', 'active', 1, '{\"en\":\"Wrong\"}', '/', '2026-06-01', 2000)",
            aifina_store_sqlite::rusqlite::params![PrefixedUlid::generate("acv").map_err(|e| e.to_string())?.as_str(), org_a.as_str(), legacy_acc.as_str()],
        )
        .is_err(),
        "mismatched account code must fail ERR_ACCOUNT_IDENTITY_MISMATCH"
    );
    let next_ver = PrefixedUlid::generate("acv").map_err(|e| e.to_string())?;
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE fin_account_version SET superseded_by_id = ?1, superseded_at = 3000 WHERE org_id = ?2 AND id = ?3",
        aifina_store_sqlite::rusqlite::params![next_ver.as_str(), org_a.as_str(), legacy_ver.as_str()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
         VALUES (?1, ?2, 3000, ?3, 'M.CASH', 'balance', 'active', 1, '{\"en\":\"Cash v2\"}', '/', '2026-01-01', 3000)",
        aifina_store_sqlite::rusqlite::params![next_ver.as_str(), org_a.as_str(), legacy_acc.as_str()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
    assert!(
        conn.execute(
            "UPDATE fin_account_version SET superseded_at = 4000 WHERE org_id = ?1 AND id = ?2",
            aifina_store_sqlite::rusqlite::params![org_a.as_str(), legacy_ver.as_str()],
        )
        .is_err(),
        "second supersede must fail ERR_TEMPORAL_UPDATE_FORBIDDEN"
    );

    // 3c. dim_count = 17, WORM immutability, foreign hot-slot FK, and byte-mismatch collision rollback.
    assert!(
        conn.execute(
            "INSERT INTO fin_dimension_set (id, org_id, created_at, canonical_blake3_hex, dims_jcs, dim_count)
             VALUES (?1, ?2, 1000, ?3, '{}', 17)",
            aifina_store_sqlite::rusqlite::params![
                PrefixedUlid::generate("dim").map_err(|e| e.to_string())?.as_str(),
                org_a.as_str(),
                "a".repeat(64)
            ],
        )
        .is_err(),
        "dim_count = 17 must fail CHECK"
    );
    let foreign_party = PrefixedUlid::generate("pty").map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO party_party (org_id, id) VALUES (?1, ?2)",
        aifina_store_sqlite::rusqlite::params![org_b.as_str(), foreign_party.as_str()],
    )
    .map_err(|e| e.to_string())?;
    assert!(
        conn.execute(
            "INSERT INTO fin_journal_line (id, org_id, party_id) VALUES (?1, ?2, ?3)",
            aifina_store_sqlite::rusqlite::params![
                PrefixedUlid::generate("jln")
                    .map_err(|e| e.to_string())?
                    .as_str(),
                org_a.as_str(),
                foreign_party.as_str()
            ],
        )
        .is_err(),
        "foreign party_id must be rejected by composite hot-slot guard"
    );

    // Byte-mismatch collision rollback on SQLite repository.
    let itm_1 = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let itm_2 = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let mut map = BTreeMap::new();
    map.insert(ExtraDimTypeCode::Item, itm_1);
    let canonical = canonicalize_extra_dimensions(&map)
        .map_err(|e| e.detail)?
        .ok_or("non-empty")?;
    let planted_id = PrefixedUlid::generate("dim").map_err(|e| e.to_string())?;
    let tampered_jcs = format!(r#"{{"ITEM":"{itm_2}"}}"#);
    conn.execute(
        "INSERT INTO fin_dimension_set (id, org_id, created_at, canonical_blake3_hex, dims_jcs, dim_count)
         VALUES (?1, ?2, 1000, ?3, ?4, 1)",
        aifina_store_sqlite::rusqlite::params![planted_id.as_str(), org_a.as_str(), &canonical.canonical_blake3_hex, &tampered_jcs],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO fin_dimension_set_entry (org_id, dimension_set_id, dim_type_code, target_ulid)
         VALUES (?1, ?2, 'ITEM', ?3)",
        aifina_store_sqlite::rusqlite::params![org_a.as_str(), planted_id.as_str(), itm_2.as_str()],
    )
    .map_err(|e| e.to_string())?;
    assert!(
        conn.execute(
            "UPDATE fin_dimension_set SET dims_jcs = '{}' WHERE id = ?1",
            aifina_store_sqlite::rusqlite::params![planted_id.as_str()],
        )
        .is_err(),
        "fin_dimension_set must be WORM immutable"
    );
    let ctx_a = TenantCtx {
        org_id: org_a,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    let mut repo = SqliteCoaRepository::new(&conn);
    let resolved_mgmt = repo
        .resolve_account_by_code(
            &ctx_a,
            BookScope::Mgmt,
            "M.CASH",
            TemporalSlice {
                valid_on: BusinessDate::parse("2025-06-01").map_err(|e| e.to_string())?,
                known_at_ms: 2500,
            },
        )
        .await
        .map_err(|e| e.detail)?
        .ok_or("expected MGMT M.CASH historical version")?;
    assert_eq!(resolved_mgmt.account_id, legacy_acc);
    let cand = PrefixedUlid::generate("dim").map_err(|e| e.to_string())?;
    let res = repo
        .intern_canonical_set(&ctx_a, &canonical, &cand, 2000)
        .await;
    assert_eq!(
        res.err().ok_or("expected collision")?.code,
        "aifina.ledger.dimension_digest_collision"
    );
    Ok(())
}
