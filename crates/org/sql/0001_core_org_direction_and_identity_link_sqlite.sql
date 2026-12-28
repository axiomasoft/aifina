-- =============================================================================
-- AiFina 2.0 — Core Organization L2, Direction L3 & Temporal Identity Registry
-- SQLite 3.54+ STRICT Dual-DB Parity DDL (`DDL 00 §1`, `DDL 02 §1.1`, `ADR-011`)
-- =============================================================================
-- Prefixed ULID parity predicate matching PG `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`:
--   Guards `octet_length(col) = 30|31 AND instr(CAST(col AS BLOB), X'00') = 0` because
--   SQLite `length()` / `GLOB` / `substr()` stop at embedded NUL bytes (`\0`).
--   3-char prefix (len 30): octet_length = 30, length = 30, no NUL, GLOB '[a-z]{3}_[0-7]*', tail Crockford Base32
--   4-char prefix (len 31): octet_length = 31, length = 31, no NUL, GLOB '[a-z]{4}_[0-7]*', tail Crockford Base32
-- =============================================================================

CREATE TABLE IF NOT EXISTS core_organization (
    id                      TEXT    PRIMARY KEY CHECK (
        instr(CAST(id AS BLOB), X'00') = 0
        AND (
            (octet_length(id) = 30 AND length(id) = 30 AND id GLOB '[a-z][a-z][a-z]_[0-7]*' AND substr(id, 6) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
            OR
            (octet_length(id) = 31 AND length(id) = 31 AND id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*' AND substr(id, 7) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
        )
    ),
    created_at              INTEGER NOT NULL,
    name                    TEXT    NOT NULL,
    country_jurisdiction_id TEXT    NOT NULL,
    functional_currency     TEXT    NOT NULL,
    self_party_id           TEXT,
    tax_registration_id     TEXT,
    org_kind                TEXT    NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT,
    placement_epoch         INTEGER NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    write_fence_state       TEXT    NOT NULL DEFAULT 'ACTIVE'
        CHECK (write_fence_state IN ('ACTIVE', 'DRAINING_FREEZE', 'MOVED_READ_ONLY', 'ARCHIVED_READ_ONLY')),
    settings                TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(settings) = 1),
    period_locked_until     INTEGER,
    deleted_at              INTEGER,
    entity_timezone         TEXT    NOT NULL DEFAULT 'UTC',
    region_pod              TEXT,
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL),
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR tax_registration_id IS NULL)
) STRICT;

DROP INDEX IF EXISTS core_organization_tax_reg_uq;
CREATE INDEX IF NOT EXISTS core_organization_tax_reg_idx
    ON core_organization (tax_registration_id)
    WHERE tax_registration_id IS NOT NULL AND deleted_at IS NULL;

CREATE TRIGGER IF NOT EXISTS trg_core_organization_epoch_monotonic
BEFORE UPDATE ON core_organization
FOR EACH ROW
WHEN NEW.placement_epoch < OLD.placement_epoch
BEGIN
    SELECT RAISE(ABORT, 'ERR_PLACEMENT_EPOCH_ROLLBACK: cannot decrease placement_epoch');
END;

CREATE TRIGGER IF NOT EXISTS trg_core_organization_period_monotonic
BEFORE UPDATE ON core_organization
FOR EACH ROW
WHEN OLD.period_locked_until IS NOT NULL
 AND (NEW.period_locked_until IS NULL OR NEW.period_locked_until < OLD.period_locked_until)
BEGIN
    SELECT RAISE(ABORT, 'ERR_PERIOD_LOCK_WATERMARK_ROLLBACK: period_locked_until is monotonic');
END;

CREATE TABLE IF NOT EXISTS ref_direction (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (
        instr(CAST(id AS BLOB), X'00') = 0
        AND (
            (octet_length(id) = 30 AND length(id) = 30 AND id GLOB '[a-z][a-z][a-z]_[0-7]*' AND substr(id, 6) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
            OR
            (octet_length(id) = 31 AND length(id) = 31 AND id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*' AND substr(id, 7) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
        )
    ),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_id               TEXT,
    hierarchy_path          TEXT    NOT NULL,
    name                    TEXT    NOT NULL,
    name_sort_key           TEXT    NOT NULL,
    kpp                     TEXT    CHECK (
        kpp IS NULL
        OR (octet_length(kpp) = 9 AND length(kpp) = 9 AND instr(CAST(kpp AS BLOB), X'00') = 0 AND kpp NOT GLOB '*[^0-9]*')
    ),
    oktmo                   TEXT    CHECK (
        oktmo IS NULL
        OR (
            instr(CAST(oktmo AS BLOB), X'00') = 0
            AND ((octet_length(oktmo) = 8 AND length(oktmo) = 8) OR (octet_length(oktmo) = 11 AND length(oktmo) = 11))
            AND oktmo NOT GLOB '*[^0-9]*'
        )
    ),
    is_active               INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    CHECK (parent_id IS NULL OR parent_id <> id),
    FOREIGN KEY (org_id, parent_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX IF NOT EXISTS ref_direction_org_path_idx
    ON ref_direction (org_id, hierarchy_path);

CREATE TRIGGER IF NOT EXISTS trg_ref_direction_insert_path_guard
BEFORE INSERT ON ref_direction
FOR EACH ROW
WHEN (
    NEW.parent_id IS NULL
    AND NEW.hierarchy_path <> ('/' || NEW.org_id || '/' || NEW.id || '/')
) OR (
    NEW.parent_id IS NOT NULL
    AND NEW.hierarchy_path <> (
        (SELECT p.hierarchy_path FROM ref_direction p WHERE p.org_id = NEW.org_id AND p.id = NEW.parent_id)
        || NEW.id || '/'
    )
)
BEGIN
    SELECT RAISE(ABORT, 'ERR_INVALID_HIERARCHY_PATH: hierarchy_path must match parent materialized path');
END;

CREATE TRIGGER IF NOT EXISTS trg_ref_direction_move_cycle_guard
BEFORE UPDATE OF parent_id, hierarchy_path ON ref_direction
FOR EACH ROW
WHEN NEW.parent_id = NEW.id
  OR (
      NEW.parent_id IS NOT NULL
      AND substr(
          (SELECT p.hierarchy_path FROM ref_direction p WHERE p.org_id = NEW.org_id AND p.id = NEW.parent_id),
          1,
          length(OLD.hierarchy_path)
      ) = OLD.hierarchy_path
  )
BEGIN
    SELECT RAISE(ABORT, 'ERR_DIRECTION_CYCLE: cannot move direction under itself or its own descendant');
END;

CREATE TRIGGER IF NOT EXISTS trg_ref_direction_update_path_guard
BEFORE UPDATE OF parent_id, hierarchy_path ON ref_direction
FOR EACH ROW
WHEN NEW.parent_id IS NOT OLD.parent_id
 AND NEW.hierarchy_path <> OLD.hierarchy_path
 AND NEW.hierarchy_path <> (
     CASE
         WHEN NEW.parent_id IS NULL THEN '/' || NEW.org_id || '/' || NEW.id || '/'
         ELSE (SELECT p.hierarchy_path FROM ref_direction p WHERE p.org_id = NEW.org_id AND p.id = NEW.parent_id) || NEW.id || '/'
     END
 )
BEGIN
    SELECT RAISE(ABORT, 'ERR_INVALID_HIERARCHY_PATH: explicit hierarchy_path disagrees with new parent_id');
END;

CREATE TRIGGER IF NOT EXISTS trg_ref_direction_reparent_cascade
AFTER UPDATE OF parent_id ON ref_direction
FOR EACH ROW
WHEN NEW.parent_id IS NOT OLD.parent_id
BEGIN
    UPDATE ref_direction
    SET hierarchy_path = (
        CASE
            WHEN NEW.parent_id IS NULL THEN '/' || NEW.org_id || '/' || NEW.id || '/'
            ELSE (SELECT p.hierarchy_path FROM ref_direction p WHERE p.org_id = NEW.org_id AND p.id = NEW.parent_id) || NEW.id || '/'
        END
    ) || substr(hierarchy_path, length(OLD.hierarchy_path) + 1)
    WHERE org_id = NEW.org_id
      AND id <> NEW.id
      AND substr(hierarchy_path, 1, length(OLD.hierarchy_path)) = OLD.hierarchy_path;

    UPDATE ref_direction
    SET hierarchy_path = CASE
        WHEN NEW.parent_id IS NULL THEN '/' || NEW.org_id || '/' || NEW.id || '/'
        ELSE (SELECT p.hierarchy_path FROM ref_direction p WHERE p.org_id = NEW.org_id AND p.id = NEW.parent_id) || NEW.id || '/'
    END
    WHERE org_id = NEW.org_id
      AND id = NEW.id
      AND hierarchy_path <> (
          CASE
              WHEN NEW.parent_id IS NULL THEN '/' || NEW.org_id || '/' || NEW.id || '/'
              ELSE (SELECT p.hierarchy_path FROM ref_direction p WHERE p.org_id = NEW.org_id AND p.id = NEW.parent_id) || NEW.id || '/'
          END
      );
END;

CREATE TABLE IF NOT EXISTS ext_identity_link (
    id                      TEXT    PRIMARY KEY CHECK (
        instr(CAST(id AS BLOB), X'00') = 0
        AND (
            (octet_length(id) = 30 AND length(id) = 30 AND id GLOB '[a-z][a-z][a-z]_[0-7]*' AND substr(id, 6) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
            OR
            (octet_length(id) = 31 AND length(id) = 31 AND id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*' AND substr(id, 7) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
        )
    ),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT    NOT NULL
        CHECK (length(external_system) BETWEEN 2 AND 32
            AND instr(external_system, char(0)) = 0
            AND external_system GLOB '[A-Z]*'
            AND external_system NOT GLOB '*[^A-Z0-9_]*'),
    entity_kind             TEXT    NOT NULL,
    external_id             TEXT    NOT NULL,
    external_bigint_id      INTEGER,
    internal_ulid           TEXT    NOT NULL CHECK (
        instr(CAST(internal_ulid AS BLOB), X'00') = 0
        AND (
            (octet_length(internal_ulid) = 30 AND length(internal_ulid) = 30 AND internal_ulid GLOB '[a-z][a-z][a-z]_[0-7]*' AND substr(internal_ulid, 6) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
            OR
            (octet_length(internal_ulid) = 31 AND length(internal_ulid) = 31 AND internal_ulid GLOB '[a-z][a-z][a-z][a-z]_[0-7]*' AND substr(internal_ulid, 7) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
        )
    ),
    valid_from              INTEGER NOT NULL DEFAULT 0,
    valid_to                INTEGER,
    superseded_by_link_id   TEXT,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, external_system, entity_kind, external_id, valid_from),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CHECK (superseded_by_link_id IS NULL OR valid_to IS NOT NULL),
    FOREIGN KEY (org_id, superseded_by_link_id)
        REFERENCES ext_identity_link (org_id, id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS ext_identity_link_uq
    ON ext_identity_link (org_id, external_system, entity_kind, external_id)
    WHERE superseded_by_link_id IS NULL;

CREATE INDEX IF NOT EXISTS ext_identity_internal_idx
    ON ext_identity_link (org_id, entity_kind, internal_ulid);

CREATE TRIGGER IF NOT EXISTS trg_ext_identity_link_no_overlap_ins
BEFORE INSERT ON ext_identity_link
FOR EACH ROW
WHEN EXISTS (
    SELECT 1 FROM ext_identity_link e
    WHERE e.org_id = NEW.org_id
      AND e.external_system = NEW.external_system
      AND e.entity_kind = NEW.entity_kind
      AND e.external_id = NEW.external_id
      AND (e.valid_to IS NULL OR NEW.valid_from < e.valid_to)
      AND (NEW.valid_to IS NULL OR e.valid_from < NEW.valid_to)
)
BEGIN
    SELECT RAISE(ABORT, 'ERR_EXT_IDENTITY_TEMPORAL_OVERLAP: overlapping [valid_from, valid_to) window for external identity');
END;

CREATE TRIGGER IF NOT EXISTS trg_ext_identity_link_no_overlap_upd
BEFORE UPDATE OF org_id, external_system, entity_kind, external_id, valid_from, valid_to ON ext_identity_link
FOR EACH ROW
WHEN EXISTS (
    SELECT 1 FROM ext_identity_link e
    WHERE e.id <> OLD.id
      AND e.org_id = NEW.org_id
      AND e.external_system = NEW.external_system
      AND e.entity_kind = NEW.entity_kind
      AND e.external_id = NEW.external_id
      AND (e.valid_to IS NULL OR NEW.valid_from < e.valid_to)
      AND (NEW.valid_to IS NULL OR e.valid_from < NEW.valid_to)
)
BEGIN
    SELECT RAISE(ABORT, 'ERR_EXT_IDENTITY_TEMPORAL_OVERLAP: overlapping [valid_from, valid_to) window for external identity');
END;

CREATE TABLE IF NOT EXISTS ext_identity_alias (
    id                      TEXT    PRIMARY KEY CHECK (
        instr(CAST(id AS BLOB), X'00') = 0
        AND (
            (octet_length(id) = 30 AND length(id) = 30 AND id GLOB '[a-z][a-z][a-z]_[0-7]*' AND substr(id, 6) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
            OR
            (octet_length(id) = 31 AND length(id) = 31 AND id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*' AND substr(id, 7) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
        )
    ),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT    NOT NULL
        CHECK (length(external_system) BETWEEN 2 AND 32
            AND instr(external_system, char(0)) = 0
            AND external_system GLOB '[A-Z]*'
            AND external_system NOT GLOB '*[^A-Z0-9_]*'),
    entity_kind             TEXT    NOT NULL,
    alias_external_id       TEXT    NOT NULL,
    canonical_link_id       TEXT    NOT NULL,
    canonical_internal_ulid TEXT    NOT NULL CHECK (
        instr(CAST(canonical_internal_ulid AS BLOB), X'00') = 0
        AND (
            (octet_length(canonical_internal_ulid) = 30 AND length(canonical_internal_ulid) = 30 AND canonical_internal_ulid GLOB '[a-z][a-z][a-z]_[0-7]*' AND substr(canonical_internal_ulid, 6) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
            OR
            (octet_length(canonical_internal_ulid) = 31 AND length(canonical_internal_ulid) = 31 AND canonical_internal_ulid GLOB '[a-z][a-z][a-z][a-z]_[0-7]*' AND substr(canonical_internal_ulid, 7) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')
        )
    ),
    merged_at               INTEGER NOT NULL,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, external_system, entity_kind, alias_external_id),
    FOREIGN KEY (org_id, canonical_link_id)
        REFERENCES ext_identity_link (org_id, id) ON DELETE RESTRICT
) STRICT;
