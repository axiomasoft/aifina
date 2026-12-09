-- =============================================================================
-- AiFina 2.0 — P2.6 Control Plane Shared Account AI Credits (part 2/2)
-- Scoped per (tenant_account_id, period_ym, operation_key_uuid), TX1-lease-bound.
-- =============================================================================

DROP FUNCTION IF EXISTS aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT);
DROP FUNCTION IF EXISTS aifina_cp.cp_settle_ai_credits(TEXT, TEXT, BIGINT);

CREATE OR REPLACE FUNCTION aifina_cp.cp_reserve_ai_credits(
    p_operation_key_uuid  TEXT,
    p_account_id          TEXT,
    p_org_id              TEXT,
    p_plan_id             TEXT,
    p_step_id             TEXT,
    p_period_ym           TEXT,
    p_limit_minor         BIGINT,
    p_amount_minor        BIGINT,
    p_ttl_secs            BIGINT,
    p_lease_token         TEXT,
    p_cmd_receipt_id      TEXT,
    p_tx1_lease_token     TEXT,
    p_tx1_deadline_epoch  BIGINT,
    p_request_fingerprint TEXT
)
RETURNS TABLE(outcome TEXT, lease_token TEXT, reserved_minor BIGINT, spent_minor BIGINT, limit_minor BIGINT)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
#variable_conflict use_column
DECLARE
    v_budget           aifina_cp.cp_account_ai_credit_budget%ROWTYPE;
    v_res              aifina_cp.cp_account_ai_credit_reservation%ROWTYPE;
    v_eff_limit        BIGINT;
    v_tx1_deadline_ts  TIMESTAMPTZ;
    v_lease_expires_at TIMESTAMPTZ;
BEGIN
    IF p_cmd_receipt_id IS NULL OR length(trim(p_cmd_receipt_id)) = 0
       OR p_tx1_lease_token IS NULL OR length(trim(p_tx1_lease_token)) = 0
       OR p_tx1_deadline_epoch IS NULL THEN
        RETURN QUERY SELECT 'TX1_LEASE_INVALID'::TEXT, ''::TEXT, 0::BIGINT, 0::BIGINT, GREATEST(p_limit_minor, 0);
        RETURN;
    END IF;

    v_tx1_deadline_ts := to_timestamp(p_tx1_deadline_epoch);
    IF v_tx1_deadline_ts <= now() THEN
        RETURN QUERY SELECT 'TX1_LEASE_EXPIRED'::TEXT, ''::TEXT, 0::BIGINT, 0::BIGINT, GREATEST(p_limit_minor, 0);
        RETURN;
    END IF;
    v_lease_expires_at := LEAST(now() + make_interval(secs => p_ttl_secs::DOUBLE PRECISION), v_tx1_deadline_ts);

    INSERT INTO aifina_cp.cp_account_ai_credit_budget (
        tenant_account_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at
    ) VALUES (
        p_account_id, p_period_ym, p_limit_minor, p_limit_minor, 0, 0, now()
    )
    ON CONFLICT (tenant_account_id, period_ym) DO NOTHING;

    SELECT * INTO v_budget
    FROM aifina_cp.cp_account_ai_credit_budget b
    WHERE b.tenant_account_id = p_account_id
      AND b.period_ym = p_period_ym
    FOR UPDATE;

    IF v_budget.configured_limit_minor <> p_limit_minor THEN
        UPDATE aifina_cp.cp_account_ai_credit_budget
        SET configured_limit_minor = p_limit_minor,
            limit_minor = GREATEST(p_limit_minor, reserved_minor + spent_minor),
            updated_at = now()
        WHERE tenant_account_id = p_account_id
          AND period_ym = p_period_ym
        RETURNING * INTO v_budget;
    END IF;

    v_eff_limit := LEAST(v_budget.limit_minor, v_budget.configured_limit_minor);

    SELECT * INTO v_res
    FROM aifina_cp.cp_account_ai_credit_reservation r
    WHERE r.tenant_account_id = p_account_id
      AND r.period_ym = p_period_ym
      AND r.operation_key_uuid = p_operation_key_uuid
    FOR UPDATE;

    IF FOUND THEN
        IF v_res.state = 'SETTLED' THEN
            RETURN QUERY SELECT 'ALREADY_SETTLED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
            RETURN;
        ELSIF v_res.state = 'RESERVED' AND (v_res.lease_expires_at > now() OR left(v_res.lease_token,4) = 'amt_') THEN
            IF v_res.org_id = p_org_id
               AND v_res.plan_id = p_plan_id
               AND v_res.step_id = p_step_id
               AND v_res.request_fingerprint = p_request_fingerprint
               AND v_res.reserved_minor = p_amount_minor
               AND v_res.cmd_receipt_id = p_cmd_receipt_id
               AND v_res.tx1_lease_token = p_tx1_lease_token THEN
                RETURN QUERY SELECT 'IDEMPOTENT_ACTIVE_LEASE'::TEXT, v_res.lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
                RETURN;
            ELSE
                RETURN QUERY SELECT 'CONFLICT_MISMATCH'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
                RETURN;
            END IF;
        ELSE
            IF v_res.state = 'RESERVED' THEN
                v_budget.reserved_minor := GREATEST(v_budget.reserved_minor - v_res.reserved_minor, 0);
            END IF;
            IF v_budget.reserved_minor + v_budget.spent_minor + p_amount_minor > v_eff_limit THEN
                UPDATE aifina_cp.cp_account_ai_credit_budget
                SET reserved_minor = v_budget.reserved_minor, updated_at = now()
                WHERE tenant_account_id = p_account_id
                  AND period_ym = p_period_ym;
                UPDATE aifina_cp.cp_account_ai_credit_reservation
                SET state = 'EXPIRE_RELEASED', settled_at = now()
                WHERE tenant_account_id = p_account_id
                  AND period_ym = p_period_ym
                  AND operation_key_uuid = p_operation_key_uuid
                  AND state = 'RESERVED';
                RETURN QUERY SELECT 'EXHAUSTED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
                RETURN;
            END IF;
            UPDATE aifina_cp.cp_account_ai_credit_budget
            SET reserved_minor = v_budget.reserved_minor + p_amount_minor, updated_at = now()
            WHERE tenant_account_id = p_account_id
              AND period_ym = p_period_ym
            RETURNING * INTO v_budget;

            UPDATE aifina_cp.cp_account_ai_credit_reservation
            SET org_id = p_org_id,
                plan_id = p_plan_id,
                step_id = p_step_id,
                lease_token = p_lease_token,
                cmd_receipt_id = p_cmd_receipt_id,
                tx1_lease_token = p_tx1_lease_token,
                request_fingerprint = p_request_fingerprint,
                reserved_minor = p_amount_minor,
                settled_minor = 0,
                state = 'RESERVED',
                lease_expires_at = v_lease_expires_at,
                settled_at = NULL
            WHERE tenant_account_id = p_account_id
              AND period_ym = p_period_ym
              AND operation_key_uuid = p_operation_key_uuid;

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
      AND period_ym = p_period_ym
    RETURNING * INTO v_budget;

    INSERT INTO aifina_cp.cp_account_ai_credit_reservation (
        tenant_account_id, period_ym, operation_key_uuid, org_id, plan_id, step_id,
        lease_token, cmd_receipt_id, tx1_lease_token, request_fingerprint,
        reserved_minor, state, lease_expires_at
    ) VALUES (
        p_account_id, p_period_ym, p_operation_key_uuid, p_org_id, p_plan_id, p_step_id,
        p_lease_token, p_cmd_receipt_id, p_tx1_lease_token, p_request_fingerprint,
        p_amount_minor, 'RESERVED', v_lease_expires_at
    );

    RETURN QUERY SELECT 'RESERVED'::TEXT, p_lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
END;
$$;
ALTER FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_settle_ai_credits(
    p_account_id         TEXT,
    p_period_ym          TEXT,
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
    v_eff    BIGINT;
BEGIN
    SELECT * INTO v_budget
    FROM aifina_cp.cp_account_ai_credit_budget b
    WHERE b.tenant_account_id = p_account_id
      AND b.period_ym = p_period_ym
    FOR UPDATE;

    IF NOT FOUND THEN
        RETURN QUERY SELECT 'NOT_FOUND'::TEXT, 0::BIGINT, 0::BIGINT, 0::BIGINT;
        RETURN;
    END IF;
    v_eff := LEAST(v_budget.limit_minor, v_budget.configured_limit_minor);

    SELECT * INTO v_res
    FROM aifina_cp.cp_account_ai_credit_reservation r
    WHERE r.tenant_account_id = p_account_id
      AND r.period_ym = p_period_ym
      AND r.operation_key_uuid = p_operation_key_uuid
    FOR UPDATE;

    IF NOT FOUND THEN
        RETURN QUERY SELECT 'NOT_FOUND'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    END IF;

    IF v_res.state = 'SETTLED' AND left(v_res.lease_token,4)='amt_' AND v_res.lease_token=p_lease_token AND v_res.settled_minor=p_actual_minor THEN
        RETURN QUERY SELECT 'SETTLED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    ELSIF v_res.state = 'SETTLED' THEN
        RETURN QUERY SELECT 'ALREADY_SETTLED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    ELSIF v_res.state = 'EXPIRE_RELEASED' THEN
        RETURN QUERY SELECT 'EXPIRE_RELEASED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    ELSIF v_res.lease_token <> p_lease_token THEN
        RETURN QUERY SELECT 'FOREIGN_LEASE_TOKEN'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    ELSIF v_res.lease_expires_at <= now() AND left(v_res.lease_token,4) <> 'amt_' THEN
        UPDATE aifina_cp.cp_account_ai_credit_budget
        SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0), updated_at = now()
        WHERE tenant_account_id = p_account_id
          AND period_ym = p_period_ym
        RETURNING * INTO v_budget;
        UPDATE aifina_cp.cp_account_ai_credit_reservation
        SET state = 'EXPIRE_RELEASED', settled_at = now()
        WHERE tenant_account_id = p_account_id
          AND period_ym = p_period_ym
          AND operation_key_uuid = p_operation_key_uuid;
        RETURN QUERY SELECT 'LEASE_EXPIRED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    ELSIF p_actual_minor < 0 OR p_actual_minor > v_res.reserved_minor THEN
        RETURN QUERY SELECT 'ACTUAL_EXCEEDS_RESERVED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    END IF;

    UPDATE aifina_cp.cp_account_ai_credit_budget
    SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0),
        spent_minor = spent_minor + p_actual_minor,
        updated_at = now()
    WHERE tenant_account_id = p_account_id
      AND period_ym = p_period_ym
    RETURNING * INTO v_budget;

    UPDATE aifina_cp.cp_account_ai_credit_reservation
    SET state = 'SETTLED',
        settled_minor = p_actual_minor,
        settled_at = now()
    WHERE tenant_account_id = p_account_id
      AND period_ym = p_period_ym
      AND operation_key_uuid = p_operation_key_uuid;

    RETURN QUERY SELECT 'SETTLED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
END;
$$;
ALTER FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_expire_release_ai_credits()
RETURNS INTEGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_count INTEGER := 0;
    v_cand  RECORD;
    v_res   aifina_cp.cp_account_ai_credit_reservation%ROWTYPE;
BEGIN
    FOR v_cand IN
        SELECT tenant_account_id, period_ym, operation_key_uuid
        FROM aifina_cp.cp_account_ai_credit_reservation
        WHERE state = 'RESERVED' AND left(lease_token,4) <> 'amt_'
          AND lease_expires_at <= now()
        ORDER BY lease_expires_at ASC
    LOOP
        PERFORM 1
        FROM aifina_cp.cp_account_ai_credit_budget
        WHERE tenant_account_id = v_cand.tenant_account_id
          AND period_ym = v_cand.period_ym
        FOR UPDATE;

        SELECT * INTO v_res
        FROM aifina_cp.cp_account_ai_credit_reservation
        WHERE tenant_account_id = v_cand.tenant_account_id
          AND period_ym = v_cand.period_ym
          AND operation_key_uuid = v_cand.operation_key_uuid
          AND state = 'RESERVED' AND left(lease_token,4) <> 'amt_'
          AND lease_expires_at <= now()
        FOR UPDATE SKIP LOCKED;

        IF FOUND THEN
            UPDATE aifina_cp.cp_account_ai_credit_budget
            SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0),
                updated_at = now()
            WHERE tenant_account_id = v_res.tenant_account_id
              AND period_ym = v_res.period_ym;

            UPDATE aifina_cp.cp_account_ai_credit_reservation
            SET state = 'EXPIRE_RELEASED',
                settled_at = now()
            WHERE tenant_account_id = v_res.tenant_account_id
              AND period_ym = v_res.period_ym
              AND operation_key_uuid = v_res.operation_key_uuid;

            v_count := v_count + 1;
        END IF;
    END LOOP;
    RETURN v_count;
END;
$$;
ALTER FUNCTION aifina_cp.cp_expire_release_ai_credits() OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_expire_release_ai_credits() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_expire_release_ai_credits() TO aifina_cp_runtime;
