-- =============================================================================
-- AiFina 2.0 — P2.3 Data Plane (Part 3/3): Least-Privilege SECURITY DEFINER
-- Migration Coordinator & Runtime Authority Lineage Helpers
-- Normative Sources: P2.3 §3.1, ADR-015, DDL 00 §3.2
-- =============================================================================

-- Drop legacy unrestricted transition helper so ordinary roles can NEVER clear quarantine
DROP FUNCTION IF EXISTS axioma.transition_runtime_lineage_dr(TEXT, TEXT, BIGINT, BIGINT, BOOLEAN, TEXT, BIGINT);

CREATE OR REPLACE FUNCTION axioma.seed_org_authority_and_epoch(
    p_org_id            TEXT,
    p_active_epoch      BIGINT,
    p_origin_lineage_id TEXT,
    p_active_lineage_id TEXT,
    p_writer_epoch      BIGINT,
    p_now_ms            BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN: % <> %', p_org_id, axioma.current_org_id()
            USING ERRCODE = '42501';
    END IF;

    INSERT INTO public.sys_org_local_epoch (
        org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, fenced_reason, updated_at
    ) VALUES (
        p_org_id, p_active_epoch, FALSE, FALSE, TRUE, NULL, p_now_ms
    )
    ON CONFLICT (org_id) DO UPDATE SET
        active_epoch = EXCLUDED.active_epoch,
        updated_at   = EXCLUDED.updated_at;

    INSERT INTO public.sys_runtime_lineage (
        org_id, origin_lineage_id, lineage_id, db_writer_epoch,
        last_external_effect_seq, high_water_hlc, fenced_read_only,
        reconciliation_status, updated_at
    ) VALUES (
        p_org_id, p_origin_lineage_id, p_active_lineage_id, p_writer_epoch,
        0, '0', FALSE, 'CLEAN', p_now_ms
    )
    ON CONFLICT (org_id) DO NOTHING;
END;
$$;
ALTER FUNCTION axioma.seed_org_authority_and_epoch(TEXT, BIGINT, TEXT, TEXT, BIGINT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.seed_org_authority_and_epoch(TEXT, BIGINT, TEXT, TEXT, BIGINT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.seed_org_authority_and_epoch(TEXT, BIGINT, TEXT, TEXT, BIGINT, BIGINT)
    TO aifina_migrator, axioma_ledger_guard;

CREATE OR REPLACE FUNCTION axioma.set_org_cdc_capture(
    p_org_id  TEXT,
    p_enabled BOOLEAN,
    p_now_ms  BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('org:' || p_org_id, 0));
    UPDATE public.sys_org_local_epoch
    SET cdc_capture_on = p_enabled,
        updated_at     = p_now_ms
    WHERE org_id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_LOCAL_EPOCH_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;
END;
$$;
ALTER FUNCTION axioma.set_org_cdc_capture(TEXT, BOOLEAN, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.set_org_cdc_capture(TEXT, BOOLEAN, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.set_org_cdc_capture(TEXT, BOOLEAN, BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.set_org_effect_admission(
    p_org_id TEXT,
    p_open   BOOLEAN,
    p_now_ms BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('org:' || p_org_id, 0));
    UPDATE public.sys_org_local_epoch
    SET effect_admission_open = p_open,
        updated_at            = p_now_ms
    WHERE org_id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_LOCAL_EPOCH_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;
END;
$$;
ALTER FUNCTION axioma.set_org_effect_admission(TEXT, BOOLEAN, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.set_org_effect_admission(TEXT, BOOLEAN, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.set_org_effect_admission(TEXT, BOOLEAN, BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.set_org_write_fence(
    p_org_id           TEXT,
    p_write_fenced     BOOLEAN,
    p_org_fence_state  TEXT,
    p_reason           TEXT,
    p_now_ms           BIGINT
)
RETURNS TEXT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_lsn TEXT;
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('org:' || p_org_id, 0));

    UPDATE public.core_organization
    SET write_fence_state = p_org_fence_state
    WHERE id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_NOT_FOUND: %', p_org_id USING ERRCODE = '42501';
    END IF;

    UPDATE public.sys_org_local_epoch
    SET write_fenced          = p_write_fenced,
        effect_admission_open = CASE
            WHEN p_write_fenced THEN FALSE
            WHEN p_org_fence_state = 'ACTIVE' THEN TRUE
            ELSE effect_admission_open
        END,
        fenced_reason         = p_reason,
        updated_at            = p_now_ms
    WHERE org_id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_LOCAL_EPOCH_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;

    SELECT pg_current_wal_insert_lsn()::text INTO v_lsn;
    RETURN v_lsn;
END;
$$;
ALTER FUNCTION axioma.set_org_write_fence(TEXT, BOOLEAN, TEXT, TEXT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.set_org_write_fence(TEXT, BOOLEAN, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.set_org_write_fence(TEXT, BOOLEAN, TEXT, TEXT, BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.promote_org_local_epoch(
    p_org_id    TEXT,
    p_new_epoch BIGINT,
    p_now_ms    BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('org:' || p_org_id, 0));

    UPDATE public.core_organization
    SET placement_epoch   = p_new_epoch,
        write_fence_state = 'ACTIVE'
    WHERE id = p_org_id;

    UPDATE public.sys_org_local_epoch
    SET active_epoch          = p_new_epoch,
        write_fenced          = FALSE,
        effect_admission_open = TRUE,
        fenced_reason         = NULL,
        updated_at            = p_now_ms
    WHERE org_id = p_org_id;
END;
$$;
ALTER FUNCTION axioma.promote_org_local_epoch(TEXT, BIGINT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.promote_org_local_epoch(TEXT, BIGINT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.promote_org_local_epoch(TEXT, BIGINT, BIGINT) TO aifina_migrator;

CREATE OR REPLACE FUNCTION axioma.ack_migration_cdc_batch(
    p_org_id    TEXT,
    p_cdc_seqs  BIGINT[],
    p_now_ms    BIGINT
)
RETURNS TABLE (
    cdc_seq             BIGINT,
    table_name          TEXT,
    op_kind             TEXT,
    old_row_payload_jcs TEXT,
    row_payload_jcs     TEXT
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    RETURN QUERY
    UPDATE public.sys_migration_cdc_log l
    SET applied_at = p_now_ms
    WHERE l.org_id = p_org_id
      AND l.cdc_seq = ANY(p_cdc_seqs)
      AND l.applied_at IS NULL
    RETURNING l.cdc_seq, l.table_name, l.op_kind, l.old_row_payload_jcs, l.row_payload_jcs;
END;
$$;
ALTER FUNCTION axioma.ack_migration_cdc_batch(TEXT, BIGINT[], BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.ack_migration_cdc_batch(TEXT, BIGINT[], BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.ack_migration_cdc_batch(TEXT, BIGINT[], BIGINT) TO aifina_migrator;

-- Ordinary roles may ONLY tighten quarantine (NEVER clear fence or set CLEAN!)
CREATE OR REPLACE FUNCTION axioma.quarantine_runtime_lineage(
    p_org_id                TEXT,
    p_reconciliation_status TEXT,
    p_now_ms                BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    IF p_reconciliation_status NOT IN ('FENCED_RECONCILIATION_MODE', 'CLONED_INSTANCE_READ_ONLY') THEN
        RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: quarantine helper forbids status %', p_reconciliation_status
            USING ERRCODE = '42501';
    END IF;
    UPDATE public.sys_runtime_lineage
    SET fenced_read_only      = TRUE,
        reconciliation_status = p_reconciliation_status,
        updated_at            = p_now_ms
    WHERE org_id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_RUNTIME_LINEAGE_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;
END;
$$;
ALTER FUNCTION axioma.quarantine_runtime_lineage(TEXT, TEXT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.quarantine_runtime_lineage(TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.quarantine_runtime_lineage(TEXT, TEXT, BIGINT)
    TO aifina_migrator, aifina_runtime, aifina_worker;

-- Ordinary roles may advance effect sequence monotonically ONLY while CLEAN and unfenced
CREATE OR REPLACE FUNCTION axioma.advance_runtime_lineage_effect_seq(
    p_org_id         TEXT,
    p_new_effect_seq BIGINT,
    p_now_ms         BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    UPDATE public.sys_runtime_lineage
    SET last_external_effect_seq = GREATEST(last_external_effect_seq, p_new_effect_seq),
        updated_at               = p_now_ms
    WHERE org_id = p_org_id
      AND fenced_read_only = FALSE
      AND reconciliation_status = 'CLEAN';
    IF NOT FOUND THEN
        RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: cannot advance effect seq on fenced org %', p_org_id
            USING ERRCODE = '55000';
    END IF;
END;
$$;
ALTER FUNCTION axioma.advance_runtime_lineage_effect_seq(TEXT, BIGINT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.advance_runtime_lineage_effect_seq(TEXT, BIGINT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.advance_runtime_lineage_effect_seq(TEXT, BIGINT, BIGINT)
    TO aifina_migrator, aifina_runtime, aifina_worker;

-- Privileged DR clearance promotion: ONLY aifina_migrator/axioma_ledger_guard, requires signed clearance + epoch bump!
CREATE OR REPLACE FUNCTION axioma.promote_runtime_lineage_dr(
    p_org_id             TEXT,
    p_new_lineage_id     TEXT,
    p_new_writer_epoch   BIGINT,
    p_new_effect_seq     BIGINT,
    p_clearance_jcs      TEXT,
    p_clearance_sig_hex  TEXT,
    p_now_ms             BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    IF p_org_id IS DISTINCT FROM axioma.current_org_id() THEN
        RAISE EXCEPTION 'ERR_CROSS_ORG_FORBIDDEN' USING ERRCODE = '42501';
    END IF;
    IF p_clearance_jcs IS NULL OR p_clearance_jcs::jsonb IS NULL THEN
        RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: signed clearance JCS required' USING ERRCODE = '42501';
    END IF;
    IF p_clearance_sig_hex IS NULL OR p_clearance_sig_hex !~ '^[0-9a-f]{128}$' THEN
        RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: 64-byte Ed25519 clearance signature hex required' USING ERRCODE = '42501';
    END IF;
    UPDATE public.sys_runtime_lineage
    SET lineage_id               = p_new_lineage_id,
        db_writer_epoch          = p_new_writer_epoch,
        last_external_effect_seq = GREATEST(last_external_effect_seq, p_new_effect_seq),
        fenced_read_only         = FALSE,
        reconciliation_status    = 'CLEAN',
        last_clearance_jcs       = p_clearance_jcs,
        last_clearance_sig_hex   = p_clearance_sig_hex,
        updated_at               = p_now_ms
    WHERE org_id = p_org_id
      AND p_new_writer_epoch > db_writer_epoch;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: DR promotion rejected (missing lineage or non-monotonic epoch)'
            USING ERRCODE = '42501';
    END IF;
END;
$$;
ALTER FUNCTION axioma.promote_runtime_lineage_dr(TEXT, TEXT, BIGINT, BIGINT, TEXT, TEXT, BIGINT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.promote_runtime_lineage_dr(TEXT, TEXT, BIGINT, BIGINT, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.promote_runtime_lineage_dr(TEXT, TEXT, BIGINT, BIGINT, TEXT, TEXT, BIGINT)
    TO aifina_migrator, axioma_ledger_guard;
