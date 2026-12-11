-- =============================================================================
-- AiFina 2.0 — Control Plane (`aifina_cp`) P2.3 Additive Migration
-- Serialized Cutover CAS / Durable Abort + Runtime Authority Ledger Helpers
-- =============================================================================

ALTER TABLE aifina_cp.cp_runtime_authority_ledger
    ADD COLUMN IF NOT EXISTS origin_lineage_id TEXT COLLATE "C";

UPDATE aifina_cp.cp_runtime_authority_ledger
SET origin_lineage_id = active_writer_lineage_id
WHERE origin_lineage_id IS NULL;

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_authority_origin_immutable()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF OLD.origin_lineage_id IS NOT NULL
       AND NEW.origin_lineage_id IS DISTINCT FROM OLD.origin_lineage_id THEN
        RAISE EXCEPTION 'ERR_CP_ORIGIN_LINEAGE_IMMUTABLE: origin_lineage_id cannot change (% -> %)',
            OLD.origin_lineage_id, NEW.origin_lineage_id
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_authority_origin_immutable() OWNER TO aifina_cp_owner;

DROP TRIGGER IF EXISTS trg_cp_authority_origin_immutable ON aifina_cp.cp_runtime_authority_ledger;
CREATE TRIGGER trg_cp_authority_origin_immutable
    BEFORE UPDATE ON aifina_cp.cp_runtime_authority_ledger
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_authority_origin_immutable();

-- Serialized cutover commit: locks cp_mode_migration_job FOR UPDATE before invoking cp_cas_placement,
-- guaranteeing any aborted job attempt can never execute a delayed CAS.
CREATE OR REPLACE FUNCTION aifina_cp.cp_commit_migration_cas(
    p_org_id                TEXT,
    p_job_id                TEXT,
    p_expected_epoch        BIGINT,
    p_new_pod_id            TEXT,
    p_new_db_name           TEXT,
    p_fence_duration_ms     INTEGER,
    p_cutoff_wal_lsn        TEXT,
    p_cutoff_cdc_seq        BIGINT,
    p_snapshot_digest       TEXT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_job_state   TEXT;
    v_src_epoch   BIGINT;
    v_next_epoch  BIGINT;
BEGIN
    SELECT state, source_epoch
    INTO v_job_state, v_src_epoch
    FROM aifina_cp.cp_mode_migration_job
    WHERE id = p_job_id
      AND org_id = p_org_id
    FOR UPDATE;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_JOB_NOT_FOUND: job % for org % not found', p_job_id, p_org_id
            USING ERRCODE = '55000';
    END IF;

    IF v_job_state = 'ABORTED_ROLLED_BACK' THEN
        RAISE EXCEPTION 'ERR_CP_JOB_ALREADY_ABORTED: job % was durably aborted; delayed CAS rejected',
            p_job_id USING ERRCODE = '55000';
    END IF;

    IF v_job_state <> 'WRITE_FENCED_CUTOVER' THEN
        RAISE EXCEPTION 'ERR_CP_JOB_INVALID_STATE: job % in state %', p_job_id, v_job_state
            USING ERRCODE = '55000';
    END IF;

    IF v_src_epoch <> p_expected_epoch THEN
        RAISE EXCEPTION 'ERR_CP_EPOCH_MISMATCH: job % source_epoch % <> expected %',
            p_job_id, v_src_epoch, p_expected_epoch USING ERRCODE = '40001';
    END IF;

    v_next_epoch := aifina_cp.cp_cas_placement(
        p_org_id, p_expected_epoch, p_new_pod_id, p_new_db_name, 'ACTIVE'
    );

    UPDATE aifina_cp.cp_mode_migration_job
    SET state                 = 'SUCCEEDED',
        fence_duration_ms     = p_fence_duration_ms,
        cutoff_wal_lsn        = p_cutoff_wal_lsn,
        cutoff_cdc_seq        = p_cutoff_cdc_seq,
        snapshot_digest       = p_snapshot_digest,
        ledger_dr_cr_verified = TRUE,
        completed_at          = now()
    WHERE id = p_job_id;

    UPDATE aifina_cp.cp_runtime_authority_ledger
    SET pod_id          = p_new_pod_id,
        placement_epoch = v_next_epoch,
        updated_at      = now()
    WHERE org_id = p_org_id;

    RETURN v_next_epoch;
END;
$$;
ALTER FUNCTION aifina_cp.cp_commit_migration_cas(TEXT, TEXT, BIGINT, TEXT, TEXT, INTEGER, TEXT, BIGINT, TEXT)
    OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_commit_migration_cas(TEXT, TEXT, BIGINT, TEXT, TEXT, INTEGER, TEXT, BIGINT, TEXT)
    FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_commit_migration_cas(TEXT, TEXT, BIGINT, TEXT, TEXT, INTEGER, TEXT, BIGINT, TEXT)
    TO aifina_cp_runtime;

-- Serialized durable abort: locks cp_mode_migration_job FOR UPDATE, checks cp_tenant_placement
-- against THIS job's exact source/target pod and epochs, and distinguishes ALREADY_COMMITTED
-- (only when THIS job succeeded and placement is still at its target pod/epoch) from SUPERSEDED
-- (stale job whose placement has since moved elsewhere).
CREATE OR REPLACE FUNCTION aifina_cp.cp_abort_migration_job(
    p_org_id                TEXT,
    p_job_id                TEXT,
    p_expected_source_epoch BIGINT,
    p_reason                TEXT
)
RETURNS TABLE (
    outcome       TEXT,
    current_epoch BIGINT,
    current_pod_id TEXT
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_job_state    TEXT;
    v_src_pod      TEXT;
    v_dst_pod      TEXT;
    v_src_epoch    BIGINT;
    v_dst_epoch    BIGINT;
    v_cur_epoch    BIGINT;
    v_cur_pod      TEXT;
BEGIN
    SELECT j.state, j.source_pod_id, j.target_pod_id, j.source_epoch, j.target_epoch
    INTO v_job_state, v_src_pod, v_dst_pod, v_src_epoch, v_dst_epoch
    FROM aifina_cp.cp_mode_migration_job j
    WHERE j.id = p_job_id
      AND j.org_id = p_org_id
    FOR UPDATE;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_JOB_NOT_FOUND: job % for org % not found', p_job_id, p_org_id
            USING ERRCODE = '55000';
    END IF;

    SELECT p.placement_epoch, p.pod_id
    INTO v_cur_epoch, v_cur_pod
    FROM aifina_cp.cp_tenant_placement p
    WHERE p.org_id = p_org_id
    FOR SHARE;

    IF v_job_state = 'SUCCEEDED' THEN
        IF v_cur_epoch = v_dst_epoch AND v_cur_pod = v_dst_pod THEN
            RETURN QUERY SELECT 'ALREADY_COMMITTED'::TEXT, v_cur_epoch, v_cur_pod;
        ELSE
            RETURN QUERY SELECT 'SUPERSEDED'::TEXT, v_cur_epoch, v_cur_pod;
        END IF;
        RETURN;
    END IF;

    IF v_job_state = 'ABORTED_ROLLED_BACK' THEN
        IF v_cur_epoch = p_expected_source_epoch
           AND v_cur_epoch = v_src_epoch
           AND v_cur_pod = v_src_pod THEN
            RETURN QUERY SELECT 'ALREADY_ABORTED'::TEXT, v_cur_epoch, v_cur_pod;
        ELSE
            RETURN QUERY SELECT 'SUPERSEDED'::TEXT, v_cur_epoch, v_cur_pod;
        END IF;
        RETURN;
    END IF;

    IF v_cur_epoch <> p_expected_source_epoch
       OR v_cur_epoch <> v_src_epoch
       OR v_cur_pod <> v_src_pod THEN
        UPDATE aifina_cp.cp_mode_migration_job
        SET state        = 'ABORTED_ROLLED_BACK',
            error_detail = p_reason || ' [superseded by newer placement]',
            completed_at = now()
        WHERE id = p_job_id;
        RETURN QUERY SELECT 'SUPERSEDED'::TEXT, v_cur_epoch, v_cur_pod;
        RETURN;
    END IF;

    UPDATE aifina_cp.cp_mode_migration_job
    SET state        = 'ABORTED_ROLLED_BACK',
        error_detail = p_reason,
        completed_at = now()
    WHERE id = p_job_id;

    RETURN QUERY SELECT 'ABORTED'::TEXT, v_cur_epoch, v_cur_pod;
END;
$$;
ALTER FUNCTION aifina_cp.cp_abort_migration_job(TEXT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_abort_migration_job(TEXT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_abort_migration_job(TEXT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;

-- Authority ledger registration, PITR fence bump, effect high-water CAS, and DR promotion
CREATE OR REPLACE FUNCTION aifina_cp.cp_register_authority_ledger(
    p_org_id            TEXT,
    p_pod_id            TEXT,
    p_placement_epoch   BIGINT,
    p_origin_lineage_id TEXT,
    p_active_lineage_id TEXT,
    p_high_water_hlc    TEXT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    INSERT INTO aifina_cp.cp_runtime_authority_ledger (
        org_id, pod_id, placement_epoch, origin_lineage_id,
        active_writer_lineage_id, expected_writer_epoch, effect_lease_epoch,
        high_water_effect_seq, high_water_hlc, fenced_pitr_quarantine
    ) VALUES (
        p_org_id, p_pod_id, p_placement_epoch, p_origin_lineage_id,
        p_active_lineage_id, 1, 1, 0, p_high_water_hlc, FALSE
    )
    ON CONFLICT (org_id) DO NOTHING;
END;
$$;
ALTER FUNCTION aifina_cp.cp_register_authority_ledger(TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_register_authority_ledger(TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_register_authority_ledger(TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_bump_writer_epoch_for_pitr(
    p_org_id                TEXT,
    p_expected_writer_epoch BIGINT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next BIGINT;
BEGIN
    UPDATE aifina_cp.cp_runtime_authority_ledger
    SET expected_writer_epoch  = expected_writer_epoch + 1,
        effect_lease_epoch     = effect_lease_epoch + 1,
        fenced_pitr_quarantine = TRUE,
        updated_at             = now()
    WHERE org_id = p_org_id
      AND expected_writer_epoch = p_expected_writer_epoch
    RETURNING expected_writer_epoch INTO v_next;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_WRITER_EPOCH_CAS: PITR epoch bump failed for org %', p_org_id
            USING ERRCODE = '55000';
    END IF;
    RETURN v_next;
END;
$$;
ALTER FUNCTION aifina_cp.cp_bump_writer_epoch_for_pitr(TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_bump_writer_epoch_for_pitr(TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_bump_writer_epoch_for_pitr(TEXT, BIGINT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_advance_high_water_effect_seq(
    p_org_id                    TEXT,
    p_expected_placement_epoch  BIGINT,
    p_expected_writer_epoch     BIGINT,
    p_active_lineage_id         TEXT,
    p_new_effect_seq            BIGINT,
    p_new_hlc                   TEXT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_cur_lineage TEXT;
    v_cur_epoch   BIGINT;
    v_quarantined BOOLEAN;
    v_hw          BIGINT;
BEGIN
    SELECT active_writer_lineage_id, expected_writer_epoch, fenced_pitr_quarantine, high_water_effect_seq
    INTO v_cur_lineage, v_cur_epoch, v_quarantined, v_hw
    FROM aifina_cp.cp_runtime_authority_ledger
    WHERE org_id = p_org_id
    FOR UPDATE;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_AUTHORITY_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;

    IF v_cur_lineage <> p_active_lineage_id OR v_cur_epoch <> p_expected_writer_epoch THEN
        RAISE EXCEPTION 'WRITER_SUPERSEDED_BY_RECOVERY: org % active=(%, epoch %) <> caller=(%, epoch %)',
            p_org_id, v_cur_lineage, v_cur_epoch, p_active_lineage_id, p_expected_writer_epoch
            USING ERRCODE = '55000';
    END IF;

    IF v_quarantined THEN
        RAISE EXCEPTION 'AXIOMA_AUTHORITY_FENCED: org % is in PITR quarantine', p_org_id
            USING ERRCODE = '55000';
    END IF;

    IF p_new_effect_seq < v_hw THEN
        RAISE EXCEPTION 'ERR_EFFECT_SEQ_REGRESSION: % < %', p_new_effect_seq, v_hw
            USING ERRCODE = '55000';
    END IF;

    UPDATE aifina_cp.cp_runtime_authority_ledger
    SET high_water_effect_seq = p_new_effect_seq,
        high_water_hlc        = p_new_hlc,
        updated_at            = now()
    WHERE org_id = p_org_id
      AND placement_epoch = p_expected_placement_epoch
      AND expected_writer_epoch = p_expected_writer_epoch
      AND active_writer_lineage_id = p_active_lineage_id
      AND fenced_pitr_quarantine = FALSE
    RETURNING high_water_effect_seq INTO v_hw;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_AUTHORITY_CAS: placement or authority state changed for org %', p_org_id
            USING ERRCODE = '55000';
    END IF;
    RETURN v_hw;
END;
$$;
ALTER FUNCTION aifina_cp.cp_advance_high_water_effect_seq(TEXT, BIGINT, BIGINT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_advance_high_water_effect_seq(TEXT, BIGINT, BIGINT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_advance_high_water_effect_seq(TEXT, BIGINT, BIGINT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_promote_dr_writer(
    p_org_id                   TEXT,
    p_expected_writer_epoch    BIGINT,
    p_new_active_lineage_id    TEXT,
    p_reconciled_effect_seq    BIGINT,
    p_new_hlc                  TEXT
)
RETURNS TABLE (
    promoted_writer_epoch BIGINT,
    promoted_effect_seq   BIGINT,
    origin_lineage_id     TEXT
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    RETURN QUERY
    UPDATE aifina_cp.cp_runtime_authority_ledger l
    SET previous_writer_lineage_id = l.active_writer_lineage_id,
        active_writer_lineage_id   = p_new_active_lineage_id,
        expected_writer_epoch      = GREATEST(l.expected_writer_epoch, p_expected_writer_epoch) + 1,
        effect_lease_epoch         = l.effect_lease_epoch + 1,
        high_water_effect_seq      = GREATEST(l.high_water_effect_seq, p_reconciled_effect_seq),
        high_water_hlc             = p_new_hlc,
        fenced_pitr_quarantine     = FALSE,
        last_dr_promoted_at        = now(),
        updated_at                 = now()
    WHERE l.org_id = p_org_id
      AND l.expected_writer_epoch >= p_expected_writer_epoch
    RETURNING l.expected_writer_epoch, l.high_water_effect_seq, l.origin_lineage_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_AUTHORITY_MISSING: %', p_org_id USING ERRCODE = '42501';
    END IF;
END;
$$;
ALTER FUNCTION aifina_cp.cp_promote_dr_writer(TEXT, BIGINT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_promote_dr_writer(TEXT, BIGINT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_promote_dr_writer(TEXT, BIGINT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;
