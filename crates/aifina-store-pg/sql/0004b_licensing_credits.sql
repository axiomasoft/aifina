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
    state               TEXT COLLATE "C" NOT NULL,
    lease_expires_at    TIMESTAMPTZ NOT NULL,
    created_at          BIGINT NOT NULL,
    settled_at          BIGINT,
    PRIMARY KEY (org_id, id),
    UNIQUE (org_id, period_ym, operation_key_uuid),
    UNIQUE (org_id, period_ym, plan_id, step_id)
);
ALTER TABLE public.lic_ai_credit_budget
    ADD COLUMN IF NOT EXISTS wallet_id TEXT GENERATED ALWAYS AS (id) STORED,
    ADD COLUMN IF NOT EXISTS cap_minor BIGINT GENERATED ALWAYS AS (limit_minor) STORED,
    ADD COLUMN IF NOT EXISTS carry_ticks BIGINT NOT NULL DEFAULT 0 CHECK (carry_ticks BETWEEN 0 AND 2999999),
    ADD COLUMN IF NOT EXISTS debt_minor BIGINT NOT NULL DEFAULT 0 CHECK (debt_minor >= 0);
ALTER TABLE public.lic_ai_credit_budget DROP CONSTRAINT IF EXISTS ai_budget_cap,
    ADD CONSTRAINT ai_budget_cap CHECK (spent_minor + reserved_minor <= cap_minor);
ALTER TABLE public.lic_ai_credit_reservation
    ADD COLUMN IF NOT EXISTS ticks_per_token BIGINT CHECK(ticks_per_token>=0),
    ADD COLUMN IF NOT EXISTS tariff TEXT NOT NULL DEFAULT 'legacy',
    ADD COLUMN IF NOT EXISTS currency TEXT NOT NULL DEFAULT 'RUB' CHECK (currency ~ '^[A-Z]{3}$'),
    ADD COLUMN IF NOT EXISTS rounding_mode TEXT NOT NULL DEFAULT 'Floor' CHECK (rounding_mode='Floor'),
    ADD COLUMN IF NOT EXISTS debt_debit_minor BIGINT NOT NULL DEFAULT 0 CHECK (debt_debit_minor >= 0),
    ADD COLUMN IF NOT EXISTS usage_minor BIGINT,
    ADD COLUMN IF NOT EXISTS usage_ticks BIGINT,
    ADD COLUMN IF NOT EXISTS receipt_reserved BIGINT,
    ADD COLUMN IF NOT EXISTS receipt_spent BIGINT,
    ADD COLUMN IF NOT EXISTS receipt_limit BIGINT;
DO $upgrade$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid='public.lic_ai_credit_reservation'::regclass AND conname='ai_lease_state') THEN
        ALTER TABLE public.lic_ai_credit_reservation DROP CONSTRAINT IF EXISTS lic_ai_credit_reservation_state_check;
        UPDATE public.lic_ai_credit_reservation SET id='ail_'||substr(id,5) WHERE left(id,4)='air_';
        UPDATE public.lic_ai_credit_reservation SET state=CASE state WHEN 'RESERVED' THEN 'HELD' ELSE 'EXPIRED' END
            WHERE state IN ('RESERVED','EXPIRE_RELEASED');
        UPDATE public.lic_ai_credit_reservation x SET usage_minor=settled_minor,usage_ticks=0,
            receipt_reserved=b.reserved_minor,receipt_spent=b.spent_minor,receipt_limit=least(b.limit_minor,b.configured_limit_minor)
            FROM public.lic_ai_credit_budget b WHERE x.org_id=b.org_id AND x.period_ym=b.period_ym AND x.state='SETTLED';
        ALTER TABLE public.lic_ai_credit_reservation ADD CONSTRAINT ai_lease_id CHECK (id ~ '^ail_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
            ADD CONSTRAINT ai_lease_state CHECK (state IN ('HELD','EXPIRED','DISPATCHING','SETTLED','PARTIALLY_SETTLED','PENDING_RECONCILIATION','RELEASED'));
    END IF;
END $upgrade$;
CREATE UNIQUE INDEX IF NOT EXISTS lic_ai_credit_reservation_key ON public.lic_ai_credit_reservation (org_id,operation_key_uuid) WHERE tariff <> 'legacy';
CREATE OR REPLACE FUNCTION axioma.immutable_credit_terms() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF (NEW.period_ym,NEW.tariff,NEW.ticks_per_token,NEW.currency,NEW.rounding_mode,NEW.operation_key_uuid,NEW.org_id,NEW.id)
        IS DISTINCT FROM (OLD.period_ym,OLD.tariff,OLD.ticks_per_token,OLD.currency,OLD.rounding_mode,OLD.operation_key_uuid,OLD.org_id,OLD.id)
    THEN RAISE EXCEPTION 'immutable credit terms' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER immutable_credit_terms BEFORE UPDATE ON public.lic_ai_credit_reservation
    FOR EACH ROW EXECUTE FUNCTION axioma.immutable_credit_terms();
CALL axioma.install_paired_force_rls('public', 'lic_ai_credit_reservation', 'org_id', NULL, NULL, false, false, false);
DROP POLICY IF EXISTS axg_owner_reaper ON public.lic_ai_credit_reservation;
CREATE POLICY axg_owner_reaper ON public.lic_ai_credit_reservation AS PERMISSIVE FOR ALL TO aifina_owner USING (org_id IS NOT NULL) WITH CHECK (org_id IS NOT NULL);

DROP FUNCTION IF EXISTS axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT);
DROP FUNCTION IF EXISTS axioma.lic_settle_ai_credits(TEXT, TEXT, TEXT, BIGINT);

DROP FUNCTION IF EXISTS axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT);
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
    p_request_fingerprint TEXT,
    p_tariff TEXT, p_rate BIGINT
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
    v_lease_expires_at := LEAST(now() + make_interval(secs => least(p_ttl_secs, 2147483647)), to_timestamp(v_eff_deadline));

    INSERT INTO public.lic_ai_credit_budget (
        id, org_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at
    ) VALUES (
        p_budget_id, p_org_id, p_period_ym, p_limit_minor, p_limit_minor, 0, 0, v_now_s
    )
    ON CONFLICT (org_id, period_ym) DO NOTHING;

    SELECT * INTO v_budget FROM public.lic_ai_credit_budget
    WHERE org_id = p_org_id AND period_ym = p_period_ym
    ORDER BY wallet_id ASC FOR UPDATE;
    v_eff_limit := LEAST(v_budget.limit_minor, v_budget.configured_limit_minor, p_limit_minor);

    SELECT * INTO v_res FROM public.lic_ai_credit_reservation
    WHERE org_id = p_org_id AND operation_key_uuid = p_operation_key_uuid FOR UPDATE;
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
    INSERT INTO public.lic_ai_credit_reservation (
        id, org_id, period_ym, operation_key_uuid, plan_id, step_id, lease_token,
        cmd_receipt_id, tx1_lease_token, request_fingerprint, reserved_minor, state, lease_expires_at, created_at, tariff, ticks_per_token
    ) VALUES (
        p_res_id, p_org_id, p_period_ym, p_operation_key_uuid, p_plan_id, p_step_id, p_lease_token,
        p_cmd_receipt_id, p_tx1_lease_token, p_request_fingerprint, p_amount_minor, 'HELD',
        v_lease_expires_at, v_now_s, p_tariff, p_rate
    ) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'CONFLICT_MISMATCH'::TEXT, ''::TEXT, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
        RETURN;
    END IF;
    UPDATE public.lic_ai_credit_budget
    SET reserved_minor = reserved_minor + p_amount_minor, updated_at = v_now_s
    WHERE org_id = p_org_id AND period_ym = p_period_ym
    RETURNING * INTO v_budget;
    RETURN QUERY SELECT 'HELD'::TEXT, p_lease_token, v_budget.reserved_minor, v_budget.spent_minor, v_eff_limit;
END;
$$;
ALTER FUNCTION axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, BIGINT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_reserve_ai_credits(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, BIGINT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

DROP FUNCTION IF EXISTS axioma.lic_settle_ai_credits(TEXT, TEXT, TEXT, TEXT, BIGINT);
CREATE OR REPLACE FUNCTION axioma.lic_settle_ai_credits(
    p_org_id             TEXT,
    p_rate BIGINT,
    p_operation_key_uuid TEXT,
    p_lease_token        TEXT,
    p_actual_minor       BIGINT,
    p_target TEXT, p_ticks BIGINT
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
    v_late BOOLEAN; v_ticks BIGINT; v_charge BIGINT; v_release BIGINT; v_debit BIGINT;
    v_now_s  BIGINT := EXTRACT(EPOCH FROM now())::BIGINT;
BEGIN
    IF axioma.current_org_id() IS DISTINCT FROM p_org_id THEN
        RAISE EXCEPTION 'ERR_ORG_GUC_MISMATCH: org %', p_org_id USING ERRCODE = '42501';
    END IF;

    -- Resolve the period from the original hold. Always lock the wallet before the lease.
    SELECT * INTO v_budget FROM public.lic_ai_credit_budget b
    WHERE b.org_id=p_org_id AND b.period_ym=(
        SELECT period_ym FROM public.lic_ai_credit_reservation WHERE org_id=p_org_id
        AND operation_key_uuid=p_operation_key_uuid AND lease_token=p_lease_token)
    ORDER BY wallet_id ASC FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'NOT_FOUND'::TEXT,0::BIGINT,0::BIGINT,0::BIGINT;
        RETURN;
    END IF;
    v_eff := least(v_budget.limit_minor,v_budget.configured_limit_minor);
    SELECT * INTO STRICT v_res FROM public.lic_ai_credit_reservation
    WHERE period_ym=v_budget.period_ym AND operation_key_uuid=p_operation_key_uuid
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
        UPDATE public.lic_ai_credit_reservation SET state='DISPATCHING'
        WHERE id=v_res.id AND org_id=p_org_id AND state = 'HELD' AND lease_expires_at>now();
    ELSIF p_target='PENDING_RECONCILIATION' THEN
        UPDATE public.lic_ai_credit_reservation SET state=p_target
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
        UPDATE public.lic_ai_credit_budget
        SET reserved_minor=reserved_minor-v_release, spent_minor=spent_minor+v_debit,
            debt_minor=debt_minor+(v_charge-v_debit), updated_at=v_now_s,
            carry_ticks=CASE WHEN period_ym < to_char(now() AT TIME ZONE 'UTC','YYYY-MM') THEN 0 ELSE v_ticks % 3000000 END
        WHERE org_id=p_org_id AND period_ym=v_res.period_ym RETURNING * INTO v_budget;
        UPDATE public.lic_ai_credit_reservation
        SET state=p_target,settled_minor=v_charge,usage_minor=p_actual_minor,usage_ticks=p_ticks,settled_at=v_now_s,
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
ALTER FUNCTION axioma.lic_settle_ai_credits(TEXT, BIGINT, TEXT, TEXT, BIGINT, TEXT, BIGINT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_settle_ai_credits(TEXT, BIGINT, TEXT, TEXT, BIGINT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_settle_ai_credits(TEXT, BIGINT, TEXT, TEXT, BIGINT, TEXT, BIGINT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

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
ALTER FUNCTION axioma.lic_expire_release_ai_credits() OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_expire_release_ai_credits() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_expire_release_ai_credits() TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
