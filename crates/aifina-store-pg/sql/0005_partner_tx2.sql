-- P2.7 Data Plane (`pod`) TX2 Partner Cutover, Autonomy Grants, In-Flight Tokens & Deferred Commit Guard.
-- Paired FORCE RLS (`tenant_id`, `org_id`) enforced on every tenant-scoped table.

CREATE TABLE IF NOT EXISTS public.agt_autonomy_grants (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    tenant_id               TEXT COLLATE "C" NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL,
    issuer_identity_id      TEXT COLLATE "C" NOT NULL,
    issuer_engagement_id    TEXT COLLATE "C",
    engagement_epoch        BIGINT           NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1),
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (status IN ('ACTIVE', 'REVOKED')),
    revoked_at              TIMESTAMPTZ,
    created_at              TIMESTAMPTZ      NOT NULL DEFAULT now()
);

ALTER TABLE public.agt_autonomy_grants
    ADD COLUMN IF NOT EXISTS cap_minor BIGINT NOT NULL DEFAULT 0 CHECK (cap_minor >= 0),
    ADD COLUMN IF NOT EXISTS used_minor BIGINT NOT NULL DEFAULT 0 CHECK (used_minor >= 0),
    ADD COLUMN IF NOT EXISTS currency TEXT;
CREATE INDEX IF NOT EXISTS agt_autonomy_grants_eng_idx
    ON public.agt_autonomy_grants (tenant_id, org_id, issuer_engagement_id, status);

ALTER TABLE public.agt_autonomy_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.agt_autonomy_grants FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS agt_autonomy_grants_tenant_iso ON public.agt_autonomy_grants;
CREATE POLICY agt_autonomy_grants_tenant_iso ON public.agt_autonomy_grants
    FOR ALL
    USING (
        tenant_id = current_setting('axioma.tenant_id', true)
        AND org_id = current_setting('axioma.org_id', true)
    )
    WITH CHECK (
        tenant_id = current_setting('axioma.tenant_id', true)
        AND org_id = current_setting('axioma.org_id', true)
    );

CREATE TABLE IF NOT EXISTS public.partner_confirmation_tokens (
    token_id            TEXT COLLATE "C" PRIMARY KEY,
    tenant_id           TEXT COLLATE "C" NOT NULL,
    org_id              TEXT COLLATE "C" NOT NULL,
    engagement_epoch    BIGINT           NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1),
    status              TEXT COLLATE "C" NOT NULL DEFAULT 'PREPARED'
        CHECK (status IN ('PREPARED', 'CONSUMED', 'INVALIDATED')),
    invalidated_at      TIMESTAMPTZ,
    created_at          TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS partner_conf_tokens_eng_idx
    ON public.partner_confirmation_tokens (tenant_id, org_id, engagement_epoch, status);

ALTER TABLE public.partner_confirmation_tokens ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.partner_confirmation_tokens FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS partner_conf_tokens_tenant_iso ON public.partner_confirmation_tokens;
CREATE POLICY partner_conf_tokens_tenant_iso ON public.partner_confirmation_tokens
    FOR ALL
    USING (
        tenant_id = current_setting('axioma.tenant_id', true)
        AND org_id = current_setting('axioma.org_id', true)
    )
    WITH CHECK (
        tenant_id = current_setting('axioma.tenant_id', true)
        AND org_id = current_setting('axioma.org_id', true)
    );

CREATE TABLE IF NOT EXISTS public.partner_handover_step_log (
    handover_id         TEXT COLLATE "C" NOT NULL,
    tenant_id           TEXT COLLATE "C" NOT NULL,
    org_id              TEXT COLLATE "C" NOT NULL,
    engagement_epoch    BIGINT           NOT NULL CHECK (engagement_epoch >= 1),
    step_name           TEXT COLLATE "C" NOT NULL,
    result_jcs          TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    completed_at        TIMESTAMPTZ      NOT NULL DEFAULT now(),
    PRIMARY KEY (handover_id, engagement_epoch, step_name)
);

ALTER TABLE public.partner_handover_step_log ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.partner_handover_step_log FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS partner_handover_step_tenant_iso ON public.partner_handover_step_log;
CREATE POLICY partner_handover_step_tenant_iso ON public.partner_handover_step_log
    FOR ALL
    USING (
        tenant_id = current_setting('axioma.tenant_id', true)
        AND org_id = current_setting('axioma.org_id', true)
    )
    WITH CHECK (
        tenant_id = current_setting('axioma.tenant_id', true)
        AND org_id = current_setting('axioma.org_id', true)
    );

GRANT SELECT, INSERT, UPDATE ON public.agt_autonomy_grants TO aifina_runtime, aifina_worker;
GRANT SELECT, INSERT, UPDATE ON public.partner_confirmation_tokens TO aifina_runtime, aifina_worker;
GRANT SELECT, INSERT, UPDATE ON public.partner_handover_step_log TO aifina_runtime, aifina_worker;

-- Deferred commit guard checking `axioma.authz_valid_until` (Unix epoch ms) strictly at COMMIT.
CREATE OR REPLACE FUNCTION public.fn_guard_authz_valid_until()
RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog
AS $$
DECLARE
    v_until_raw TEXT;
    v_until_ms  BIGINT;
    v_now_ms    BIGINT;
BEGIN
    v_until_raw := NULLIF(current_setting('axioma.authz_valid_until', true), '');
    IF v_until_raw IS NOT NULL THEN
        v_until_ms := v_until_raw::BIGINT;
        v_now_ms := FLOOR(EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::BIGINT;
        IF v_now_ms > v_until_ms THEN
            RAISE EXCEPTION 'ERR_AUTHZ_VALID_UNTIL_EXPIRED: authz decision expired (% > %)',
                v_now_ms, v_until_ms USING ERRCODE = '40001';
        END IF;
    END IF;
    RETURN NULL;
END;
$$;

-- Attach DEFERRABLE INITIALLY DEFERRED constraint triggers to partner TX2 & core commit tables.
DROP TRIGGER IF EXISTS trg_agt_autonomy_grants_authz_valid_until ON public.agt_autonomy_grants;
CREATE CONSTRAINT TRIGGER trg_agt_autonomy_grants_authz_valid_until
    AFTER INSERT OR UPDATE ON public.agt_autonomy_grants
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.fn_guard_authz_valid_until();

DROP TRIGGER IF EXISTS trg_partner_conf_tokens_authz_valid_until ON public.partner_confirmation_tokens;
CREATE CONSTRAINT TRIGGER trg_partner_conf_tokens_authz_valid_until
    AFTER INSERT OR UPDATE ON public.partner_confirmation_tokens
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION public.fn_guard_authz_valid_until();

DO $$
DECLARE
    v_tbl TEXT;
BEGIN
    FOREACH v_tbl IN ARRAY ARRAY[
        'sys_outbox',
        'cmd_receipt',
        'fin_journal_entry',
        'fin_journal_line'
    ] LOOP
        IF to_regclass('public.' || v_tbl) IS NOT NULL THEN
            EXECUTE format(
                'DROP TRIGGER IF EXISTS trg_%I_authz_valid_until ON public.%I',
                v_tbl, v_tbl
            );
            EXECUTE format(
                'CREATE CONSTRAINT TRIGGER trg_%I_authz_valid_until '
                || 'AFTER INSERT OR UPDATE ON public.%I '
                || 'DEFERRABLE INITIALLY DEFERRED '
                || 'FOR EACH ROW EXECUTE FUNCTION public.fn_guard_authz_valid_until()',
                v_tbl, v_tbl
            );
        END IF;
    END LOOP;
END;
$$;
