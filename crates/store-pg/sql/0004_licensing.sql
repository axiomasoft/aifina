-- =============================================================================
-- AiFina 2.0 — P2.6 Data Plane Licensing: Clock Anchor, Scope State & Paired RLS
-- Migration 0004 (part 1/2)
-- =============================================================================

CREATE TABLE IF NOT EXISTS public.lic_state (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at BIGINT NOT NULL,
    lease TEXT COLLATE "C" CHECK ((lease IS NULL OR ((lease::jsonb IS NOT NULL)))),
    verification_state TEXT COLLATE "C" NOT NULL,
    updated_at BIGINT NOT NULL,
    hw_fingerprint_salts_json TEXT COLLATE "C" CHECK ((hw_fingerprint_salts_json IS NULL OR ((hw_fingerprint_salts_json::jsonb IS NOT NULL)))),
    monotonic_clock_anchor BIGINT,
    PRIMARY KEY (id)
);

ALTER TABLE public.lic_state
    ADD COLUMN IF NOT EXISTS scope_key TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS account_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS instance_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS envelope_seq BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS payload_sha256 TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS signed_envelope_jcs TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS ed25519_key_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS ed25519_signature_b64 TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS plane_a_state TEXT COLLATE "C" NOT NULL DEFAULT 'READ_ONLY_EXPIRED',
    ADD COLUMN IF NOT EXISTS tamper_detected BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS tamper_reason TEXT COLLATE "C";

-- Fail-closed upgrade: lock any pre-existing unverified rows without signed .axlic
UPDATE public.lic_state
SET verification_state = 'UNVERIFIED_LOCKED',
    plane_a_state = 'READ_ONLY_EXPIRED',
    tamper_detected = FALSE
WHERE signed_envelope_jcs IS NULL
  AND verification_state <> 'UNVERIFIED_LOCKED';

ALTER TABLE public.lic_state OWNER TO aifina_owner;
REVOKE ALL ON TABLE public.lic_state FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
GRANT SELECT ON TABLE public.lic_state TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE TABLE IF NOT EXISTS public.lic_scope_state (
    scope_key                  TEXT COLLATE "C" PRIMARY KEY,
    lic_state_id               TEXT COLLATE "C" NOT NULL REFERENCES public.lic_state (id),
    account_id                 TEXT COLLATE "C" NOT NULL,
    instance_id                TEXT COLLATE "C",
    last_accepted_envelope_seq BIGINT NOT NULL DEFAULT 0 CHECK (last_accepted_envelope_seq >= 0),
    payload_sha256             TEXT COLLATE "C" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    signed_envelope_jcs        TEXT COLLATE "C" NOT NULL,
    plane_a_state              TEXT COLLATE "C" NOT NULL CHECK (plane_a_state IN (
        'VALID', 'EXPIRING_WARN', 'GRACE', 'LEGACY_STATUTORY_COMPLETION',
        'READ_ONLY_EXPIRED', 'READ_ONLY_OVER_QUOTA', 'ENVELOPE_CONFLICT_QUARANTINE', 'TAMPER_FAIL_CLOSED'
    )),
    tariffler_policy_epoch     BIGINT NOT NULL DEFAULT 0 CHECK (tariffler_policy_epoch >= 0),
    clock_anchor_epoch         BIGINT NOT NULL DEFAULT 0 CHECK (clock_anchor_epoch >= 0),
    tamper_detected            BOOLEAN NOT NULL DEFAULT FALSE,
    tamper_reason              TEXT COLLATE "C",
    hw_rebind_request_json     TEXT COLLATE "C",
    updated_at                 BIGINT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_lic_scope_state_acct_inst
    ON public.lic_scope_state (account_id, COALESCE(instance_id, '__NULL__'));

CREATE OR REPLACE FUNCTION axioma.fn_guard_lic_scope_state_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.last_accepted_envelope_seq < OLD.last_accepted_envelope_seq THEN
        RAISE EXCEPTION 'ERR_LIC_SEQ_ROLLBACK: last_accepted_envelope_seq cannot decrease'
            USING ERRCODE = '55000';
    END IF;
    IF NEW.tariffler_policy_epoch < OLD.tariffler_policy_epoch THEN
        RAISE EXCEPTION 'ERR_LIC_POLICY_EPOCH_ROLLBACK: tariffler_policy_epoch cannot decrease (% -> %)',
            OLD.tariffler_policy_epoch, NEW.tariffler_policy_epoch
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_lic_scope_state_monotonic() OWNER TO aifina_owner;

DROP TRIGGER IF EXISTS trg_lic_scope_state_monotonic ON public.lic_scope_state;
CREATE TRIGGER trg_lic_scope_state_monotonic
    BEFORE UPDATE ON public.lic_scope_state
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_lic_scope_state_monotonic();

ALTER TABLE public.lic_scope_state OWNER TO aifina_owner;
REVOKE ALL ON TABLE public.lic_scope_state FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
GRANT SELECT ON TABLE public.lic_scope_state TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE TABLE IF NOT EXISTS public.lic_clock_anchor (
    scope_key        TEXT COLLATE "C" PRIMARY KEY,
    hwm_epoch_secs   BIGINT NOT NULL CHECK (hwm_epoch_secs >= 0),
    last_os_now_secs BIGINT NOT NULL CHECK (last_os_now_secs >= 0),
    tamper_detected  BOOLEAN NOT NULL DEFAULT FALSE,
    tamper_reason    TEXT COLLATE "C",
    envelope_seq     BIGINT NOT NULL DEFAULT 0 CHECK (envelope_seq >= 0),
    updated_at       BIGINT NOT NULL
);

ALTER TABLE public.lic_clock_anchor OWNER TO aifina_owner;
REVOKE ALL ON TABLE public.lic_clock_anchor FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
GRANT SELECT ON TABLE public.lic_clock_anchor TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE TABLE IF NOT EXISTS public.lic_org_scope_binding (
    id                TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id            TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    scope_key         TEXT COLLATE "C" NOT NULL,
    account_id        TEXT COLLATE "C" NOT NULL,
    quota_rank        INTEGER NOT NULL DEFAULT 100,
    over_quota_demoted BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at        BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    UNIQUE (org_id)
);
CALL axioma.install_paired_force_rls('public', 'lic_org_scope_binding', 'org_id', NULL, NULL, false, false, false);

CREATE TABLE IF NOT EXISTS public.lic_close_run_admission (
    id           TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id       TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    period_ym    TEXT COLLATE "C" NOT NULL CHECK (period_ym ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    close_run_id TEXT COLLATE "C" NOT NULL,
    status       TEXT COLLATE "C" NOT NULL CHECK (status IN ('OPEN', 'CLOSED')),
    opened_at    BIGINT NOT NULL,
    closed_at    BIGINT,
    PRIMARY KEY (org_id, id),
    UNIQUE (org_id, close_run_id)
);
CALL axioma.install_paired_force_rls('public', 'lic_close_run_admission', 'org_id', NULL, NULL, false, false, false);

-- Paired atomic update across lic_state + lic_scope_state + lic_clock_anchor in ONE txn
CREATE OR REPLACE FUNCTION axioma.lic_apply_envelope_atomic(
    p_lic_state_id           TEXT,
    p_scope_key              TEXT,
    p_account_id             TEXT,
    p_instance_id            TEXT,
    p_envelope_seq           BIGINT,
    p_payload_sha256         TEXT,
    p_signed_envelope_jcs    TEXT,
    p_ed25519_key_id         TEXT,
    p_ed25519_sig_b64        TEXT,
    p_plane_a_state          TEXT,
    p_tariffler_policy_epoch BIGINT,
    p_clock_hwm_epoch        BIGINT,
    p_os_now_secs            BIGINT,
    p_hw_rebind_json         TEXT
)
RETURNS TABLE(outcome TEXT, stored_seq BIGINT, stored_sha256 TEXT, plane_a_state TEXT)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_seq   BIGINT;
    v_sha   TEXT;
    v_state TEXT;
    v_epoch BIGINT;
BEGIN
    SELECT s.last_accepted_envelope_seq, s.payload_sha256, s.plane_a_state, s.tariffler_policy_epoch
    INTO v_seq, v_sha, v_state, v_epoch
    FROM public.lic_scope_state s
    WHERE s.scope_key = p_scope_key
    FOR UPDATE;

    IF FOUND THEN
        IF p_envelope_seq < v_seq THEN
            RETURN QUERY SELECT 'STALE_ENVELOPE_SEQ'::TEXT, v_seq, v_sha, v_state;
            RETURN;
        ELSIF p_envelope_seq = v_seq THEN
            IF v_sha = p_payload_sha256 THEN
                RETURN QUERY SELECT 'IDEMPOTENT_NOOP'::TEXT, v_seq, v_sha, v_state;
                RETURN;
            ELSE
                UPDATE public.lic_scope_state
                SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE',
                    tamper_reason = 'CONFLICTING_PAYLOAD_SAME_SEQ',
                    updated_at = p_os_now_secs
                WHERE scope_key = p_scope_key;

                UPDATE public.lic_state
                SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE',
                    verification_state = 'ENVELOPE_CONFLICT_QUARANTINE',
                    tamper_reason = 'CONFLICTING_PAYLOAD_SAME_SEQ',
                    updated_at = p_os_now_secs
                WHERE scope_key = p_scope_key;

                RETURN QUERY SELECT 'ENVELOPE_CONFLICT_QUARANTINE'::TEXT, v_seq, v_sha, 'ENVELOPE_CONFLICT_QUARANTINE'::TEXT;
                RETURN;
            END IF;
        ELSIF p_tariffler_policy_epoch < v_epoch THEN
            RETURN QUERY SELECT 'STALE_POLICY_EPOCH'::TEXT, v_epoch, v_sha, v_state;
            RETURN;
        END IF;
    END IF;

    INSERT INTO public.lic_state (
        id, created_at, lease, verification_state, updated_at,
        hw_fingerprint_salts_json, monotonic_clock_anchor,
        scope_key, account_id, instance_id, envelope_seq, payload_sha256,
        signed_envelope_jcs, ed25519_key_id, ed25519_signature_b64,
        plane_a_state, tamper_detected, tamper_reason
    ) VALUES (
        p_lic_state_id, p_os_now_secs, p_signed_envelope_jcs, p_plane_a_state, p_os_now_secs,
        p_hw_rebind_json, p_clock_hwm_epoch,
        p_scope_key, p_account_id, p_instance_id, p_envelope_seq, p_payload_sha256,
        p_signed_envelope_jcs, p_ed25519_key_id, p_ed25519_sig_b64,
        p_plane_a_state, FALSE, NULL
    )
    ON CONFLICT (id) DO UPDATE SET
        lease = EXCLUDED.lease,
        verification_state = EXCLUDED.verification_state,
        updated_at = EXCLUDED.updated_at,
        hw_fingerprint_salts_json = EXCLUDED.hw_fingerprint_salts_json,
        monotonic_clock_anchor = GREATEST(COALESCE(public.lic_state.monotonic_clock_anchor, 0), EXCLUDED.monotonic_clock_anchor),
        scope_key = EXCLUDED.scope_key,
        account_id = EXCLUDED.account_id,
        instance_id = EXCLUDED.instance_id,
        envelope_seq = EXCLUDED.envelope_seq,
        payload_sha256 = EXCLUDED.payload_sha256,
        signed_envelope_jcs = EXCLUDED.signed_envelope_jcs,
        ed25519_key_id = EXCLUDED.ed25519_key_id,
        ed25519_signature_b64 = EXCLUDED.ed25519_signature_b64,
        plane_a_state = EXCLUDED.plane_a_state,
        tamper_detected = FALSE,
        tamper_reason = NULL;

    INSERT INTO public.lic_clock_anchor (
        scope_key, hwm_epoch_secs, last_os_now_secs, tamper_detected,
        tamper_reason, envelope_seq, updated_at
    ) VALUES (
        p_scope_key, p_clock_hwm_epoch, p_os_now_secs, FALSE,
        NULL, p_envelope_seq, p_os_now_secs
    )
    ON CONFLICT (scope_key) DO UPDATE SET
        hwm_epoch_secs = GREATEST(public.lic_clock_anchor.hwm_epoch_secs, EXCLUDED.hwm_epoch_secs),
        last_os_now_secs = EXCLUDED.last_os_now_secs,
        tamper_detected = FALSE,
        tamper_reason = NULL,
        envelope_seq = EXCLUDED.envelope_seq,
        updated_at = EXCLUDED.updated_at;

    INSERT INTO public.lic_scope_state (
        scope_key, lic_state_id, account_id, instance_id, last_accepted_envelope_seq,
        payload_sha256, signed_envelope_jcs, plane_a_state, tariffler_policy_epoch,
        clock_anchor_epoch, tamper_detected, tamper_reason, hw_rebind_request_json, updated_at
    ) VALUES (
        p_scope_key, p_lic_state_id, p_account_id, p_instance_id, p_envelope_seq,
        p_payload_sha256, p_signed_envelope_jcs, p_plane_a_state, p_tariffler_policy_epoch,
        p_clock_hwm_epoch, FALSE, NULL, p_hw_rebind_json, p_os_now_secs
    )
    ON CONFLICT (scope_key) DO UPDATE SET
        lic_state_id = EXCLUDED.lic_state_id,
        last_accepted_envelope_seq = EXCLUDED.last_accepted_envelope_seq,
        payload_sha256 = EXCLUDED.payload_sha256,
        signed_envelope_jcs = EXCLUDED.signed_envelope_jcs,
        plane_a_state = EXCLUDED.plane_a_state,
        tariffler_policy_epoch = EXCLUDED.tariffler_policy_epoch,
        clock_anchor_epoch = GREATEST(public.lic_scope_state.clock_anchor_epoch, EXCLUDED.clock_anchor_epoch),
        tamper_detected = FALSE,
        tamper_reason = NULL,
        hw_rebind_request_json = EXCLUDED.hw_rebind_request_json,
        updated_at = EXCLUDED.updated_at;

    RETURN QUERY SELECT 'ACCEPTED_ADVANCE'::TEXT, p_envelope_seq, p_payload_sha256, p_plane_a_state;
END;
$$;
ALTER FUNCTION axioma.lic_apply_envelope_atomic(TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_apply_envelope_atomic(TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_apply_envelope_atomic(TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, BIGINT, BIGINT, TEXT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.lic_advance_clock_or_tamper(
    p_scope_key       TEXT,
    p_hwm_epoch_secs  BIGINT,
    p_os_now_secs     BIGINT,
    p_tamper_detected BOOLEAN,
    p_tamper_reason   TEXT,
    p_plane_a_state   TEXT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    INSERT INTO public.lic_clock_anchor (
        scope_key, hwm_epoch_secs, last_os_now_secs, tamper_detected,
        tamper_reason, envelope_seq, updated_at
    ) VALUES (
        p_scope_key, p_hwm_epoch_secs, p_os_now_secs, p_tamper_detected,
        CASE WHEN p_tamper_detected THEN p_tamper_reason ELSE NULL END, 0, p_os_now_secs
    )
    ON CONFLICT (scope_key) DO UPDATE SET
        hwm_epoch_secs = GREATEST(public.lic_clock_anchor.hwm_epoch_secs, EXCLUDED.hwm_epoch_secs),
        last_os_now_secs = EXCLUDED.last_os_now_secs,
        tamper_detected = public.lic_clock_anchor.tamper_detected OR EXCLUDED.tamper_detected,
        tamper_reason = CASE WHEN EXCLUDED.tamper_detected THEN EXCLUDED.tamper_reason ELSE public.lic_clock_anchor.tamper_reason END,
        updated_at = EXCLUDED.updated_at;

    UPDATE public.lic_scope_state
    SET clock_anchor_epoch = GREATEST(clock_anchor_epoch, p_hwm_epoch_secs),
        tamper_detected = tamper_detected OR p_tamper_detected,
        tamper_reason = CASE WHEN p_tamper_detected THEN p_tamper_reason ELSE tamper_reason END,
        plane_a_state = CASE
            WHEN p_tamper_detected OR tamper_detected THEN 'TAMPER_FAIL_CLOSED'
            WHEN p_plane_a_state IS NOT NULL THEN p_plane_a_state
            ELSE plane_a_state
        END,
        updated_at = p_os_now_secs
    WHERE scope_key = p_scope_key;

    UPDATE public.lic_state
    SET monotonic_clock_anchor = GREATEST(COALESCE(monotonic_clock_anchor, 0), p_hwm_epoch_secs),
        tamper_detected = tamper_detected OR p_tamper_detected,
        tamper_reason = CASE WHEN p_tamper_detected THEN p_tamper_reason ELSE tamper_reason END,
        plane_a_state = CASE
            WHEN p_tamper_detected OR tamper_detected THEN 'TAMPER_FAIL_CLOSED'
            WHEN p_plane_a_state IS NOT NULL THEN p_plane_a_state
            ELSE plane_a_state
        END,
        updated_at = p_os_now_secs
    WHERE scope_key = p_scope_key;
END;
$$;
ALTER FUNCTION axioma.lic_advance_clock_or_tamper(TEXT, BIGINT, BIGINT, BOOLEAN, TEXT, TEXT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_advance_clock_or_tamper(TEXT, BIGINT, BIGINT, BOOLEAN, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_advance_clock_or_tamper(TEXT, BIGINT, BIGINT, BOOLEAN, TEXT, TEXT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.lic_record_conflict_quarantine(
    p_scope_key   TEXT,
    p_reason      TEXT,
    p_os_now_secs BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    UPDATE public.lic_scope_state
    SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE',
        tamper_reason = p_reason,
        updated_at = p_os_now_secs
    WHERE scope_key = p_scope_key;

    UPDATE public.lic_state
    SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE',
        verification_state = 'ENVELOPE_CONFLICT_QUARANTINE',
        tamper_reason = p_reason,
        updated_at = p_os_now_secs
    WHERE scope_key = p_scope_key;
END;
$$;
ALTER FUNCTION axioma.lic_record_conflict_quarantine(TEXT, TEXT, BIGINT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_record_conflict_quarantine(TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_record_conflict_quarantine(TEXT, TEXT, BIGINT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.lic_bind_org_scope(
    p_row_id             TEXT,
    p_org_id             TEXT,
    p_scope_key          TEXT,
    p_account_id         TEXT,
    p_quota_rank         INTEGER,
    p_over_quota_demoted BOOLEAN,
    p_now_secs           BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY INVOKER
SET search_path = pg_catalog
AS $$
BEGIN
    IF axioma.current_org_id() IS DISTINCT FROM p_org_id THEN
        RAISE EXCEPTION 'ERR_ORG_GUC_MISMATCH: org %', p_org_id USING ERRCODE = '42501';
    END IF;
    INSERT INTO public.lic_org_scope_binding (
        id, org_id, scope_key, account_id, quota_rank, over_quota_demoted, updated_at
    ) VALUES (
        p_row_id, p_org_id, p_scope_key, p_account_id, p_quota_rank, p_over_quota_demoted, p_now_secs
    )
    ON CONFLICT (org_id) DO UPDATE SET
        scope_key = EXCLUDED.scope_key,
        account_id = EXCLUDED.account_id,
        quota_rank = EXCLUDED.quota_rank,
        over_quota_demoted = EXCLUDED.over_quota_demoted,
        updated_at = EXCLUDED.updated_at;
END;
$$;
ALTER FUNCTION axioma.lic_bind_org_scope(TEXT, TEXT, TEXT, TEXT, INTEGER, BOOLEAN, BIGINT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_bind_org_scope(TEXT, TEXT, TEXT, TEXT, INTEGER, BOOLEAN, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_bind_org_scope(TEXT, TEXT, TEXT, TEXT, INTEGER, BOOLEAN, BIGINT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

CREATE OR REPLACE FUNCTION axioma.lic_set_close_run_admission(
    p_row_id       TEXT,
    p_org_id       TEXT,
    p_period_ym    TEXT,
    p_close_run_id TEXT,
    p_status       TEXT,
    p_now_secs     BIGINT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY INVOKER
SET search_path = pg_catalog
AS $$
BEGIN
    IF axioma.current_org_id() IS DISTINCT FROM p_org_id THEN
        RAISE EXCEPTION 'ERR_ORG_GUC_MISMATCH: org %', p_org_id USING ERRCODE = '42501';
    END IF;
    INSERT INTO public.lic_close_run_admission (
        id, org_id, period_ym, close_run_id, status, opened_at, closed_at
    ) VALUES (
        p_row_id, p_org_id, p_period_ym, p_close_run_id, p_status, p_now_secs,
        CASE WHEN p_status = 'CLOSED' THEN p_now_secs ELSE NULL END
    )
    ON CONFLICT (org_id, close_run_id) DO UPDATE SET
        status = EXCLUDED.status,
        closed_at = CASE WHEN EXCLUDED.status = 'CLOSED' THEN p_now_secs ELSE NULL END;
END;
$$;
ALTER FUNCTION axioma.lic_set_close_run_admission(TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT) OWNER TO aifina_owner;
REVOKE ALL ON FUNCTION axioma.lic_set_close_run_admission(TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.lic_set_close_run_admission(TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
