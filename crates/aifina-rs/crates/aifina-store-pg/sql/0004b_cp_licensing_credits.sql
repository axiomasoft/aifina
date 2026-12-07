-- =============================================================================
-- AiFina 2.0 — P2.6 Control Plane Shared Account AI Credits (part 2/2)
-- =============================================================================

CREATE OR REPLACE FUNCTION aifina_cp.cp_reserve_ai_credits(
    p_operation_key_uuid TEXT,
    p_account_id         TEXT,
    p_org_id             TEXT,
    p_plan_id            TEXT,
    p_step_id            TEXT,
    p_period_ym          TEXT,
    p_limit_minor        BIGINT,
    p_amount_minor       BIGINT,
    p_ttl_secs           BIGINT,
    p_lease_token        TEXT,
    p_cmd_receipt_id     TEXT
)
RETURNS TABLE(outcome TEXT, lease_token TEXT, reserved_minor BIGINT, spent_minor BIGINT, limit_minor BIGINT)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
#variable_conflict use_column
DECLARE
    v_budget aifina_cp.cp_account_ai_credit_budget%ROWTYPE;
    v_res    aifina_cp.cp_account_ai_credit_reservation%ROWTYPE;
    v_eff_limit BIGINT;
BEGIN
    INSERT INTO aifina_cp.cp_account_ai_credit_budget (
        tenant_account_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at
    ) VALUES (
        p_account_id, p_period_ym, p_limit_minor, p_limit_minor, 0, 0, now()
    )
    ON CONFLICT (tenant_account_id) DO NOTHING;

    SELECT * INTO v_budget
    FROM aifina_cp.cp_account_ai_credit_budget b
    WHERE b.tenant_account_id = p_account_id
    FOR UPDATE;

    IF v_budget.period_ym <> p_period_ym THEN
        UPDATE aifina_cp.cp_account_ai_credit_budget
        SET period_ym = p_period_ym,
            configured_limit_minor = p_limit_minor,
            limit_minor = p_limit_minor,
            reserved_minor = 0,
            spent_minor = 0,
            updated_at = now()
        WHERE tenant_account_id = p_account_id
        RETURNING * INTO v_budget;
    ELSIF v_budget.configured_limit_minor <> p_limit_minor THEN
        UPDATE aifina_cp.cp_account_ai_credit_budget
        SET configured_limit_minor = p_limit_minor,
            limit_minor = GREATEST(p_limit_minor, reserved_minor + spent_minor),
            updated_at = now()
        WHERE tenant_account_id = p_account_id
        RETURNING * INTO v_budget;
    END IF;

    v_eff_limit := LEAST(v_budget.limit_minor, v_budget.configured_limit_minor);

    SELECT * INTO v_res
    FROM aifina_cp.cp_account_ai_credit_reservation r
    WHERE r.operation_key_uuid = p_operation_key_uuid
    FOR UPDATE;

    IF FOUND THEN
        IF v_res.state = 'SETTLED' THEN
            RETURN QUERY SELECT 'ALREADY_SETTLED'::TEXT, v_res.lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
            RETURN;
        ELSIF v_res.state = 'RESERVED' AND v_res.lease_expires_at > now() THEN
            RETURN QUERY SELECT 'IDEMPOTENT_ACTIVE_LEASE'::TEXT, v_res.lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
            RETURN;
        ELSE
            IF v_res.state = 'RESERVED' THEN
                v_budget.reserved_minor := GREATEST(v_budget.reserved_minor - v_res.reserved_minor, 0);
            END IF;
            IF v_budget.reserved_minor + v_budget.spent_minor + p_amount_minor > v_eff_limit THEN
                UPDATE aifina_cp.cp_account_ai_credit_budget
                SET reserved_minor = v_budget.reserved_minor, updated_at = now()
                WHERE tenant_account_id = p_account_id;
                UPDATE aifina_cp.cp_account_ai_credit_reservation
                SET state = 'EXPIRE_RELEASED', settled_at = now()
                WHERE operation_key_uuid = p_operation_key_uuid AND state = 'RESERVED';
                RETURN QUERY SELECT 'EXHAUSTED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
                RETURN;
            END IF;
            UPDATE aifina_cp.cp_account_ai_credit_budget
            SET reserved_minor = v_budget.reserved_minor + p_amount_minor, updated_at = now()
            WHERE tenant_account_id = p_account_id
            RETURNING * INTO v_budget;

            UPDATE aifina_cp.cp_account_ai_credit_reservation
            SET lease_token = p_lease_token,
                cmd_receipt_id = p_cmd_receipt_id,
                period_ym = p_period_ym,
                reserved_minor = p_amount_minor,
                settled_minor = 0,
                state = 'RESERVED',
                lease_expires_at = now() + make_interval(secs => p_ttl_secs::DOUBLE PRECISION),
                settled_at = NULL
            WHERE operation_key_uuid = p_operation_key_uuid;

            RETURN QUERY SELECT 'RESERVED'::TEXT, p_lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
            RETURN;
        END IF;
    END IF;

    IF v_budget.reserved_minor + v_budget.spent_minor + p_amount_minor > v_eff_limit THEN
        RETURN QUERY SELECT 'EXHAUSTED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
        RETURN;
    END IF;

    UPDATE aifina_cp.cp_account_ai_credit_budget
    SET reserved_minor = reserved_minor + p_amount_minor, updated_at = now()
    WHERE tenant_account_id = p_account_id
    RETURNING * INTO v_budget;

    INSERT INTO aifina_cp.cp_account_ai_credit_reservation (
        operation_key_uuid, tenant_account_id, org_id, plan_id, step_id,
        lease_token, cmd_receipt_id, period_ym, reserved_minor, state, lease_expires_at
    ) VALUES (
        p_operation_key_uuid, p_account_id, p_org_id, p_plan_id, p_step_id,
        p_lease_token, p_cmd_receipt_id, p_period_ym, p_amount_minor, 'RESERVED',
        now() + make_interval(secs => p_ttl_secs::DOUBLE PRECISION)
    );

    RETURN QUERY SELECT 'RESERVED'::TEXT, p_lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
END;
$$;
ALTER FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_settle_ai_credits(
    p_operation_key_uuid TEXT,
    p_lease_token        TEXT,
    p_actual_minor       BIGINT
)
RETURNS TABLE(outcome TEXT, reserved_minor BIGINT, spent_minor BIGINT, limit_minor BIGINT)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
#variable_conflict use_column
DECLARE
    v_res    aifina_cp.cp_account_ai_credit_reservation%ROWTYPE;
    v_budget aifina_cp.cp_account_ai_credit_budget%ROWTYPE;
BEGIN
    SELECT * INTO v_res
    FROM aifina_cp.cp_account_ai_credit_reservation r
    WHERE r.operation_key_uuid = p_operation_key_uuid
    FOR UPDATE;

    IF NOT FOUND THEN
        RETURN QUERY SELECT 'NOT_FOUND'::TEXT, 0::BIGINT, 0::BIGINT, 0::BIGINT;
        RETURN;
    END IF;

    SELECT * INTO v_budget
    FROM aifina_cp.cp_account_ai_credit_budget b
    WHERE b.tenant_account_id = v_res.tenant_account_id
    FOR UPDATE;

    IF v_res.state = 'SETTLED' THEN
        RETURN QUERY SELECT 'ALREADY_SETTLED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_budget.limit_minor;
        RETURN;
    ELSIF v_res.state = 'EXPIRE_RELEASED' THEN
        RETURN QUERY SELECT 'EXPIRE_RELEASED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_budget.limit_minor;
        RETURN;
    ELSIF v_res.lease_token <> p_lease_token THEN
        RETURN QUERY SELECT 'FOREIGN_LEASE_TOKEN'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_budget.limit_minor;
        RETURN;
    ELSIF v_res.lease_expires_at <= now() THEN
        UPDATE aifina_cp.cp_account_ai_credit_budget
        SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0), updated_at = now()
        WHERE tenant_account_id = v_res.tenant_account_id
        RETURNING * INTO v_budget;
        UPDATE aifina_cp.cp_account_ai_credit_reservation
        SET state = 'EXPIRE_RELEASED', settled_at = now()
        WHERE operation_key_uuid = p_operation_key_uuid;
        RETURN QUERY SELECT 'LEASE_EXPIRED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_budget.limit_minor;
        RETURN;
    ELSIF p_actual_minor < 0 OR p_actual_minor > v_res.reserved_minor THEN
        RETURN QUERY SELECT 'ACTUAL_EXCEEDS_RESERVED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_budget.limit_minor;
        RETURN;
    END IF;

    UPDATE aifina_cp.cp_account_ai_credit_budget
    SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0),
        spent_minor = spent_minor + p_actual_minor,
        updated_at = now()
    WHERE tenant_account_id = v_res.tenant_account_id
    RETURNING * INTO v_budget;

    UPDATE aifina_cp.cp_account_ai_credit_reservation
    SET state = 'SETTLED',
        settled_minor = p_actual_minor,
        settled_at = now()
    WHERE operation_key_uuid = p_operation_key_uuid;

    RETURN QUERY SELECT 'SETTLED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_budget.limit_minor;
END;
$$;
ALTER FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, TEXT, BIGINT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_expire_release_ai_credits()
RETURNS INTEGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_count INTEGER := 0;
    v_rec   RECORD;
BEGIN
    FOR v_rec IN
        SELECT operation_key_uuid, tenant_account_id, reserved_minor
        FROM aifina_cp.cp_account_ai_credit_reservation
        WHERE state = 'RESERVED'
          AND lease_expires_at <= now()
        ORDER BY lease_expires_at ASC
        FOR UPDATE SKIP LOCKED
    LOOP
        UPDATE aifina_cp.cp_account_ai_credit_budget
        SET reserved_minor = GREATEST(reserved_minor - v_rec.reserved_minor, 0),
            updated_at = now()
        WHERE tenant_account_id = v_rec.tenant_account_id;

        UPDATE aifina_cp.cp_account_ai_credit_reservation
        SET state = 'EXPIRE_RELEASED',
            settled_at = now()
        WHERE operation_key_uuid = v_rec.operation_key_uuid;

        v_count := v_count + 1;
    END LOOP;
    RETURN v_count;
END;
$$;
ALTER FUNCTION aifina_cp.cp_expire_release_ai_credits() OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_expire_release_ai_credits() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_expire_release_ai_credits() TO aifina_cp_runtime;
