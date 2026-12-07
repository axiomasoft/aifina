-- CoA & Dimensions Data Plane Migration Part 2/3 (SQLite STRICT):
-- Materializes `fin_coa_profile`, `fin_dimension_set`, and `fin_dimension_set_entry`
-- with WORM triggers, `dim_count BETWEEN 1 AND 16`, 64-hex BLAKE3 CHECK, and reverse index.

CREATE TABLE IF NOT EXISTS fin_coa_profile (
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    profile_id TEXT NOT NULL COLLATE BINARY,
    book_scope TEXT NOT NULL COLLATE BINARY CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED')),
    profile_version INTEGER NOT NULL CHECK (profile_version >= 1),
    profile_sha256 TEXT NOT NULL COLLATE BINARY,
    installed_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (org_id, profile_id),
    CHECK (length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*')
) STRICT;

CREATE TABLE IF NOT EXISTS fin_dimension_set (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    created_at INTEGER NOT NULL,
    canonical_blake3_hex TEXT NOT NULL COLLATE BINARY,
    dims_jcs TEXT NOT NULL CHECK (json_valid(dims_jcs) = 1),
    dim_count INTEGER NOT NULL CHECK (dim_count BETWEEN 1 AND 16),
    PRIMARY KEY (org_id, id),
    CHECK (length(canonical_blake3_hex) = 64 AND canonical_blake3_hex NOT GLOB '*[^0-9a-f]*')
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS fin_dimension_set_org_blake3_uq
    ON fin_dimension_set (org_id, canonical_blake3_hex);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_fin_dimension_set_upd
    BEFORE UPDATE ON fin_dimension_set
    BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_fin_dimension_set_del
    BEFORE DELETE ON fin_dimension_set
    BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;

CREATE TABLE IF NOT EXISTS fin_dimension_set_entry (
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    dimension_set_id TEXT NOT NULL COLLATE BINARY CHECK (length(dimension_set_id) BETWEEN 30 AND 31),
    dim_type_code TEXT NOT NULL COLLATE BINARY CHECK (dim_type_code IN ('ITEM', 'WAREHOUSE', 'COST_LOT', 'FA_ASSET', 'LEASE_CONTRACT', 'MP_CABINET', 'CST_OBJECT', 'TAX_OBLIGATION', 'IGK_REF')),
    target_ulid TEXT NOT NULL COLLATE BINARY CHECK (length(target_ulid) BETWEEN 30 AND 31),
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE INDEX IF NOT EXISTS fin_dim_entry_reverse_lookup_idx
    ON fin_dimension_set_entry (org_id, dim_type_code, target_ulid, dimension_set_id);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_fin_dimension_set_entry_upd
    BEFORE UPDATE ON fin_dimension_set_entry
    BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_fin_dimension_set_entry_del
    BEFORE DELETE ON fin_dimension_set_entry
    BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
