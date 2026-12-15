-- =============================================================================
-- AiFina 2.0 — P2.6 Control Plane Shared Account AI Credits (part 2/2)
-- Scoped per (tenant_account_id, period_ym, operation_key_uuid), TX1-lease-bound.
-- =============================================================================

DROP FUNCTION IF EXISTS aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT);
DROP FUNCTION IF EXISTS aifina_cp.cp_settle_ai_credits(TEXT, TEXT, BIGINT);

DROP FUNCTION IF EXISTS aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT);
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
    p_request_fingerprint TEXT,
    p_tariff TEXT, p_res_id TEXT, p_rate BIGINT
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
    v_lease_expires_at := LEAST(now() + make_interval(secs => least(p_ttl_secs, 2147483647)), v_tx1_deadline_ts);

    INSERT INTO aifina_cp.cp_account_ai_credit_budget (
        tenant_account_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at
    ) VALUES (
        p_account_id, p_period_ym, p_limit_minor, p_limit_minor, 0, 0, now()
    )
    ON CONFLICT (tenant_account_id, period_ym) DO NOTHING;

    SELECT * INTO v_budget FROM aifina_cp.cp_account_ai_credit_budget
    WHERE tenant_account_id = p_account_id AND period_ym = p_period_ym
    ORDER BY wallet_id ASC FOR UPDATE;
    v_eff_limit := LEAST(v_budget.limit_minor, v_budget.configured_limit_minor, p_limit_minor);

    SELECT * INTO v_res FROM aifina_cp.cp_account_ai_credit_reservation
    WHERE tenant_account_id = p_account_id AND operation_key_uuid = p_operation_key_uuid FOR UPDATE;
    IF FOUND THEN
        IF v_res.state = 'HELD' AND v_res.period_ym=p_period_ym AND v_res.ticks_per_token IS NOT DISTINCT FROM p_rate
           AND v_res.lease_expires_at > now() AND v_res.org_id = p_org_id
           AND v_res.plan_id = p_plan_id AND v_res.step_id = p_step_id
           AND v_res.request_fingerprint = p_request_fingerprint AND v_res.reserved_minor = p_amount_minor
           AND v_res.cmd_receipt_id = p_cmd_receipt_id AND v_res.tx1_lease_token = p_tx1_lease_token THEN
            RETURN QUERY SELECT 'IDEMPOTENT_ACTIVE_LEASE'::TEXT, v_res.lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
        ELSE
            RETURN QUERY SELECT 'CONFLICT_MISMATCH'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
        END IF;
        RETURN;
    END IF;
    IF p_amount_minor > v_eff_limit - v_budget.reserved_minor - v_budget.spent_minor OR v_budget.debt_minor > 0 THEN
        RETURN QUERY SELECT 'CAP_EXCEEDED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
        RETURN;
    END IF;
    INSERT INTO aifina_cp.cp_account_ai_credit_reservation (
        tenant_account_id, id, org_id, period_ym, operation_key_uuid, plan_id, step_id, lease_token,
        cmd_receipt_id, tx1_lease_token, request_fingerprint, reserved_minor, state, lease_expires_at, created_at, tariff, ticks_per_token
    ) VALUES (
        p_account_id, p_res_id, p_org_id, p_period_ym, p_operation_key_uuid, p_plan_id, p_step_id, p_lease_token,
        p_cmd_receipt_id, p_tx1_lease_token, p_request_fingerprint, p_amount_minor, 'HELD',
        v_lease_expires_at, now(), p_tariff, p_rate
    ) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'CONFLICT_MISMATCH'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
        RETURN;
    END IF;
    UPDATE aifina_cp.cp_account_ai_credit_budget
    SET reserved_minor = reserved_minor + p_amount_minor, updated_at = now()
    WHERE tenant_account_id = p_account_id AND period_ym = p_period_ym
    RETURNING * INTO v_budget;
    RETURN QUERY SELECT 'HELD'::TEXT, p_lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
END;
$$;
ALTER FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, BIGINT) TO aifina_cp_runtime;

DROP FUNCTION IF EXISTS aifina_cp.cp_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT);
CREATE OR REPLACE FUNCTION aifina_cp.cp_settle_ai_credits(
    p_account_id         TEXT,
    p_rate BIGINT,
    p_operation_key_uuid TEXT,
    p_lease_token        TEXT,
    p_actual_minor       BIGINT,
    p_target TEXT, p_ticks BIGINT, p_org_id TEXT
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
    v_late BOOLEAN; v_ticks BIGINT; v_charge BIGINT; v_release BIGINT; v_debit BIGINT;
BEGIN
    -- Resolve the period from the original hold. Always lock the wallet before the lease.
    SELECT * INTO v_budget FROM aifina_cp.cp_account_ai_credit_budget b
    WHERE b.tenant_account_id=p_account_id AND b.period_ym=(
        SELECT period_ym FROM aifina_cp.cp_account_ai_credit_reservation WHERE tenant_account_id=p_account_id AND org_id=p_org_id
        AND operation_key_uuid=p_operation_key_uuid AND lease_token=p_lease_token)
    ORDER BY wallet_id ASC FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'NOT_FOUND'::TEXT,0::BIGINT,0::BIGINT,0::BIGINT;
        RETURN;
    END IF;
    v_eff := least(v_budget.limit_minor,v_budget.configured_limit_minor);
    SELECT * INTO STRICT v_res FROM aifina_cp.cp_account_ai_credit_reservation
    WHERE tenant_account_id=p_account_id AND period_ym=v_budget.period_ym AND operation_key_uuid=p_operation_key_uuid
        AND org_id=p_org_id AND lease_token=p_lease_token FOR UPDATE;

    IF p_target IN ('SETTLED','PARTIALLY_SETTLED') AND v_res.ticks_per_token IS DISTINCT FROM p_rate THEN
        RETURN QUERY SELECT 'CONFLICT_MISMATCH'::TEXT,v_budget.reserved_minor,v_budget.spent_minor,v_eff;
        RETURN;
    END IF;
    IF v_res.state=p_target AND v_res.usage_minor=p_actual_minor AND v_res.usage_ticks=p_ticks THEN
        RETURN QUERY SELECT 'SETTLED'::TEXT,v_res.receipt_reserved,v_res.receipt_spent,v_res.receipt_limit;
        RETURN;
    END IF;
    IF p_target='DISPATCHING' THEN
        UPDATE aifina_cp.cp_account_ai_credit_reservation SET state='DISPATCHING'
        WHERE id=v_res.id AND org_id=p_org_id AND state = 'HELD' AND lease_expires_at>now();
    ELSIF p_target='PENDING_RECONCILIATION' THEN
        UPDATE aifina_cp.cp_account_ai_credit_reservation SET state=p_target
        WHERE id=v_res.id AND org_id=p_org_id AND state IN ('HELD','DISPATCHING');
    ELSIF (p_target IN ('SETTLED','PARTIALLY_SETTLED') AND v_res.state IN ('HELD','DISPATCHING','PENDING_RECONCILIATION','EXPIRED'))
       OR (p_target='RELEASED' AND v_res.state IN ('HELD','PENDING_RECONCILIATION') AND p_actual_minor=0 AND p_ticks=0) THEN
        v_late := v_res.state='EXPIRED' OR (v_res.state='HELD' AND v_res.lease_expires_at<=now());
        v_ticks := v_budget.carry_ticks + p_ticks;
        IF p_actual_minor < 0 OR p_ticks NOT BETWEEN 0 AND 2999999
            OR p_actual_minor > v_res.reserved_minor - v_ticks / 3000000 THEN
            RETURN QUERY SELECT 'ACTUAL_EXCEEDS_RESERVED'::TEXT,v_budget.reserved_minor,v_budget.spent_minor,v_eff;
            RETURN;
        END IF;
        v_charge := p_actual_minor + v_ticks / 3000000;
        v_release := CASE WHEN v_res.state='EXPIRED' THEN 0 ELSE v_res.reserved_minor END;
        v_debit := least(v_charge,v_budget.cap_minor-v_budget.spent_minor-v_budget.reserved_minor+v_release);
        UPDATE aifina_cp.cp_account_ai_credit_budget
        SET reserved_minor=reserved_minor-v_release, spent_minor=spent_minor+v_debit,
            debt_minor=debt_minor+(v_charge-v_debit), updated_at=now(),
            carry_ticks=CASE WHEN period_ym < to_char(now() AT TIME ZONE 'UTC','YYYY-MM') THEN 0 ELSE v_ticks % 3000000 END
        WHERE tenant_account_id=p_account_id AND period_ym=v_res.period_ym RETURNING * INTO v_budget;
        UPDATE aifina_cp.cp_account_ai_credit_reservation
        SET state=p_target,settled_minor=v_charge,usage_minor=p_actual_minor,usage_ticks=p_ticks,settled_at=now(),
            debt_debit_minor=CASE WHEN v_late THEN v_charge ELSE 0 END,
            receipt_reserved=v_budget.reserved_minor,receipt_spent=v_budget.spent_minor,receipt_limit=v_eff
        WHERE id=v_res.id AND org_id=p_org_id AND state=v_res.state;
    ELSE
        RETURN QUERY SELECT 'CONFLICT_MISMATCH'::TEXT,v_budget.reserved_minor,v_budget.spent_minor,v_eff;
        RETURN;
    END IF;
    RETURN QUERY SELECT CASE WHEN FOUND OR v_res.state=p_target THEN 'SETTLED' ELSE 'CONFLICT_MISMATCH' END,
        v_budget.reserved_minor,v_budget.spent_minor,v_eff;
END;
$$;
ALTER FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, BIGINT, TEXT, TEXT, BIGINT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, BIGINT, TEXT, TEXT, BIGINT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_settle_ai_credits(TEXT, BIGINT, TEXT, TEXT, BIGINT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;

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
        WHERE state = 'HELD'
          AND lease_expires_at <= now()
        ORDER BY tenant_account_id, period_ym, operation_key_uuid
    LOOP
        PERFORM 1
        FROM aifina_cp.cp_account_ai_credit_budget
        WHERE tenant_account_id = v_cand.tenant_account_id
          AND period_ym = v_cand.period_ym
        ORDER BY wallet_id ASC FOR UPDATE;

        SELECT * INTO v_res
        FROM aifina_cp.cp_account_ai_credit_reservation
        WHERE tenant_account_id = v_cand.tenant_account_id
          AND period_ym = v_cand.period_ym
          AND operation_key_uuid = v_cand.operation_key_uuid
          AND state = 'HELD'
          AND lease_expires_at <= now()
        FOR UPDATE SKIP LOCKED;

        IF FOUND THEN
            UPDATE aifina_cp.cp_account_ai_credit_budget
            SET reserved_minor = reserved_minor - v_res.reserved_minor,
                updated_at = now()
            WHERE tenant_account_id = v_res.tenant_account_id
              AND period_ym = v_res.period_ym;

            UPDATE aifina_cp.cp_account_ai_credit_reservation
            SET state = 'EXPIRED',
                settled_at = now()
            WHERE tenant_account_id = v_res.tenant_account_id
              AND period_ym = v_res.period_ym
              AND operation_key_uuid = v_res.operation_key_uuid AND state = 'HELD';

            v_count := v_count + 1;
        END IF;
    END LOOP;
    UPDATE aifina_cp.cp_account_ai_credit_budget SET carry_ticks=0
    WHERE period_ym < to_char(now() AT TIME ZONE 'UTC','YYYY-MM') AND carry_ticks>0;
    RETURN v_count;
END;
$$;
ALTER FUNCTION aifina_cp.cp_expire_release_ai_credits() OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_expire_release_ai_credits() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_expire_release_ai_credits() TO aifina_cp_runtime;
