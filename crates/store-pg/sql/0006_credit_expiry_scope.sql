-- Replace the original global reaper under the existing owner and EXECUTE grants.
-- Always run in the caller’s fenced transaction with paired FORCE RLS.
CREATE OR REPLACE FUNCTION axioma.lic_expire_release_ai_credits()
RETURNS INTEGER
LANGUAGE plpgsql
SECURITY INVOKER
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
        WHERE org_id = axioma.current_org_id() AND state = 'HELD'
          AND lease_expires_at <= now()
        ORDER BY org_id, period_ym, operation_key_uuid
    LOOP
        PERFORM 1
        FROM public.lic_ai_credit_budget
        WHERE org_id = v_cand.org_id AND period_ym = v_cand.period_ym
        ORDER BY wallet_id ASC FOR UPDATE;

        SELECT * INTO v_res
        FROM public.lic_ai_credit_reservation
        WHERE org_id = v_cand.org_id
          AND period_ym = v_cand.period_ym
          AND operation_key_uuid = v_cand.operation_key_uuid
          AND state = 'HELD'
          AND lease_expires_at <= now()
        FOR UPDATE SKIP LOCKED;

        IF FOUND THEN
            UPDATE public.lic_ai_credit_budget
            SET reserved_minor = reserved_minor - v_res.reserved_minor,
                updated_at = v_now_s
            WHERE org_id = v_res.org_id AND period_ym = v_res.period_ym;

            UPDATE public.lic_ai_credit_reservation
            SET state = 'EXPIRED',
                settled_at = v_now_s
            WHERE org_id = v_res.org_id
              AND period_ym = v_res.period_ym
              AND operation_key_uuid = v_res.operation_key_uuid AND state = 'HELD';

            v_count := v_count + 1;
        END IF;
    END LOOP;
    UPDATE public.lic_ai_credit_budget SET carry_ticks=0
    WHERE org_id = axioma.current_org_id() AND period_ym < to_char(now() AT TIME ZONE 'UTC','YYYY-MM') AND carry_ticks>0;
    RETURN v_count;
END;
$$;
