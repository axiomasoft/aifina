-- =============================================================================
-- AiFina 2.0 — Core Organization L2, Direction L3 & Temporal Identity Registry
-- SQLite 3.54+ STRICT Dual-DB Parity DDL (`DDL 00 §1`, `DDL 02 §1.1`, `ADR-011`)
-- =============================================================================

CREATE TABLE IF NOT EXISTS core_organization (
    id                      TEXT    PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL),
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR tax_registration_id IS NULL)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS core_organization_tax_reg_uq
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_id               TEXT,
    hierarchy_path          TEXT    NOT NULL,
    name                    TEXT    NOT NULL,
    name_sort_key           TEXT    NOT NULL,
    kpp                     TEXT    CHECK (kpp IS NULL OR (length(kpp) = 9 AND kpp NOT GLOB '*[^0-9]*')),
    oktmo                   TEXT    CHECK (oktmo IS NULL OR ((length(oktmo) = 8 OR length(oktmo) = 11) AND oktmo NOT GLOB '*[^0-9]*')),
    is_active               INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX IF NOT EXISTS ref_direction_org_path_idx
    ON ref_direction (org_id, hierarchy_path);

CREATE TABLE IF NOT EXISTS ext_identity_link (
    id                      TEXT    PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT    NOT NULL
        CHECK (external_system IN (
            'FLEXCRM', 'BILLIUM', 'VAULTER', 'TARIFFLER', 'AIRESTO', 'AGELTO',
            'DIADOC', 'SABY', 'ONEC_MIGRATION', 'WB_API', 'OZON_API', 'YM_API'
        )),
    entity_kind             TEXT    NOT NULL,
    external_id             TEXT    NOT NULL,
    external_bigint_id      INTEGER,
    internal_ulid           TEXT    NOT NULL CHECK (length(internal_ulid) BETWEEN 30 AND 31),
    valid_from              INTEGER NOT NULL DEFAULT 0,
    valid_to                INTEGER,
    superseded_by_link_id   TEXT,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, external_system, entity_kind, external_id, valid_from),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    FOREIGN KEY (org_id, superseded_by_link_id)
        REFERENCES ext_identity_link (org_id, id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS ext_identity_link_uq
    ON ext_identity_link (org_id, external_system, entity_kind, external_id)
    WHERE superseded_by_link_id IS NULL;

CREATE INDEX IF NOT EXISTS ext_identity_internal_idx
    ON ext_identity_link (org_id, entity_kind, internal_ulid);

CREATE TABLE IF NOT EXISTS ext_identity_alias (
    id                      TEXT    PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT    NOT NULL
        CHECK (external_system IN (
            'FLEXCRM', 'BILLIUM', 'VAULTER', 'TARIFFLER', 'AIRESTO', 'AGELTO',
            'DIADOC', 'SABY', 'ONEC_MIGRATION', 'WB_API', 'OZON_API', 'YM_API'
        )),
    entity_kind             TEXT    NOT NULL,
    alias_external_id       TEXT    NOT NULL,
    canonical_link_id       TEXT    NOT NULL,
    canonical_internal_ulid TEXT    NOT NULL CHECK (length(canonical_internal_ulid) BETWEEN 30 AND 31),
    merged_at               INTEGER NOT NULL,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, external_system, entity_kind, alias_external_id),
    FOREIGN KEY (org_id, canonical_link_id)
        REFERENCES ext_identity_link (org_id, id) ON DELETE RESTRICT
) STRICT;
