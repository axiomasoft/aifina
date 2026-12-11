-- =============================================================================
-- AiFina 2.0 — Core Organization L2, Direction L3 & Temporal Identity Registry
-- PostgreSQL 19.0 Dual-DB DDL (`DDL 02 §1.1`, `ADR-004`, `ADR-011`, `ADR-016`)
-- =============================================================================

CREATE TABLE IF NOT EXISTS public.core_organization (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at              BIGINT           NOT NULL,
    name                    TEXT             NOT NULL,
    country_jurisdiction_id TEXT COLLATE "C" NOT NULL,
    functional_currency     TEXT COLLATE "C" NOT NULL,
    self_party_id           TEXT COLLATE "C",
    tax_registration_id     TEXT COLLATE "C",
    org_kind                TEXT COLLATE "C" NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT COLLATE "C",
    placement_epoch         BIGINT           NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    write_fence_state       TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (write_fence_state IN ('ACTIVE', 'DRAINING_FREEZE', 'MOVED_READ_ONLY', 'ARCHIVED_READ_ONLY')),
    settings                TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (settings::jsonb IS NOT NULL),
    period_locked_until     BIGINT,
    deleted_at              BIGINT,
    entity_timezone         TEXT COLLATE "C" NOT NULL DEFAULT 'UTC',
    region_pod              TEXT COLLATE "C",
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL),
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR tax_registration_id IS NULL)
);

ALTER TABLE public.core_organization
    ADD COLUMN IF NOT EXISTS tax_registration_id TEXT COLLATE "C";
ALTER TABLE public.core_organization
    ADD COLUMN IF NOT EXISTS entity_timezone TEXT COLLATE "C" NOT NULL DEFAULT 'UTC';
ALTER TABLE public.core_organization
    ADD COLUMN IF NOT EXISTS region_pod TEXT COLLATE "C";

DROP INDEX IF EXISTS public.core_organization_tax_reg_uq;
CREATE INDEX IF NOT EXISTS core_organization_tax_reg_idx
    ON public.core_organization (tax_registration_id)
    WHERE tax_registration_id IS NOT NULL AND deleted_at IS NULL;

CALL axioma.install_paired_force_rls('public', 'core_organization', 'id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE OR REPLACE FUNCTION axioma.fn_guard_core_organization_invariants()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.write_fence_state IS DISTINCT FROM OLD.write_fence_state
       OR NEW.placement_epoch IS DISTINCT FROM OLD.placement_epoch THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('org:' || NEW.id, 0));
    END IF;
    IF NEW.placement_epoch < OLD.placement_epoch THEN
        RAISE EXCEPTION 'ERR_PLACEMENT_EPOCH_ROLLBACK: cannot decrease placement_epoch (% -> %)',
            OLD.placement_epoch, NEW.placement_epoch
            USING ERRCODE = '55000';
    END IF;
    IF OLD.period_locked_until IS NOT NULL
       AND (NEW.period_locked_until IS NULL OR NEW.period_locked_until < OLD.period_locked_until) THEN
        RAISE EXCEPTION 'ERR_PERIOD_LOCK_WATERMARK_ROLLBACK: period_locked_until is monotonic'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_core_organization_invariants() OWNER TO aifina_owner;

DROP TRIGGER IF EXISTS trg_core_organization_invariants ON public.core_organization;
CREATE TRIGGER trg_core_organization_invariants
    BEFORE UPDATE ON public.core_organization
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_core_organization_invariants();

-- =============================================================================
-- L3 Subdivisions / Responsibility Centers / Branches (`ref_direction`)
-- =============================================================================
CREATE TABLE IF NOT EXISTS public.ref_direction (
    id                      TEXT COLLATE "C" NOT NULL
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL,
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    kpp                     TEXT COLLATE "C" CHECK (kpp IS NULL OR kpp ~ '^[0-9]{9}$'),
    oktmo                   TEXT COLLATE "C" CHECK (oktmo IS NULL OR oktmo ~ '^([0-9]{8}|[0-9]{11})$'),
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES public.ref_direction (org_id, id) ON DELETE RESTRICT
);

CREATE INDEX IF NOT EXISTS ref_direction_org_path_idx
    ON public.ref_direction (org_id, hierarchy_path);

CALL axioma.install_paired_force_rls('public', 'ref_direction', 'org_id', NULL, NULL, FALSE, TRUE, FALSE);

-- Maintain materialized `hierarchy_path`, prevent cycles, and rebase all descendants on reparenting.
CREATE OR REPLACE FUNCTION axioma.fn_ref_direction_maintain_path()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_parent_path TEXT;
    v_expected    TEXT;
BEGIN
    IF NEW.parent_id = NEW.id THEN
        RAISE EXCEPTION 'ERR_DIRECTION_CYCLE: direction % cannot be its own parent', NEW.id
            USING ERRCODE = '23514';
    END IF;

    IF TG_OP = 'INSERT' OR NEW.parent_id IS DISTINCT FROM OLD.parent_id THEN
        IF NEW.parent_id IS NULL THEN
            v_expected := '/' || NEW.org_id || '/' || NEW.id || '/';
        ELSE
            SELECT hierarchy_path
            INTO v_parent_path
            FROM public.ref_direction
            WHERE org_id = NEW.org_id AND id = NEW.parent_id;

            IF NOT FOUND THEN
                RAISE EXCEPTION 'ERR_DIRECTION_PARENT_NOT_FOUND: parent % not in org %',
                    NEW.parent_id, NEW.org_id USING ERRCODE = '23503';
            END IF;

            IF TG_OP = 'UPDATE'
               AND substr(v_parent_path, 1, length(OLD.hierarchy_path)) = OLD.hierarchy_path THEN
                RAISE EXCEPTION 'ERR_DIRECTION_CYCLE: cannot move % under its own descendant %',
                    NEW.id, NEW.parent_id USING ERRCODE = '23514';
            END IF;

            v_expected := v_parent_path || NEW.id || '/';
        END IF;

        IF TG_OP = 'INSERT' THEN
            IF NEW.hierarchy_path <> v_expected THEN
                RAISE EXCEPTION 'ERR_INVALID_HIERARCHY_PATH: expected %, got %',
                    v_expected, NEW.hierarchy_path USING ERRCODE = '23514';
            END IF;
        ELSE
            IF NEW.hierarchy_path IS DISTINCT FROM OLD.hierarchy_path
               AND NEW.hierarchy_path <> v_expected THEN
                RAISE EXCEPTION 'ERR_INVALID_HIERARCHY_PATH: expected %, got %',
                    v_expected, NEW.hierarchy_path USING ERRCODE = '23514';
            END IF;
            NEW.hierarchy_path := v_expected;
        END IF;
    ELSIF pg_trigger_depth() = 1 AND NEW.hierarchy_path IS DISTINCT FROM OLD.hierarchy_path THEN
        IF NEW.parent_id IS NULL THEN
            v_expected := '/' || NEW.org_id || '/' || NEW.id || '/';
        ELSE
            SELECT hierarchy_path
            INTO v_parent_path
            FROM public.ref_direction
            WHERE org_id = NEW.org_id AND id = NEW.parent_id;
            v_expected := v_parent_path || NEW.id || '/';
        END IF;
        IF NEW.hierarchy_path <> v_expected THEN
            RAISE EXCEPTION 'ERR_INVALID_HIERARCHY_PATH: expected %, got %',
                v_expected, NEW.hierarchy_path USING ERRCODE = '23514';
        END IF;
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_ref_direction_maintain_path() OWNER TO aifina_owner;

CREATE OR REPLACE FUNCTION axioma.fn_ref_direction_cascade_path()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF pg_trigger_depth() = 1 AND NEW.hierarchy_path IS DISTINCT FROM OLD.hierarchy_path THEN
        UPDATE public.ref_direction
        SET hierarchy_path = NEW.hierarchy_path || substr(hierarchy_path, length(OLD.hierarchy_path) + 1)
        WHERE org_id = NEW.org_id
          AND id <> NEW.id
          AND substr(hierarchy_path, 1, length(OLD.hierarchy_path)) = OLD.hierarchy_path;
    END IF;
    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_ref_direction_cascade_path() OWNER TO aifina_owner;

DROP TRIGGER IF EXISTS trg_ref_direction_maintain_path ON public.ref_direction;
CREATE TRIGGER trg_ref_direction_maintain_path
    BEFORE INSERT OR UPDATE OF parent_id, hierarchy_path ON public.ref_direction
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_ref_direction_maintain_path();

DROP TRIGGER IF EXISTS trg_ref_direction_cascade_path ON public.ref_direction;
CREATE TRIGGER trg_ref_direction_cascade_path
    AFTER UPDATE OF parent_id, hierarchy_path ON public.ref_direction
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_ref_direction_cascade_path();

-- =============================================================================
-- Temporal External Identity Registry (`ext_identity_link`) & Merge Aliases (`ext_identity_alias`)
-- =============================================================================
CREATE TABLE IF NOT EXISTS public.ext_identity_link (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT COLLATE "C" NOT NULL
        CHECK (external_system ~ '^[A-Z][A-Z0-9_]{1,31}$'),
    entity_kind             TEXT COLLATE "C" NOT NULL,
    external_id             TEXT COLLATE "C" NOT NULL,
    external_bigint_id      BIGINT,
    internal_ulid           TEXT COLLATE "C" NOT NULL
        CHECK (internal_ulid ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    valid_from              BIGINT           NOT NULL DEFAULT 0,
    valid_to                BIGINT,
    superseded_by_link_id   TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, external_system, entity_kind, external_id, valid_from),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CHECK (superseded_by_link_id IS NULL OR valid_to IS NOT NULL),
    FOREIGN KEY (org_id, superseded_by_link_id)
        REFERENCES public.ext_identity_link (org_id, id) DEFERRABLE INITIALLY DEFERRED
);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_catalog.pg_constraint c
        JOIN pg_catalog.pg_class t ON t.oid = c.conrelid
        JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
        WHERE n.nspname = 'public'
          AND t.relname = 'ext_identity_link'
          AND c.conname = 'ext_identity_link_no_overlap_excl'
    ) THEN
        ALTER TABLE public.ext_identity_link
            ADD CONSTRAINT ext_identity_link_no_overlap_excl
            EXCLUDE USING gist (
                org_id ext.gist_text_ops WITH =,
                external_system ext.gist_text_ops WITH =,
                entity_kind ext.gist_text_ops WITH =,
                external_id ext.gist_text_ops WITH =,
                int8range(valid_from, valid_to, '[)') WITH &&
            );
    END IF;
END
$$;

CREATE UNIQUE INDEX IF NOT EXISTS ext_identity_link_uq
    ON public.ext_identity_link (org_id, external_system, entity_kind, external_id)
    WHERE superseded_by_link_id IS NULL;

CREATE INDEX IF NOT EXISTS ext_identity_internal_idx
    ON public.ext_identity_link (org_id, entity_kind, internal_ulid);

CALL axioma.install_paired_force_rls('public', 'ext_identity_link', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE TABLE IF NOT EXISTS public.ext_identity_alias (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    external_system         TEXT COLLATE "C" NOT NULL
        CHECK (external_system ~ '^[A-Z][A-Z0-9_]{1,31}$'),
    entity_kind             TEXT COLLATE "C" NOT NULL,
    alias_external_id       TEXT COLLATE "C" NOT NULL,
    canonical_link_id       TEXT COLLATE "C" NOT NULL,
    canonical_internal_ulid TEXT COLLATE "C" NOT NULL
        CHECK (canonical_internal_ulid ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    merged_at               BIGINT           NOT NULL,
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, external_system, entity_kind, alias_external_id),
    FOREIGN KEY (org_id, canonical_link_id)
        REFERENCES public.ext_identity_link (org_id, id) ON DELETE RESTRICT
);

CALL axioma.install_paired_force_rls('public', 'ext_identity_alias', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);
