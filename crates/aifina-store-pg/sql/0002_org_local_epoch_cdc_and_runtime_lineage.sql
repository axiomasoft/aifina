-- =============================================================================
-- AiFina 2.0 — P2.3 Data Plane (Part 1/2): Local Placement Epoch, CDC Log &
-- Receipts, Crash-Atomic Digest State, Runtime Lineage, Sync Seq & Effect Intent
-- Normative Sources: P2.3 §3.1, Material #23 §2.1, DDL 00 §3.2
-- =============================================================================

-- 1. Per-org local placement epoch, cutover write fence & external effect admission
CREATE TABLE IF NOT EXISTS public.sys_org_local_epoch (
    org_id                TEXT COLLATE "C" PRIMARY KEY,
    active_epoch          BIGINT NOT NULL DEFAULT 1 CHECK (active_epoch >= 1),
    write_fenced          BOOLEAN NOT NULL DEFAULT FALSE,
    cdc_capture_on        BOOLEAN NOT NULL DEFAULT FALSE,
    effect_admission_open BOOLEAN NOT NULL DEFAULT TRUE,
    fenced_reason         TEXT COLLATE "C",
    updated_at            BIGINT NOT NULL
);
ALTER TABLE public.sys_org_local_epoch
    ADD COLUMN IF NOT EXISTS effect_admission_open BOOLEAN NOT NULL DEFAULT TRUE;
CALL axioma.install_paired_force_rls('public', 'sys_org_local_epoch', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 2. Per-org CDC capture log (out-of-order commits handled via applied_at IS NULL)
CREATE TABLE IF NOT EXISTS public.sys_migration_cdc_log (
    cdc_seq             BIGINT GENERATED ALWAYS AS IDENTITY,
    org_id              TEXT COLLATE "C" NOT NULL,
    table_name          TEXT COLLATE "C" NOT NULL,
    op_kind             TEXT COLLATE "C" NOT NULL CHECK (op_kind IN ('I', 'U', 'D')),
    pk_tuple_jcs        TEXT COLLATE "C" NOT NULL CHECK (pk_tuple_jcs::jsonb IS NOT NULL),
    row_payload_jcs     TEXT COLLATE "C" CHECK (row_payload_jcs IS NULL OR row_payload_jcs::jsonb IS NOT NULL),
    old_row_payload_jcs TEXT COLLATE "C" CHECK (old_row_payload_jcs IS NULL OR old_row_payload_jcs::jsonb IS NOT NULL),
    recorded_at         BIGINT NOT NULL,
    applied_at          BIGINT,
    PRIMARY KEY (org_id, cdc_seq)
);
CREATE INDEX IF NOT EXISTS idx_sys_migration_cdc_log_seq
    ON public.sys_migration_cdc_log (org_id, cdc_seq ASC);
CREATE INDEX IF NOT EXISTS idx_sys_migration_cdc_log_unapplied
    ON public.sys_migration_cdc_log (org_id, cdc_seq ASC)
    WHERE applied_at IS NULL;
CALL axioma.install_paired_force_rls('public', 'sys_migration_cdc_log', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);
REVOKE UPDATE, DELETE ON TABLE public.sys_migration_cdc_log FROM axioma_app, aifina_runtime, aifina_worker;
GRANT USAGE, SELECT ON SEQUENCE public.sys_migration_cdc_log_cdc_seq_seq
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;

-- 3. Target-side idempotent CDC receipt table ((org_id, job_id, cdc_seq))
CREATE TABLE IF NOT EXISTS public.sys_migration_cdc_receipt (
    org_id        TEXT COLLATE "C" NOT NULL,
    job_id        TEXT COLLATE "C" NOT NULL,
    cdc_seq       BIGINT NOT NULL,
    applied_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, job_id, cdc_seq)
);
CALL axioma.install_paired_force_rls('public', 'sys_migration_cdc_receipt', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 4. Crash-atomic target-side migration digest, dirty-bucket & baseline bucket-digest state (co-committed with CDC receipts)
CREATE TABLE IF NOT EXISTS public.sys_migration_digest_state (
    org_id              TEXT COLLATE "C" NOT NULL,
    job_id              TEXT COLLATE "C" NOT NULL,
    table_name          TEXT COLLATE "C" NOT NULL,
    row_count           BIGINT NOT NULL DEFAULT 0 CHECK (row_count >= 0),
    xor_digest_hex      TEXT COLLATE "C" NOT NULL CHECK (xor_digest_hex ~ '^[0-9a-f]{64}$'),
    dirty_buckets_json  TEXT COLLATE "C" NOT NULL DEFAULT '[]' CHECK (dirty_buckets_json::jsonb IS NOT NULL),
    bucket_digests_json TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (bucket_digests_json::jsonb IS NOT NULL),
    updated_at_ms       BIGINT NOT NULL,
    PRIMARY KEY (org_id, job_id, table_name)
);
ALTER TABLE public.sys_migration_digest_state
    ADD COLUMN IF NOT EXISTS bucket_digests_json TEXT COLLATE "C" NOT NULL DEFAULT '{}';
CALL axioma.install_paired_force_rls('public', 'sys_migration_digest_state', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 5. Runtime instance lineage & reconciliation state (origin_lineage_id immutable; clearance required to exit fence)
CREATE TABLE IF NOT EXISTS public.sys_runtime_lineage (
    org_id                    TEXT COLLATE "C" PRIMARY KEY,
    origin_lineage_id         TEXT COLLATE "C" NOT NULL,
    lineage_id                TEXT COLLATE "C" NOT NULL,
    db_writer_epoch           BIGINT NOT NULL DEFAULT 1 CHECK (db_writer_epoch >= 1),
    last_external_effect_seq  BIGINT NOT NULL DEFAULT 0 CHECK (last_external_effect_seq >= 0),
    high_water_hlc            TEXT COLLATE "C" NOT NULL DEFAULT '0',
    fenced_read_only          BOOLEAN NOT NULL DEFAULT FALSE,
    reconciliation_status     TEXT COLLATE "C" NOT NULL DEFAULT 'CLEAN'
        CHECK (reconciliation_status IN ('CLEAN', 'FENCED_RECONCILIATION_MODE', 'CLONED_INSTANCE_READ_ONLY')),
    last_clearance_jcs        TEXT COLLATE "C"
        CHECK (last_clearance_jcs IS NULL OR last_clearance_jcs::jsonb IS NOT NULL),
    last_clearance_sig_hex    TEXT COLLATE "C"
        CHECK (last_clearance_sig_hex IS NULL OR last_clearance_sig_hex ~ '^[0-9a-f]{128}$'),
    updated_at                BIGINT NOT NULL
);
ALTER TABLE public.sys_runtime_lineage
    ADD COLUMN IF NOT EXISTS last_clearance_jcs TEXT COLLATE "C";
ALTER TABLE public.sys_runtime_lineage
    ADD COLUMN IF NOT EXISTS last_clearance_sig_hex TEXT COLLATE "C";
CALL axioma.install_paired_force_rls('public', 'sys_runtime_lineage', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE OR REPLACE FUNCTION axioma.fn_guard_sys_runtime_lineage()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.origin_lineage_id IS DISTINCT FROM OLD.origin_lineage_id THEN
        RAISE EXCEPTION 'ERR_ORIGIN_LINEAGE_IMMUTABLE: origin_lineage_id cannot be mutated (% -> %)',
            OLD.origin_lineage_id, NEW.origin_lineage_id
            USING ERRCODE = '55000';
    END IF;
    IF NEW.db_writer_epoch < OLD.db_writer_epoch THEN
        RAISE EXCEPTION 'ERR_WRITER_EPOCH_ROLLBACK: db_writer_epoch cannot decrease (% -> %)',
            OLD.db_writer_epoch, NEW.db_writer_epoch
            USING ERRCODE = '55000';
    END IF;
    IF NEW.last_external_effect_seq < OLD.last_external_effect_seq THEN
        RAISE EXCEPTION 'ERR_EFFECT_SEQ_ROLLBACK: last_external_effect_seq cannot decrease (% -> %)',
            OLD.last_external_effect_seq, NEW.last_external_effect_seq
            USING ERRCODE = '55000';
    END IF;
    IF (OLD.fenced_read_only OR OLD.reconciliation_status <> 'CLEAN')
       AND (NOT NEW.fenced_read_only OR NEW.reconciliation_status = 'CLEAN') THEN
        IF NEW.last_clearance_jcs IS NULL
           OR NEW.last_clearance_sig_hex IS NULL
           OR NEW.last_clearance_sig_hex !~ '^[0-9a-f]{128}$'
           OR NEW.db_writer_epoch <= OLD.db_writer_epoch THEN
            RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: clearing quarantine requires signed reconciliation clearance and writer epoch bump'
                USING ERRCODE = '42501';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_sys_runtime_lineage() OWNER TO aifina_owner;

DROP TRIGGER IF EXISTS trg_sys_runtime_lineage_immutable_origin ON public.sys_runtime_lineage;
CREATE TRIGGER trg_sys_runtime_lineage_immutable_origin
    BEFORE UPDATE ON public.sys_runtime_lineage
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_sys_runtime_lineage();

-- 6. Per-tenant monotonic sync sequence & entity changelog (Offline Sync)
CREATE TABLE IF NOT EXISTS public.sys_tenant_sync_seq (
    org_id          TEXT COLLATE "C" PRIMARY KEY,
    last_commit_seq BIGINT NOT NULL DEFAULT 0 CHECK (last_commit_seq >= 0)
);
CALL axioma.install_paired_force_rls('public', 'sys_tenant_sync_seq', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE TABLE IF NOT EXISTS public.sync_entity_changelog (
    org_id            TEXT COLLATE "C" NOT NULL,
    entity_table      TEXT COLLATE "C" NOT NULL,
    id                TEXT COLLATE "C" NOT NULL,
    server_commit_seq BIGINT NOT NULL,
    op_kind           TEXT COLLATE "C" NOT NULL
        CHECK (op_kind IN ('UPSERT', 'SUPERSEDE', 'TOMBSTONE_DRAFT', 'POSTED_SEAL')),
    row_version       BIGINT NOT NULL CHECK (row_version >= 1),
    payload_jcs       TEXT COLLATE "C" NOT NULL CHECK (payload_jcs::jsonb IS NOT NULL),
    updated_at_ms     BIGINT NOT NULL,
    PRIMARY KEY (org_id, id)
);
CREATE INDEX IF NOT EXISTS idx_sync_entity_changelog_cursor
    ON public.sync_entity_changelog (org_id, server_commit_seq ASC, id ASC);
CALL axioma.install_paired_force_rls('public', 'sync_entity_changelog', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- 7. External effect intent ledger + fail-closed effect admission guard
CREATE TABLE IF NOT EXISTS public.sys_external_effect_intent (
    org_id               TEXT COLLATE "C" NOT NULL,
    cmd_id               TEXT COLLATE "C" NOT NULL,
    idempotency_key      TEXT COLLATE "C" NOT NULL,
    effect_seq           BIGINT NOT NULL CHECK (effect_seq >= 1),
    placement_epoch      BIGINT NOT NULL CHECK (placement_epoch >= 1),
    writer_epoch         BIGINT NOT NULL CHECK (writer_epoch >= 1),
    gateway_kind         TEXT COLLATE "C" NOT NULL,
    payload_jcs          TEXT COLLATE "C" NOT NULL CHECK (payload_jcs::jsonb IS NOT NULL),
    state                TEXT COLLATE "C" NOT NULL
        CHECK (state IN ('QUEUED', 'DISPATCHING', 'SENT', 'SENT_EXTERNAL_RECONCILED', 'QUARANTINED_AMBIGUOUS')),
    external_receipt_ref TEXT COLLATE "C",
    updated_at_ms        BIGINT NOT NULL,
    PRIMARY KEY (org_id, cmd_id),
    UNIQUE (org_id, idempotency_key)
);
CALL axioma.install_paired_force_rls('public', 'sys_external_effect_intent', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE OR REPLACE FUNCTION axioma.fn_guard_effect_admission()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_open   BOOLEAN;
    v_fenced BOOLEAN;
    v_org_id TEXT := CASE WHEN TG_OP = 'DELETE' THEN OLD.org_id ELSE NEW.org_id END;
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM pg_advisory_xact_lock_shared(hashtextextended('org:' || v_org_id, 0));
        SELECT effect_admission_open, write_fenced
        INTO v_open, v_fenced
        FROM public.sys_org_local_epoch
        WHERE org_id = v_org_id;

        IF NOT FOUND OR v_fenced OR NOT v_open THEN
            RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: external effect intent DELETE denied for fenced org %', v_org_id
                USING ERRCODE = '55000';
        END IF;
        RETURN OLD;
    END IF;

    IF TG_OP = 'INSERT' THEN
        PERFORM pg_advisory_xact_lock_shared(hashtextextended('org:' || v_org_id, 0));
        SELECT effect_admission_open, write_fenced
        INTO v_open, v_fenced
        FROM public.sys_org_local_epoch
        WHERE org_id = v_org_id;

        IF NOT FOUND OR v_fenced OR NOT v_open THEN
            RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: external effect admission closed for org %', v_org_id
                USING ERRCODE = '55000';
        END IF;
    ELSIF TG_OP = 'UPDATE' THEN
        PERFORM pg_advisory_xact_lock_shared(hashtextextended('org:' || v_org_id, 0));
        SELECT effect_admission_open, write_fenced
        INTO v_open, v_fenced
        FROM public.sys_org_local_epoch
        WHERE org_id = v_org_id;

        IF NOT FOUND OR v_fenced THEN
            RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: external effect intent UPDATE denied for fenced org %', v_org_id
                USING ERRCODE = '55000';
        END IF;
        IF NOT (OLD.state IN ('QUEUED', 'DISPATCHING') AND NEW.state IN ('SENT_EXTERNAL_RECONCILED', 'QUARANTINED_AMBIGUOUS'))
           AND NOT v_open THEN
            RAISE EXCEPTION 'AXIOMA_PLACEMENT_FENCED: external effect admission closed for org %', v_org_id
                USING ERRCODE = '55000';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_effect_admission() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_effect_admission() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_guard_effect_admission()
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;

DROP TRIGGER IF EXISTS trg_sys_external_effect_intent_admission ON public.sys_external_effect_intent;
CREATE TRIGGER trg_sys_external_effect_intent_admission
    BEFORE INSERT OR UPDATE OR DELETE ON public.sys_external_effect_intent
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_effect_admission();

-- 8. Ownership, parameter & least-privilege table grants (ordinary roles CANNOT mutate epoch/lineage tables!)
ALTER TABLE public.sys_org_local_epoch        OWNER TO aifina_owner;
ALTER TABLE public.sys_migration_cdc_log      OWNER TO aifina_owner;
ALTER TABLE public.sys_migration_cdc_receipt  OWNER TO aifina_owner;
ALTER TABLE public.sys_migration_digest_state OWNER TO aifina_owner;
ALTER TABLE public.sys_runtime_lineage        OWNER TO aifina_owner;
ALTER TABLE public.sys_tenant_sync_seq        OWNER TO aifina_owner;
ALTER TABLE public.sync_entity_changelog      OWNER TO aifina_owner;
ALTER TABLE public.sys_external_effect_intent OWNER TO aifina_owner;

GRANT SET ON PARAMETER session_replication_role TO aifina_migrator;

REVOKE INSERT, UPDATE, DELETE ON TABLE
    public.sys_org_local_epoch,
    public.sys_runtime_lineage
    FROM axioma_app, aifina_runtime, aifina_worker;

GRANT SELECT ON TABLE
    public.sys_org_local_epoch,
    public.sys_runtime_lineage
    TO axioma_app, aifina_runtime, aifina_worker;

GRANT SELECT, INSERT, UPDATE ON TABLE
    public.sys_tenant_sync_seq,
    public.sync_entity_changelog,
    public.sys_external_effect_intent
    TO axioma_app, aifina_runtime, aifina_worker;

GRANT SELECT, INSERT ON TABLE public.sys_migration_cdc_log
    TO axioma_app, aifina_runtime, aifina_worker;

GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE
    public.sys_migration_cdc_receipt,
    public.sys_migration_digest_state
    TO aifina_migrator, axioma_ledger_guard;
