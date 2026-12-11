-- =============================================================================
-- AiFina 2.0 — P2.6 Data Plane Licensing: Crash-Safe ControLLM AI Credits (2/2)
-- Scoped per (org_id, period_ym, operation_key_uuid), TX1-lease-bound.
-- =============================================================================

CREATE TABLE IF NOT EXISTS public.lic_ai_credit_budget (
    id                     TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                 TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    period_ym              TEXT COLLATE "C" NOT NULL CHECK (period_ym ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    configured_limit_minor BIGINT NOT NULL CHECK (configured_limit_minor >= 0),
    limit_minor            BIGINT NOT NULL CHECK (limit_minor >= 0),
    reserved_minor         BIGINT NOT NULL DEFAULT 0 CHECK (reserved_minor >= 0),
    spent_minor            BIGINT NOT NULL DEFAULT 0 CHECK (spent_minor >= 0),
    updated_at             BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    UNIQUE (org_id, period_ym),
    CHECK (reserved_minor + spent_minor <= limit_minor)
);
CALL axioma.install_paired_force_rls('public', 'lic_ai_credit_budget', 'org_id', NULL, NULL, false, false, false);
DROP POLICY IF EXISTS axg_owner_reaper ON public.lic_ai_credit_budget;
CREATE POLICY axg_owner_reaper ON public.lic_ai_credit_budget AS PERMISSIVE FOR ALL TO aifina_owner USING (org_id IS NOT NULL) WITH CHECK (org_id IS NOT NULL);

CREATE TABLE IF NOT EXISTS public.lic_ai_credit_reservation (
    id                  TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id              TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    period_ym           TEXT COLLATE "C" NOT NULL CHECK (period_ym ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    operation_key_uuid  TEXT COLLATE "C" NOT NULL,
    plan_id             TEXT COLLATE "C" NOT NULL,
    step_id             TEXT COLLATE "C" NOT NULL,
    lease_token         TEXT COLLATE "C" NOT NULL,
    cmd_receipt_id      TEXT COLLATE "C" NOT NULL,
    tx1_lease_token     TEXT COLLATE "C" NOT NULL,
    request_fingerprint TEXT COLLATE "C" NOT NULL,
    reserved_minor      BIGINT NOT NULL CHECK (reserved_minor > 0),
    settled_minor       BIGINT NOT NULL DEFAULT 0 CHECK (settled_minor >= 0),
    state               TEXT COLLATE "C" NOT NULL CHECK (state IN ('RESERVED', 'SETTLED', 'EXPIRE_RELEASED')),
    lease_expires_at    TIMESTAMPTZ NOT NULL,
    created_at          BIGINT NOT NULL,
    settled_at          BIGINT,
    PRIMARY KEY (org_id, id),
    UNIQUE (org_id, period_ym, operation_key_uuid),
    UNIQUE (org_id, period_ym, plan_id, step_id)
);
CALL axioma.install_paired_force_rls('public', 'lic_ai_credit_reservation', 'org_id', NULL, NULL, false, false, false);
DROP POLICY IF EXISTS axg_owner_reaper ON public.lic_ai_credit_reservation;
CREATE POLICY axg_owner_reaper ON public.lic_ai_credit_reservation AS PERMISSIVE FOR ALL TO aifina_owner USING (org_id IS NOT NULL) WITH CHECK (org_id IS NOT NULL);

DROP FUNCTION IF EXISTS axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT);
DROP FUNCTION IF EXISTS axioma.lic_settle_ai_credits(TEXT, TEXT, TEXT, BIGINT);

CREATE OR REPLACE FUNCTION axioma.lic_reserve_ai_credits(
    p_budget_id           TEXT,
    p_res_id              TEXT,
    p_org_id              TEXT,
    p_operation_key_uuid  TEXT,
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
SECURITY INVOKER
SET search_path = pg_catalog
AS $$
#variable_conflict use_column
DECLARE
    v_budget           public.lic_ai_credit_budget%ROWTYPE;
    v_res              public.lic_ai_credit_reservation%ROWTYPE;
    v_rcpt_status      TEXT;
    v_rcpt_token       TEXT;
    v_rcpt_until       BIGINT;
    v_eff_deadline     BIGINT;
    v_eff_limit        BIGINT;
    v_now_s            BIGINT := EXTRACT(EPOCH FROM now())::BIGINT;
    v_lease_expires_at TIMESTAMPTZ;
BEGIN
    IF axioma.current_org_id() IS DISTINCT FROM p_org_id THEN
        RAISE EXCEPTION 'ERR_ORG_GUC_MISMATCH: org %', p_org_id USING ERRCODE = '42501';
    END IF;

    IF p_cmd_receipt_id IS NULL OR length(trim(p_cmd_receipt_id)) = 0
       OR p_tx1_lease_token IS NULL OR length(trim(p_tx1_lease_token)) = 0 THEN
        RETURN QUERY SELECT 'TX1_LEASE_INVALID'::TEXT, ''::TEXT, 0::BIGINT, 0::BIGINT, GREATEST(p_limit_minor, 0);
        RETURN;
    END IF;

    SELECT c.status, c.lease_token, c.lease_until_epoch_secs
    INTO v_rcpt_status, v_rcpt_token, v_rcpt_until
    FROM public.cmd_receipt c
    WHERE org_id = p_org_id AND id = p_cmd_receipt_id
    FOR SHARE;

    IF NOT FOUND OR v_rcpt_status <> 'IN_PROGRESS' OR v_rcpt_token IS DISTINCT FROM p_tx1_lease_token THEN
        RETURN QUERY SELECT 'TX1_LEASE_INVALID'::TEXT, ''::TEXT, 0::BIGINT, 0::BIGINT, GREATEST(p_limit_minor, 0);
        RETURN;
    END IF;

    v_eff_deadline := CASE
        WHEN p_tx1_deadline_epoch IS NOT NULL THEN LEAST(COALESCE(v_rcpt_until, 0), p_tx1_deadline_epoch)
        ELSE COALESCE(v_rcpt_until, 0)
    END;
    IF v_eff_deadline <= v_now_s THEN
        RETURN QUERY SELECT 'TX1_LEASE_EXPIRED'::TEXT, ''::TEXT, 0::BIGINT, 0::BIGINT, GREATEST(p_limit_minor, 0);
        RETURN;
    END IF;
    v_lease_expires_at := LEAST(now() + make_interval(secs => p_ttl_secs::DOUBLE PRECISION), to_timestamp(v_eff_deadline));

    INSERT INTO public.lic_ai_credit_budget (
        id, org_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at
    ) VALUES (
        p_budget_id, p_org_id, p_period_ym, p_limit_minor, p_limit_minor, 0, 0, v_now_s
    )
    ON CONFLICT (org_id, period_ym) DO NOTHING;

    SELECT * INTO v_budget
    FROM public.lic_ai_credit_budget b
    WHERE b.org_id = p_org_id
      AND b.period_ym = p_period_ym
    FOR UPDATE;

    IF v_budget.configured_limit_minor <> p_limit_minor THEN
        UPDATE public.lic_ai_credit_budget
        SET configured_limit_minor = p_limit_minor,
            limit_minor = GREATEST(p_limit_minor, reserved_minor + spent_minor),
            updated_at = v_now_s
        WHERE org_id = p_org_id
          AND period_ym = p_period_ym
        RETURNING * INTO v_budget;
    END IF;

    v_eff_limit := LEAST(v_budget.limit_minor, v_budget.configured_limit_minor);

    SELECT * INTO v_res
    FROM public.lic_ai_credit_reservation r
    WHERE r.org_id = p_org_id
      AND r.period_ym = p_period_ym
      AND r.operation_key_uuid = p_operation_key_uuid
    FOR UPDATE;

    IF FOUND THEN
        IF v_res.state = 'SETTLED' THEN
            RETURN QUERY SELECT 'ALREADY_SETTLED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
            RETURN;
        ELSIF v_res.state = 'RESERVED' AND (v_res.lease_expires_at > now() OR left(v_res.lease_token,4) = 'amt_') THEN
            IF v_res.plan_id = p_plan_id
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
                UPDATE public.lic_ai_credit_budget
                SET reserved_minor = v_budget.reserved_minor, updated_at = v_now_s
                WHERE org_id = p_org_id AND period_ym = p_period_ym;
                UPDATE public.lic_ai_credit_reservation
                SET state = 'EXPIRE_RELEASED', settled_at = v_now_s
                WHERE org_id = p_org_id AND period_ym = p_period_ym AND operation_key_uuid = p_operation_key_uuid AND state = 'RESERVED';
                RETURN QUERY SELECT 'EXHAUSTED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
                RETURN;
            END IF;
            UPDATE public.lic_ai_credit_budget
            SET reserved_minor = v_budget.reserved_minor + p_amount_minor, updated_at = v_now_s
            WHERE org_id = p_org_id AND period_ym = p_period_ym
            RETURNING * INTO v_budget;

            UPDATE public.lic_ai_credit_reservation
            SET plan_id = p_plan_id,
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
            WHERE org_id = p_org_id AND period_ym = p_period_ym AND operation_key_uuid = p_operation_key_uuid;

            RETURN QUERY SELECT 'RESERVED'::TEXT, p_lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
            RETURN;
        END IF;
    END IF;

    IF v_budget.reserved_minor + v_budget.spent_minor + p_amount_minor > v_eff_limit THEN
        RETURN QUERY SELECT 'EXHAUSTED'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
        RETURN;
    END IF;

    UPDATE public.lic_ai_credit_budget
    SET reserved_minor = reserved_minor + p_amount_minor, updated_at = v_now_s
    WHERE org_id = p_org_id AND period_ym = p_period_ym
    RETURNING * INTO v_budget;

    INSERT INTO public.lic_ai_credit_reservation (
        id, org_id, period_ym, operation_key_uuid, plan_id, step_id, lease_token,
        cmd_receipt_id, tx1_lease_token, request_fingerprint, reserved_minor, state, lease_expires_at, created_at
    ) VALUES (
        p_res_id, p_org_id, p_period_ym, p_operation_key_uuid, p_plan_id, p_step_id, p_lease_token,
        p_cmd_receipt_id, p_tx1_lease_token, p_request_fingerprint, p_amount_minor, 'RESERVED',
        v_lease_expires_at, v_now_s
    );

    RETURN QUERY SELECT 'RESERVED'::TEXT, p_lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
END;
$$;
ALTER FUNCTION axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.lic_settle_ai_credits(
    p_org_id             TEXT,
    p_period_ym          TEXT,
    p_operation_key_uuid TEXT,
    p_lease_token        TEXT,
    p_actual_minor       BIGINT
)
RETURNS TABLE(outcome TEXT, reserved_minor BIGINT, spent_minor BIGINT, limit_minor BIGINT)
LANGUAGE plpgsql
SECURITY INVOKER
SET search_path = pg_catalog
AS $$
#variable_conflict use_column
DECLARE
    v_res    public.lic_ai_credit_reservation%ROWTYPE;
    v_budget public.lic_ai_credit_budget%ROWTYPE;
    v_eff    BIGINT;
    v_now_s  BIGINT := EXTRACT(EPOCH FROM now())::BIGINT;
BEGIN
    IF axioma.current_org_id() IS DISTINCT FROM p_org_id THEN
        RAISE EXCEPTION 'ERR_ORG_GUC_MISMATCH: org %', p_org_id USING ERRCODE = '42501';
    END IF;

    SELECT * INTO v_budget
    FROM public.lic_ai_credit_budget b
    WHERE b.org_id = p_org_id AND b.period_ym = p_period_ym
    FOR UPDATE;

    IF NOT FOUND THEN
        RETURN QUERY SELECT 'NOT_FOUND'::TEXT, 0::BIGINT, 0::BIGINT, 0::BIGINT;
        RETURN;
    END IF;
    v_eff := LEAST(v_budget.limit_minor, v_budget.configured_limit_minor);

    SELECT * INTO v_res
    FROM public.lic_ai_credit_reservation r
    WHERE r.org_id = p_org_id AND r.period_ym = p_period_ym AND r.operation_key_uuid = p_operation_key_uuid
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
        UPDATE public.lic_ai_credit_budget
        SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0), updated_at = v_now_s
        WHERE org_id = p_org_id AND period_ym = p_period_ym
        RETURNING * INTO v_budget;
        UPDATE public.lic_ai_credit_reservation
        SET state = 'EXPIRE_RELEASED', settled_at = v_now_s
        WHERE org_id = p_org_id AND period_ym = p_period_ym AND operation_key_uuid = p_operation_key_uuid;
        RETURN QUERY SELECT 'LEASE_EXPIRED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    ELSIF p_actual_minor < 0 OR p_actual_minor > v_res.reserved_minor THEN
        RETURN QUERY SELECT 'ACTUAL_EXCEEDS_RESERVED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
        RETURN;
    END IF;

    UPDATE public.lic_ai_credit_budget
    SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0),
        spent_minor = spent_minor + p_actual_minor,
        updated_at = v_now_s
    WHERE org_id = p_org_id AND period_ym = p_period_ym
    RETURNING * INTO v_budget;

    UPDATE public.lic_ai_credit_reservation
    SET state = 'SETTLED',
        settled_minor = p_actual_minor,
        settled_at = v_now_s
    WHERE org_id = p_org_id AND period_ym = p_period_ym AND operation_key_uuid = p_operation_key_uuid;

    RETURN QUERY SELECT 'SETTLED'::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff;
END;
$$;
ALTER FUNCTION axioma.lic_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.lic_expire_release_ai_credits()
RETURNS INTEGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_count INTEGER := 0;
    v_now_s BIGINT := EXTRACT(EPOCH FROM now())::BIGINT;
    v_cand  RECORD;
    v_res   public.lic_ai_credit_reservation%ROWTYPE;
BEGIN
    FOR v_cand IN
        SELECT org_id, period_ym, operation_key_uuid
        FROM public.lic_ai_credit_reservation
        WHERE state = 'RESERVED' AND left(lease_token,4) <> 'amt_'
          AND lease_expires_at <= now()
        ORDER BY lease_expires_at ASC
    LOOP
        PERFORM 1
        FROM public.lic_ai_credit_budget
        WHERE org_id = v_cand.org_id AND period_ym = v_cand.period_ym
        FOR UPDATE;

        SELECT * INTO v_res
        FROM public.lic_ai_credit_reservation
        WHERE org_id = v_cand.org_id
          AND period_ym = v_cand.period_ym
          AND operation_key_uuid = v_cand.operation_key_uuid
          AND state = 'RESERVED' AND left(lease_token,4) <> 'amt_'
          AND lease_expires_at <= now()
        FOR UPDATE SKIP LOCKED;

        IF FOUND THEN
            UPDATE public.lic_ai_credit_budget
            SET reserved_minor = GREATEST(reserved_minor - v_res.reserved_minor, 0),
                updated_at = v_now_s
            WHERE org_id = v_res.org_id AND period_ym = v_res.period_ym;

            UPDATE public.lic_ai_credit_reservation
            SET state = 'EXPIRE_RELEASED',
                settled_at = v_now_s
            WHERE org_id = v_res.org_id
              AND period_ym = v_res.period_ym
              AND operation_key_uuid = v_res.operation_key_uuid;

            v_count := v_count + 1;
        END IF;
    END LOOP;
    RETURN v_count;
END;
$$;
ALTER FUNCTION axioma.lic_expire_release_ai_credits() OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_expire_release_ai_credits() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_expire_release_ai_credits() TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
