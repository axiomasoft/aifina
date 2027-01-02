-- =============================================================================
-- AiFina 2.0 — PostgreSQL 19.0 Cluster Roles, Noisy Neighbor Shield,
-- Isolated Schemas (`ext`, `axioma`), and `WAIT FOR LSN` 8 KiB Workaround
-- Normative Sources: DDL 00 §3, ADR-009, ADR-010, P2.1 §3, Material #23 §2.1
-- =============================================================================
-- All 10 cluster roles are strictly NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS.
-- `aifina_owner`, `aifina_cp_owner`, `axioma_app`, `axioma_ledger_guard`, `aifina_sdk_outbox_relay` are NOLOGIN.
-- =============================================================================

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_owner') THEN
        CREATE ROLE aifina_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_cp_owner') THEN
        CREATE ROLE aifina_cp_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        CREATE ROLE axioma_app NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_ledger_guard') THEN
        CREATE ROLE axioma_ledger_guard NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_sdk_outbox_relay') THEN
        CREATE ROLE aifina_sdk_outbox_relay NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;

    -- Login roles are created WITHOUT passwords (rolpassword IS NULL -> SCRAM-SHA-256 login
    -- fails closed until operator-supplied credentials are configured via
    -- `01_configure_role_passwords_and_hba.sh` or external secret manager).
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        CREATE ROLE aifina_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_runtime') THEN
        CREATE ROLE aifina_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_worker') THEN
        CREATE ROLE aifina_worker LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_cp_runtime') THEN
        CREATE ROLE aifina_cp_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_replicator') THEN
        CREATE ROLE aifina_replicator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE REPLICATION NOBYPASSRLS;
    END IF;
END
$$;

-- Role memberships (strict least-privilege split)
GRANT aifina_owner        TO aifina_migrator;
GRANT axioma_ledger_guard TO aifina_migrator;
GRANT axioma_app          TO aifina_runtime;
GRANT axioma_app          TO aifina_worker;

-- Noisy Neighbor Shield: OLTP Runtime (ADR-010 §3, P2.1 §3)
ALTER ROLE aifina_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_runtime SET jit = 'off';
ALTER ROLE aifina_runtime SET transaction_timeout = '15s';
ALTER ROLE aifina_runtime SET statement_timeout = '5s';
ALTER ROLE aifina_runtime SET idle_in_transaction_session_timeout = '10s';
ALTER ROLE aifina_runtime SET lock_timeout = '2s';
ALTER ROLE aifina_runtime SET temp_file_limit = '256MB';
ALTER ROLE aifina_runtime SET search_path = public, axioma, ext;

-- Noisy Neighbor Shield: Isolated Batch Worker Pool
ALTER ROLE aifina_worker SET TimeZone = 'UTC';
ALTER ROLE aifina_worker SET jit = 'off';
ALTER ROLE aifina_worker SET transaction_timeout = '120s';
ALTER ROLE aifina_worker SET statement_timeout = '30s';
ALTER ROLE aifina_worker SET idle_in_transaction_session_timeout = '15s';
ALTER ROLE aifina_worker SET lock_timeout = '2s';
ALTER ROLE aifina_worker SET temp_file_limit = '512MB';
ALTER ROLE aifina_worker SET search_path = public, axioma, ext;

-- Control Plane Runtime Guardrails
ALTER ROLE aifina_cp_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_cp_runtime SET jit = 'off';
ALTER ROLE aifina_cp_runtime SET transaction_timeout = '10s';
ALTER ROLE aifina_cp_runtime SET statement_timeout = '3s';
ALTER ROLE aifina_cp_runtime SET lock_timeout = '2s';

-- Direct TCP :5432 Migration & REPACK (CONCURRENTLY) Coordinator
ALTER ROLE aifina_migrator SET TimeZone = 'UTC';
ALTER ROLE aifina_migrator SET lock_timeout = '5s';
ALTER ROLE aifina_migrator SET statement_timeout = '300s';

-- Isolated schemas & extensions (`btree_gist`, `pg_trgm` in `ext`)
CREATE SCHEMA IF NOT EXISTS ext    AUTHORIZATION aifina_owner;
CREATE SCHEMA IF NOT EXISTS axioma AUTHORIZATION aifina_owner;
CREATE EXTENSION IF NOT EXISTS btree_gist WITH SCHEMA ext;
CREATE EXTENSION IF NOT EXISTS pg_trgm    WITH SCHEMA ext;

REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public, ext, axioma
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;
GRANT CREATE ON SCHEMA public TO aifina_owner, aifina_migrator;
GRANT CREATE ON SCHEMA axioma TO aifina_owner, axioma_ledger_guard, aifina_migrator;

-- Workaround for PG 19.0 8 KiB WAL page-boundary bug in WAIT FOR LSN (v2/05 §5.1):
-- Advances LSN by +1 byte whenever pg_current_wal_insert_lsn() lands on an exact 8192-byte page boundary.
CREATE OR REPLACE FUNCTION axioma.wal_insert_end_lsn()
RETURNS pg_lsn
LANGUAGE sql
VOLATILE PARALLEL UNSAFE
AS $$
    SELECT CASE
        WHEN (pg_current_wal_insert_lsn() - '0/0'::pg_lsn) % 8192 = 0
            THEN pg_current_wal_insert_lsn() + 1
        ELSE pg_current_wal_insert_lsn()
    END;
$$;
ALTER FUNCTION axioma.wal_insert_end_lsn() OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.wal_insert_end_lsn() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO axioma_app, aifina_runtime, aifina_worker;
