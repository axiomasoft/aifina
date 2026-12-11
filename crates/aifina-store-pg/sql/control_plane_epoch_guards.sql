
-- =============================================================================
-- Monotonic Epoch Guards & Hardened SECURITY DEFINER CAS Functions
-- =============================================================================
CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_placement_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.placement_epoch < OLD.placement_epoch THEN
        RAISE EXCEPTION 'ERR_CP_EPOCH_ROLLBACK: placement_epoch cannot decrease (% -> %)',
            OLD.placement_epoch, NEW.placement_epoch USING ERRCODE = '55000';
    END IF;
    IF (NEW.pod_id IS DISTINCT FROM OLD.pod_id
        OR NEW.db_name IS DISTINCT FROM OLD.db_name
        OR NEW.freeze_state IS DISTINCT FROM OLD.freeze_state)
       AND NEW.placement_epoch <= OLD.placement_epoch THEN
        RAISE EXCEPTION 'ERR_CP_PLACEMENT_CAS_REQUIRED: mutating pod_id/db_name/freeze_state requires monotonic placement_epoch increment (% -> %)',
            OLD.placement_epoch, NEW.placement_epoch USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_placement_monotonic() OWNER TO aifina_cp_owner;

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_partner_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.staff_epoch < OLD.staff_epoch THEN
        RAISE EXCEPTION 'ERR_CP_EPOCH_ROLLBACK: staff_epoch cannot decrease (% -> %)',
            OLD.staff_epoch, NEW.staff_epoch USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_partner_monotonic() OWNER TO aifina_cp_owner;

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_authority_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.placement_epoch < OLD.placement_epoch
       OR NEW.expected_writer_epoch < OLD.expected_writer_epoch
       OR NEW.effect_lease_epoch < OLD.effect_lease_epoch THEN
        RAISE EXCEPTION 'ERR_CP_AUTHORITY_ROLLBACK: authority epochs are strictly monotonic'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_authority_monotonic() OWNER TO aifina_cp_owner;

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.last_accepted_envelope_seq < OLD.last_accepted_envelope_seq THEN
        RAISE EXCEPTION 'ERR_CP_ENTITLEMENT_ROLLBACK: last_accepted_envelope_seq cannot decrease'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic() OWNER TO aifina_cp_owner;

DROP TRIGGER IF EXISTS trg_cp_placement_monotonic ON aifina_cp.cp_tenant_placement;
CREATE TRIGGER trg_cp_placement_monotonic
    BEFORE UPDATE ON aifina_cp.cp_tenant_placement
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_placement_monotonic();

DROP TRIGGER IF EXISTS trg_cp_partner_monotonic ON aifina_cp.cp_partner_firm;
CREATE TRIGGER trg_cp_partner_monotonic
    BEFORE UPDATE ON aifina_cp.cp_partner_firm
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_partner_monotonic();

DROP TRIGGER IF EXISTS trg_cp_authority_monotonic ON aifina_cp.cp_runtime_authority_ledger;
CREATE TRIGGER trg_cp_authority_monotonic
    BEFORE UPDATE ON aifina_cp.cp_runtime_authority_ledger
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_authority_monotonic();

DROP TRIGGER IF EXISTS trg_cp_entitlement_monotonic ON aifina_cp.cp_account_entitlement;
CREATE TRIGGER trg_cp_entitlement_monotonic
    BEFORE UPDATE ON aifina_cp.cp_account_entitlement
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic();

CREATE OR REPLACE FUNCTION aifina_cp.cp_cas_placement(
    p_org_id            TEXT,
    p_expected_epoch    BIGINT,
    p_new_pod_id        TEXT,
    p_new_db_name       TEXT,
    p_new_freeze_state  TEXT DEFAULT 'ACTIVE'
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next_epoch BIGINT;
BEGIN
    UPDATE aifina_cp.cp_tenant_placement
    SET pod_id          = p_new_pod_id,
        db_name         = p_new_db_name,
        placement_epoch = p_expected_epoch + 1,
        freeze_state    = p_new_freeze_state,
        updated_at      = now()
    WHERE org_id = p_org_id
      AND placement_epoch = p_expected_epoch
    RETURNING placement_epoch INTO v_next_epoch;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_CAS_CONFLICT: placement CAS failed for org % at expected epoch %',
            p_org_id, p_expected_epoch USING ERRCODE = '40001';
    END IF;
    RETURN v_next_epoch;
END;
$$;
ALTER FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_bump_partner_staff_epoch(
    p_partner_firm_id TEXT,
    p_expected_epoch  BIGINT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next_epoch BIGINT;
BEGIN
    UPDATE aifina_cp.cp_partner_firm
    SET staff_epoch = p_expected_epoch + 1,
        updated_at  = now()
    WHERE id = p_partner_firm_id
      AND staff_epoch = p_expected_epoch
    RETURNING staff_epoch INTO v_next_epoch;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_CAS_CONFLICT: staff_epoch CAS failed for firm % at expected epoch %',
            p_partner_firm_id, p_expected_epoch USING ERRCODE = '40001';
    END IF;
    RETURN v_next_epoch;
END;
$$;
ALTER FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_bump_writer_epoch(
    p_org_id                    TEXT,
    p_expected_placement_epoch  BIGINT,
    p_expected_writer_epoch     BIGINT,
    p_new_lineage_id            TEXT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next_writer BIGINT;
BEGIN
    UPDATE aifina_cp.cp_runtime_authority_ledger
    SET previous_writer_lineage_id = active_writer_lineage_id,
        active_writer_lineage_id   = p_new_lineage_id,
        expected_writer_epoch      = p_expected_writer_epoch + 1,
        last_token_issued_at       = now(),
        updated_at                 = now()
    WHERE org_id = p_org_id
      AND placement_epoch = p_expected_placement_epoch
      AND expected_writer_epoch = p_expected_writer_epoch
      AND fenced_pitr_quarantine = FALSE
    RETURNING expected_writer_epoch INTO v_next_writer;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_WRITER_EPOCH_CAS: authority CAS failed for org %', p_org_id
            USING ERRCODE = '55000';
    END IF;
    RETURN v_next_writer;
END;
$$;
ALTER FUNCTION aifina_cp.cp_bump_writer_epoch(TEXT, BIGINT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_bump_writer_epoch(TEXT, BIGINT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_bump_writer_epoch(TEXT, BIGINT, BIGINT, TEXT) TO aifina_cp_runtime;
