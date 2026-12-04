-- =============================================================================
-- AiFina 2.0 — Reference Migration 0001 (PostgreSQL 19.0)
-- Cluster Roles, Schemas (ext, axioma), 1-RTT 5-GUC Accessors & Paired FORCE RLS
-- Normative Sources: ADR-004, ADR-009, ADR-010, ADR-012, DDL 00 (§3–§4)
-- =============================================================================
-- Execution Mode: Direct TCP :5432 under cluster bootstrap role (bypasses Odyssey).
-- Runtime/Worker pools NEVER connect as table owner or superuser (NOBYPASSRLS).
-- =============================================================================

BEGIN;

-- -----------------------------------------------------------------------------
-- 1. PostgreSQL 19.0 Cluster Roles (Strict Ownership vs Execution Separation)
-- -----------------------------------------------------------------------------
DO $$
BEGIN
    -- 1.1 Schema & table owners (NOLOGIN: network connections impossible)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_owner') THEN
        CREATE ROLE aifina_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_cp_owner') THEN
        CREATE ROLE aifina_cp_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.2 SDK RLS target role alias (compatible with packages/axioma_authz rls_compiler.dart)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        CREATE ROLE axioma_app NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.3 Data Plane Migration Coordinator (Direct TCP :5432, DDL & PG 19 REPACK CONCURRENTLY)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        CREATE ROLE aifina_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.4 Data Plane OLTP Runtime (Yandex Odyssey 1.3+ transaction pool, NOBYPASSRLS)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_runtime') THEN
        CREATE ROLE aifina_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.5 Data Plane Batch Worker (Bank statements, marketplace reports, MonthCloseDAG, NOBYPASSRLS)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_worker') THEN
        CREATE ROLE aifina_worker LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- 1.6 HA Streaming WAL & Standby Replicator (PG 19 WAIT FOR LSN support)
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_replicator') THEN
        CREATE ROLE aifina_replicator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE REPLICATION NOBYPASSRLS;
    END IF;
END
$$;

GRANT aifina_owner TO aifina_migrator;
GRANT axioma_app   TO aifina_runtime;
GRANT axioma_app   TO aifina_worker;

-- Migration coordinator guardrails
ALTER ROLE aifina_migrator SET TimeZone = 'UTC';
ALTER ROLE aifina_migrator SET lock_timeout = '5s';
ALTER ROLE aifina_migrator SET statement_timeout = '300s';

-- Noisy Neighbor Shield: OLTP runtime (ADR-010 §3)
ALTER ROLE aifina_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_runtime SET jit = 'off';
ALTER ROLE aifina_runtime SET transaction_timeout = '15s';
ALTER ROLE aifina_runtime SET statement_timeout = '5s';
ALTER ROLE aifina_runtime SET idle_in_transaction_session_timeout = '10s';
ALTER ROLE aifina_runtime SET lock_timeout = '2s';
ALTER ROLE aifina_runtime SET temp_file_limit = '256MB';
ALTER ROLE aifina_runtime SET search_path = public, axioma, ext;

-- Noisy Neighbor Shield: Batch worker pool
ALTER ROLE aifina_worker SET TimeZone = 'UTC';
ALTER ROLE aifina_worker SET jit = 'off';
ALTER ROLE aifina_worker SET transaction_timeout = '120s';
ALTER ROLE aifina_worker SET statement_timeout = '30s';
ALTER ROLE aifina_worker SET idle_in_transaction_session_timeout = '15s';
ALTER ROLE aifina_worker SET lock_timeout = '2s';
ALTER ROLE aifina_worker SET temp_file_limit = '512MB';
ALTER ROLE aifina_worker SET search_path = public, axioma, ext;

-- -----------------------------------------------------------------------------
-- 2. Isolated Schemas (ext & axioma) and Extensions (btree_gist, pg_trgm)
-- -----------------------------------------------------------------------------
CREATE SCHEMA IF NOT EXISTS ext    AUTHORIZATION aifina_owner;
CREATE SCHEMA IF NOT EXISTS axioma AUTHORIZATION aifina_owner;

CREATE EXTENSION IF NOT EXISTS btree_gist WITH SCHEMA ext;
CREATE EXTENSION IF NOT EXISTS pg_trgm    WITH SCHEMA ext;

REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO axioma_app, aifina_runtime, aifina_worker, aifina_migrator;
GRANT USAGE ON SCHEMA ext    TO axioma_app, aifina_runtime, aifina_worker, aifina_migrator;
GRANT USAGE ON SCHEMA axioma TO axioma_app, aifina_runtime, aifina_worker, aifina_migrator;

-- -----------------------------------------------------------------------------
-- 3. 1-RTT 8-GUC Transaction Prologue Readers (STABLE PARALLEL SAFE -> InitPlan)
-- -----------------------------------------------------------------------------
-- Every Pool.runTx executes as its first statement inside BEGIN ... COMMIT:
--   SET LOCAL statement_timeout = '15000ms';
--   SELECT
--     set_config('axioma.tenant_id',             $1, true),
--     set_config('axioma.org_id',                $2, true),
--     set_config('axioma.actor_id',              $3, true),
--     set_config('axioma.active_persona',        $4, true),
--     set_config('axioma.visible_direction_ids', $5, true),
--     set_config('axioma.read_sensitive',        $6, true),
--     set_config('axioma.sandbox',               $7, true),
--     set_config('axioma.placement_epoch',       $8, true);
--
-- Wrapping calls as scalar subqueries `(SELECT axioma.current_org_id())` inside
-- RLS policies forces the PG 19 planner to evaluate each GUC once per query
-- via InitPlan instead of once per scanned index tuple.
-- -----------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION axioma.current_tenant_id()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.tenant_id', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.current_org_id()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.org_id', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.current_actor_id()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.actor_id', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.current_active_persona()
RETURNS TEXT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT NULLIF(current_setting('axioma.active_persona', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.visible_direction_ids()
RETURNS TEXT[]
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN NULLIF(current_setting('axioma.visible_direction_ids', true), '') IS NULL
            THEN ARRAY[]::TEXT[]
        WHEN current_setting('axioma.visible_direction_ids', true) = '*'
            THEN ARRAY['*']::TEXT[]
        ELSE string_to_array(current_setting('axioma.visible_direction_ids', true), ',')
    END;
$$;

CREATE OR REPLACE FUNCTION axioma.direction_allowed(p_direction_id TEXT)
RETURNS BOOLEAN
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN p_direction_id IS NULL THEN TRUE
        WHEN current_setting('axioma.visible_direction_ids', true) = '*' THEN TRUE
        WHEN NULLIF(current_setting('axioma.visible_direction_ids', true), '') IS NULL THEN FALSE
        ELSE p_direction_id = ANY(axioma.visible_direction_ids())
    END;
$$;

CREATE OR REPLACE FUNCTION axioma.can_read_sensitive()
RETURNS BOOLEAN
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.read_sensitive', true), ''), 'false') = 'true';
$$;

CREATE OR REPLACE FUNCTION axioma.is_sandbox()
RETURNS BOOLEAN
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.sandbox', true), ''), 'false') = 'true';
$$;

CREATE OR REPLACE FUNCTION axioma.current_placement_epoch()
RETURNS BIGINT
LANGUAGE sql
STABLE PARALLEL SAFE
AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.placement_epoch', true), ''), '0')::BIGINT;
$$;

-- SDK compatibility aliases in schema `public` (DDL 00 §3.2)
CREATE OR REPLACE FUNCTION public.app_tenant_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_tenant_id(); $$;

CREATE OR REPLACE FUNCTION public.app_org_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_org_id(); $$;

CREATE OR REPLACE FUNCTION public.app_actor_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_actor_id(); $$;

CREATE OR REPLACE FUNCTION public.app_active_persona()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_active_persona(); $$;

CREATE OR REPLACE FUNCTION public.app_direction_allowed(p_direction_id TEXT)
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.direction_allowed(p_direction_id); $$;

CREATE OR REPLACE FUNCTION public.app_can_read_sensitive()
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.can_read_sensitive(); $$;

ALTER FUNCTION axioma.current_tenant_id()          OWNER TO aifina_owner;
ALTER FUNCTION axioma.current_org_id()             OWNER TO aifina_owner;
ALTER FUNCTION axioma.current_actor_id()           OWNER TO aifina_owner;
ALTER FUNCTION axioma.current_active_persona()     OWNER TO aifina_owner;
ALTER FUNCTION axioma.visible_direction_ids()      OWNER TO aifina_owner;
ALTER FUNCTION axioma.direction_allowed(TEXT)      OWNER TO aifina_owner;
ALTER FUNCTION axioma.can_read_sensitive()         OWNER TO aifina_owner;

-- -----------------------------------------------------------------------------
-- 4. Paired RESTRICTIVE + PERMISSIVE FORCE RLS Installer (Premortem K4 Guard)
-- -----------------------------------------------------------------------------
-- Boolean evaluation in PostgreSQL RLS:
--   VISIBLE = (P_1 OR ... OR P_m) AND (R_1 AND ... AND R_k)
-- A standalone RESTRICTIVE policy without PERMISSIVE policies evaluates empty
-- disjunction to FALSE (0 rows visible); standalone PERMISSIVE policies without
-- a RESTRICTIVE tenant frame allow OR-leakage across tenants if an extension
-- adds a permissive rule. Therefore `install_paired_force_rls` atomically
-- installs `axg_tenant AS RESTRICTIVE` + `axg_scope_{select,insert,update,delete} AS PERMISSIVE`.
-- -----------------------------------------------------------------------------

CREATE OR REPLACE PROCEDURE axioma.install_paired_force_rls(
    p_schema_name       TEXT,
    p_table_name        TEXT,
    p_org_column        TEXT    DEFAULT 'org_id',
    p_direction_column  TEXT    DEFAULT NULL,
    p_sensitive_column  TEXT    DEFAULT NULL,
    p_worm_append_only  BOOLEAN DEFAULT FALSE,
    p_allow_delete      BOOLEAN DEFAULT FALSE
)
LANGUAGE plpgsql
AS $$
DECLARE
    v_fqn               TEXT := format('%I.%I', p_schema_name, p_table_name);
    v_org_col           TEXT := format('%I', p_org_column);
    v_dir_predicate     TEXT := 'TRUE';
    v_sens_predicate    TEXT := 'TRUE';
    v_select_using      TEXT;
    v_insert_check      TEXT;
    v_update_using      TEXT;
    v_update_check      TEXT;
    v_delete_using      TEXT;
BEGIN
    IF p_direction_column IS NOT NULL THEN
        v_dir_predicate := format('axioma.direction_allowed(%I)', p_direction_column);
    END IF;

    IF p_sensitive_column IS NOT NULL THEN
        v_sens_predicate := format('(NOT %I OR (SELECT axioma.can_read_sensitive()))', p_sensitive_column);
    END IF;

    -- 1. Enforce non-runtime ownership and privilege surface
    EXECUTE format('ALTER TABLE %s OWNER TO aifina_owner', v_fqn);

    IF p_worm_append_only THEN
        EXECUTE format('REVOKE ALL ON TABLE %s FROM PUBLIC, axioma_app, aifina_runtime, aifina_worker', v_fqn);
        EXECUTE format('GRANT SELECT, INSERT ON TABLE %s TO axioma_app', v_fqn);
    ELSE
        EXECUTE format('REVOKE ALL ON TABLE %s FROM PUBLIC', v_fqn);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE %s TO axioma_app', v_fqn);
    END IF;

    -- 2. Enable and FORCE Row-Level Security even for table-affiliated roles
    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', v_fqn);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', v_fqn);

    -- 3. Clean up legacy/bootstrap policies idempotently
    EXECUTE format('DROP POLICY IF EXISTS bootstrap_scope_all ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS tenant_scope        ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_tenant          ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_select    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_insert    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_update    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_delete    ON %s', v_fqn);

    -- 4. Policy 1/5: Impenetrable RESTRICTIVE tenant boundary (fail-closed when GUC unset)
    EXECUTE format(
        'CREATE POLICY axg_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_app '
        'USING (%s = (SELECT axioma.current_org_id())) '
        'WITH CHECK (%s = (SELECT axioma.current_org_id()))',
        v_fqn, v_org_col, v_org_col
    );

    -- 5. Policy 2/5..5/5: Paired PERMISSIVE command policies
    v_select_using := format(
        '(SELECT axioma.current_actor_id()) IS NOT NULL AND %s AND %s',
        v_dir_predicate, v_sens_predicate
    );

    v_insert_check := format(
        '(SELECT axioma.current_actor_id()) IS NOT NULL '
        'AND COALESCE((SELECT axioma.current_active_persona()), '''') <> ''external_auditor'' '
        'AND %s',
        v_dir_predicate
    );

    IF p_worm_append_only THEN
        v_update_using := 'FALSE';
        v_update_check := 'FALSE';
        v_delete_using := 'FALSE';
    ELSE
        v_update_using := format(
            '(SELECT axioma.current_actor_id()) IS NOT NULL '
            'AND COALESCE((SELECT axioma.current_active_persona()), '''') <> ''external_auditor'' '
            'AND %s',
            v_dir_predicate
        );
        v_update_check := format(
            '%s = (SELECT axioma.current_org_id()) AND %s',
            v_org_col, v_dir_predicate
        );
        IF p_allow_delete THEN
            v_delete_using := v_update_using;
        ELSE
            v_delete_using := 'FALSE';
        END IF;
    END IF;

    EXECUTE format(
        'CREATE POLICY axg_scope_select ON %s AS PERMISSIVE FOR SELECT TO axioma_app USING (%s)',
        v_fqn, v_select_using
    );
    EXECUTE format(
        'CREATE POLICY axg_scope_insert ON %s AS PERMISSIVE FOR INSERT TO axioma_app WITH CHECK (%s)',
        v_fqn, v_insert_check
    );
    EXECUTE format(
        'CREATE POLICY axg_scope_update ON %s AS PERMISSIVE FOR UPDATE TO axioma_app USING (%s) WITH CHECK (%s)',
        v_fqn, v_update_using, v_update_check
    );
    EXECUTE format(
        'CREATE POLICY axg_scope_delete ON %s AS PERMISSIVE FOR DELETE TO axioma_app USING (%s)',
        v_fqn, v_delete_using
    );
END;
$$;

ALTER PROCEDURE axioma.install_paired_force_rls(TEXT, TEXT, TEXT, TEXT, TEXT, BOOLEAN, BOOLEAN)
    OWNER TO aifina_owner;

-- -----------------------------------------------------------------------------
-- 5. Baseline Root & Reference Tables (Required by 0002 & 0003 Foreign Keys)
-- -----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.ref_currency (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    code                    TEXT COLLATE "C" NOT NULL UNIQUE CHECK (length(code) = 3),
    numeric_code            TEXT COLLATE "C" NOT NULL CHECK (length(numeric_code) = 3),
    minor_exponent          BIGINT           NOT NULL CHECK (minor_exponent BETWEEN 0 AND 4),
    rounding_mode_amount    TEXT COLLATE "C" NOT NULL DEFAULT 'halfUp',
    rounding_mode_price     TEXT COLLATE "C" NOT NULL DEFAULT 'halfUp',
    created_at              BIGINT           NOT NULL
);
ALTER TABLE public.ref_currency OWNER TO aifina_owner;
GRANT SELECT ON public.ref_currency TO axioma_app;

CREATE TABLE IF NOT EXISTS public.core_organization (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at              BIGINT           NOT NULL,
    name                    TEXT             NOT NULL,
    country_jurisdiction_id TEXT COLLATE "C" NOT NULL,
    functional_currency     TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    self_party_id           TEXT COLLATE "C",
    org_kind                TEXT COLLATE "C" NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT COLLATE "C",
    settings                TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (settings::jsonb IS NOT NULL),
    period_locked_until     BIGINT,
    deleted_at              BIGINT,
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL)
);

-- Root organization uses `id` as its tenant key under paired FORCE RLS
CALL axioma.install_paired_force_rls('public', 'core_organization', 'id', NULL, NULL, FALSE, FALSE);

COMMIT;
