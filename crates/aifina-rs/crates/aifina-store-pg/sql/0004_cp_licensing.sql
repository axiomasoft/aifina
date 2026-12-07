-- =============================================================================
-- AiFina 2.0 — P2.6 Control Plane Licensing, Outbox & Shared Account AI Credits
-- Schema: aifina_cp (additive migration 0004)
-- =============================================================================

ALTER TABLE aifina_cp.cp_account_entitlement
    ADD COLUMN IF NOT EXISTS envelope_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS key_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS instance_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS contour TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS grace_days INTEGER NOT NULL DEFAULT 14
        CHECK (grace_days BETWEEN 14 AND 30),
    ADD COLUMN IF NOT EXISTS warn_before_days INTEGER NOT NULL DEFAULT 14
        CHECK (warn_before_days BETWEEN 7 AND 30),
    ADD COLUMN IF NOT EXISTS monotonic_clock_anchor_epoch BIGINT NOT NULL DEFAULT 0
        CHECK (monotonic_clock_anchor_epoch >= 0),
    ADD COLUMN IF NOT EXISTS clock_hwm_epoch BIGINT NOT NULL DEFAULT 0
        CHECK (clock_hwm_epoch >= 0),
    ADD COLUMN IF NOT EXISTS tamper_reason TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ NOT NULL DEFAULT now();

CREATE TABLE IF NOT EXISTS aifina_cp.cp_entitlement_instance_seq (
    scope_key                  TEXT COLLATE "C" PRIMARY KEY,
    tenant_account_id          TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    instance_id                TEXT COLLATE "C",
    last_accepted_envelope_seq BIGINT NOT NULL DEFAULT 0 CHECK (last_accepted_envelope_seq >= 0),
    tariffler_policy_epoch     BIGINT NOT NULL DEFAULT 0 CHECK (tariffler_policy_epoch >= 0),
    payload_sha256             TEXT COLLATE "C" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    plane_a_state              TEXT COLLATE "C" NOT NULL CHECK (plane_a_state IN (
        'VALID', 'EXPIRING_WARN', 'GRACE', 'LEGACY_STATUTORY_COMPLETION',
        'READ_ONLY_EXPIRED', 'READ_ONLY_OVER_QUOTA', 'ENVELOPE_CONFLICT_QUARANTINE', 'TAMPER_FAIL_CLOSED'
    )),
    tamper_reason              TEXT COLLATE "C",
    updated_at                 TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE aifina_cp.cp_entitlement_instance_seq
    ADD COLUMN IF NOT EXISTS tariffler_policy_epoch BIGINT NOT NULL DEFAULT 0
        CHECK (tariffler_policy_epoch >= 0);

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.last_accepted_envelope_seq < OLD.last_accepted_envelope_seq THEN
        RAISE EXCEPTION 'ERR_CP_ENTITLEMENT_ROLLBACK: last_accepted_envelope_seq cannot decrease'
            USING ERRCODE = '55000';
    END IF;
    IF NEW.tariffler_policy_epoch < OLD.tariffler_policy_epoch THEN
        RAISE EXCEPTION 'ERR_CP_POLICY_EPOCH_ROLLBACK: tariffler_policy_epoch cannot decrease (% -> %)',
            OLD.tariffler_policy_epoch, NEW.tariffler_policy_epoch
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic() OWNER TO aifina_cp_owner;

CREATE UNIQUE INDEX IF NOT EXISTS uq_cp_entitlement_instance_seq_scope
    ON aifina_cp.cp_entitlement_instance_seq (tenant_account_id, COALESCE(instance_id, '__NULL__'));

DROP TRIGGER IF EXISTS trg_cp_entitlement_instance_seq_monotonic
    ON aifina_cp.cp_entitlement_instance_seq;
CREATE TRIGGER trg_cp_entitlement_instance_seq_monotonic
    BEFORE UPDATE ON aifina_cp.cp_entitlement_instance_seq
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic();

CREATE TABLE IF NOT EXISTS aifina_cp.cp_entitlement_outbox (
    outbox_id          BIGSERIAL PRIMARY KEY,
    tenant_account_id  TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    scope_key          TEXT COLLATE "C" NOT NULL,
    envelope_seq       BIGINT NOT NULL CHECK (envelope_seq >= 0),
    payload_sha256     TEXT COLLATE "C" NOT NULL CHECK (payload_sha256 ~ '^[0-9a-f]{64}$'),
    envelope_jcs       TEXT COLLATE "C" NOT NULL,
    plane_a_state      TEXT COLLATE "C" NOT NULL,
    target_pod_id      TEXT COLLATE "C" NOT NULL,
    status             TEXT COLLATE "C" NOT NULL DEFAULT 'PENDING'
        CHECK (status IN ('PENDING', 'DELIVERED')),
    attempts           INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    delivered_at       TIMESTAMPTZ,
    UNIQUE (scope_key, envelope_seq, payload_sha256, target_pod_id)
);

CREATE INDEX IF NOT EXISTS ix_cp_entitlement_outbox_pending
    ON aifina_cp.cp_entitlement_outbox (target_pod_id, status, outbox_id)
    WHERE status = 'PENDING';

CREATE TABLE IF NOT EXISTS aifina_cp.cp_account_ai_credit_budget (
    tenant_account_id      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    period_ym              TEXT COLLATE "C" NOT NULL
        CHECK (period_ym ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    configured_limit_minor BIGINT NOT NULL CHECK (configured_limit_minor >= 0),
    limit_minor            BIGINT NOT NULL CHECK (limit_minor >= 0),
    reserved_minor         BIGINT NOT NULL DEFAULT 0 CHECK (reserved_minor >= 0),
    spent_minor            BIGINT NOT NULL DEFAULT 0 CHECK (spent_minor >= 0),
    updated_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_account_id, period_ym),
    CHECK (reserved_minor + spent_minor <= limit_minor)
);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_account_ai_credit_reservation (
    tenant_account_id   TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    period_ym           TEXT COLLATE "C" NOT NULL
        CHECK (period_ym ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    operation_key_uuid  TEXT COLLATE "C" NOT NULL,
    org_id              TEXT COLLATE "C" NOT NULL,
    plan_id             TEXT COLLATE "C" NOT NULL,
    step_id             TEXT COLLATE "C" NOT NULL,
    lease_token         TEXT COLLATE "C" NOT NULL,
    cmd_receipt_id      TEXT COLLATE "C" NOT NULL,
    tx1_lease_token     TEXT COLLATE "C" NOT NULL,
    request_fingerprint TEXT COLLATE "C" NOT NULL,
    reserved_minor      BIGINT NOT NULL CHECK (reserved_minor > 0),
    settled_minor       BIGINT NOT NULL DEFAULT 0 CHECK (settled_minor >= 0),
    state               TEXT COLLATE "C" NOT NULL
        CHECK (state IN ('RESERVED', 'SETTLED', 'EXPIRE_RELEASED')),
    lease_expires_at    TIMESTAMPTZ NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    settled_at          TIMESTAMPTZ,
    PRIMARY KEY (tenant_account_id, period_ym, operation_key_uuid),
    UNIQUE (tenant_account_id, period_ym, plan_id, step_id)
);

CREATE OR REPLACE VIEW aifina_cp.cp_entitlement_cache AS
SELECT p.org_id, e.*
FROM aifina_cp.cp_tenant_placement p
JOIN aifina_cp.cp_account_entitlement e ON e.tenant_account_id = p.tenant_account_id;

ALTER TABLE aifina_cp.cp_entitlement_instance_seq     OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_entitlement_outbox           OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_account_ai_credit_budget     OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_account_ai_credit_reservation OWNER TO aifina_cp_owner;
ALTER VIEW  aifina_cp.cp_entitlement_cache            OWNER TO aifina_cp_owner;

REVOKE ALL ON
    aifina_cp.cp_entitlement_instance_seq,
    aifina_cp.cp_entitlement_outbox,
    aifina_cp.cp_account_ai_credit_budget,
    aifina_cp.cp_account_ai_credit_reservation,
    aifina_cp.cp_entitlement_cache
FROM PUBLIC, aifina_cp_runtime;

GRANT SELECT ON
    aifina_cp.cp_entitlement_instance_seq,
    aifina_cp.cp_entitlement_outbox,
    aifina_cp.cp_account_ai_credit_budget,
    aifina_cp.cp_account_ai_credit_reservation,
    aifina_cp.cp_entitlement_cache
TO aifina_cp_runtime;

-- SECURITY DEFINER: apply verified .axlic envelope monotonically & enqueue pod outbox deliveries
CREATE OR REPLACE FUNCTION aifina_cp.cp_apply_entitlement_envelope(
    p_account_id               TEXT,
    p_scope_key                TEXT,
    p_instance_id              TEXT,
    p_contour                  TEXT,
    p_envelope_id              TEXT,
    p_key_id                   TEXT,
    p_envelope_seq             BIGINT,
    p_payload_sha256           TEXT,
    p_envelope_jcs             TEXT,
    p_ed25519_sig_b64          TEXT,
    p_plane_a_state            TEXT,
    p_paid_through_period      TEXT,
    p_slot_paid_through_jcs    TEXT,
    p_plane_b_updates_until    TEXT,
    p_plane_c_active_slots_json JSONB,
    p_tariffler_policy_epoch   BIGINT,
    p_max_active_orgs          INTEGER,
    p_max_concurrent_seats     INTEGER,
    p_monthly_ai_credits_minor BIGINT,
    p_expires_at_epoch         BIGINT,
    p_grace_until_epoch        BIGINT,
    p_grace_days               INTEGER,
    p_warn_before_days         INTEGER,
    p_clock_anchor_epoch       BIGINT,
    p_clock_hwm_epoch          BIGINT,
    p_period_ym                TEXT
)
RETURNS TABLE(outcome TEXT, stored_seq BIGINT, stored_sha256 TEXT, plane_a_state TEXT)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_existing_seq   BIGINT;
    v_existing_sha   TEXT;
    v_existing_state TEXT;
    v_existing_epoch BIGINT := 0;
    v_acct_epoch     BIGINT := 0;
    v_stored_epoch   BIGINT := 0;
    v_exp_ts         TIMESTAMPTZ := CASE WHEN p_expires_at_epoch IS NULL THEN NULL ELSE to_timestamp(p_expires_at_epoch) END;
    v_grace_ts       TIMESTAMPTZ := CASE WHEN p_grace_until_epoch IS NULL THEN NULL ELSE to_timestamp(p_grace_until_epoch) END;
    v_pod_id         TEXT;
BEGIN
    SELECT s.last_accepted_envelope_seq, s.payload_sha256, s.plane_a_state, s.tariffler_policy_epoch
    INTO v_existing_seq, v_existing_sha, v_existing_state, v_existing_epoch
    FROM aifina_cp.cp_entitlement_instance_seq s
    WHERE s.scope_key = p_scope_key
    FOR UPDATE;

    IF FOUND THEN
        IF p_envelope_seq < v_existing_seq THEN
            RETURN QUERY SELECT 'STALE_ENVELOPE_SEQ'::TEXT, v_existing_seq, v_existing_sha, v_existing_state;
            RETURN;
        ELSIF p_envelope_seq = v_existing_seq THEN
            IF v_existing_sha = p_payload_sha256 THEN
                RETURN QUERY SELECT 'IDEMPOTENT_NOOP'::TEXT, v_existing_seq, v_existing_sha, v_existing_state;
                RETURN;
            ELSE
                UPDATE aifina_cp.cp_entitlement_instance_seq
                SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE',
                    tamper_reason = 'CONFLICTING_PAYLOAD_SAME_SEQ',
                    updated_at = now()
                WHERE scope_key = p_scope_key;

                UPDATE aifina_cp.cp_account_entitlement
                SET plane_a_state = 'ENVELOPE_CONFLICT_QUARANTINE',
                    tamper_reason = 'CONFLICTING_PAYLOAD_SAME_SEQ',
                    updated_at = now()
                WHERE tenant_account_id = p_account_id;

                RETURN QUERY SELECT 'ENVELOPE_CONFLICT_QUARANTINE'::TEXT, v_existing_seq, v_existing_sha, 'ENVELOPE_CONFLICT_QUARANTINE'::TEXT;
                RETURN;
            END IF;
        END IF;
    END IF;

    SELECT e.tariffler_policy_epoch
    INTO v_acct_epoch
    FROM aifina_cp.cp_account_entitlement e
    WHERE e.tenant_account_id = p_account_id
    FOR UPDATE;

    v_stored_epoch := GREATEST(COALESCE(v_existing_epoch, 0), COALESCE(v_acct_epoch, 0));
    IF p_tariffler_policy_epoch < v_stored_epoch THEN
        RETURN QUERY SELECT 'STALE_POLICY_EPOCH'::TEXT, v_stored_epoch, COALESCE(v_existing_sha, ''::TEXT), COALESCE(v_existing_state, 'VALID'::TEXT);
        RETURN;
    END IF;

    INSERT INTO aifina_cp.cp_entitlement_instance_seq (
        scope_key, tenant_account_id, instance_id, last_accepted_envelope_seq,
        tariffler_policy_epoch, payload_sha256, plane_a_state, tamper_reason, updated_at
    ) VALUES (
        p_scope_key, p_account_id, p_instance_id, p_envelope_seq,
        p_tariffler_policy_epoch, p_payload_sha256, p_plane_a_state, NULL, now()
    )
    ON CONFLICT (scope_key) DO UPDATE SET
        last_accepted_envelope_seq = EXCLUDED.last_accepted_envelope_seq,
        tariffler_policy_epoch = EXCLUDED.tariffler_policy_epoch,
        payload_sha256 = EXCLUDED.payload_sha256,
        plane_a_state = EXCLUDED.plane_a_state,
        tamper_reason = NULL,
        updated_at = now();

    INSERT INTO aifina_cp.cp_account_entitlement (
        tenant_account_id, last_accepted_envelope_seq, payload_sha256, envelope_jcs,
        ed25519_signature_hex, plane_a_state, paid_through_period, slot_paid_through_jcs,
        plane_b_updates_until, plane_c_active_slots_json, tariffler_policy_epoch,
        max_active_orgs, max_concurrent_seats, monthly_ai_credits_minor, grace_until,
        verified_at, envelope_id, key_id, instance_id, contour, expires_at,
        grace_days, warn_before_days, monotonic_clock_anchor_epoch, clock_hwm_epoch,
        tamper_reason, updated_at
    ) VALUES (
        p_account_id, p_envelope_seq, p_payload_sha256, p_envelope_jcs,
        p_ed25519_sig_b64, p_plane_a_state, p_paid_through_period, p_slot_paid_through_jcs,
        p_plane_b_updates_until, p_plane_c_active_slots_json, p_tariffler_policy_epoch,
        p_max_active_orgs, p_max_concurrent_seats, p_monthly_ai_credits_minor, v_grace_ts,
        now(), p_envelope_id, p_key_id, p_instance_id, p_contour, v_exp_ts,
        p_grace_days, p_warn_before_days, p_clock_anchor_epoch, p_clock_hwm_epoch,
        NULL, now()
    )
    ON CONFLICT (tenant_account_id) DO UPDATE SET
        last_accepted_envelope_seq = GREATEST(aifina_cp.cp_account_entitlement.last_accepted_envelope_seq, EXCLUDED.last_accepted_envelope_seq),
        payload_sha256 = EXCLUDED.payload_sha256,
        envelope_jcs = EXCLUDED.envelope_jcs,
        ed25519_signature_hex = EXCLUDED.ed25519_signature_hex,
        plane_a_state = EXCLUDED.plane_a_state,
        paid_through_period = EXCLUDED.paid_through_period,
        slot_paid_through_jcs = EXCLUDED.slot_paid_through_jcs,
        plane_b_updates_until = EXCLUDED.plane_b_updates_until,
        plane_c_active_slots_json = EXCLUDED.plane_c_active_slots_json,
        tariffler_policy_epoch = EXCLUDED.tariffler_policy_epoch,
        max_active_orgs = EXCLUDED.max_active_orgs,
        max_concurrent_seats = EXCLUDED.max_concurrent_seats,
        monthly_ai_credits_minor = EXCLUDED.monthly_ai_credits_minor,
        grace_until = EXCLUDED.grace_until,
        verified_at = now(),
        envelope_id = EXCLUDED.envelope_id,
        key_id = EXCLUDED.key_id,
        instance_id = EXCLUDED.instance_id,
        contour = EXCLUDED.contour,
        expires_at = EXCLUDED.expires_at,
        grace_days = EXCLUDED.grace_days,
        warn_before_days = EXCLUDED.warn_before_days,
        monotonic_clock_anchor_epoch = GREATEST(aifina_cp.cp_account_entitlement.monotonic_clock_anchor_epoch, EXCLUDED.monotonic_clock_anchor_epoch),
        clock_hwm_epoch = GREATEST(aifina_cp.cp_account_entitlement.clock_hwm_epoch, EXCLUDED.clock_hwm_epoch),
        tamper_reason = NULL,
        updated_at = now();

    INSERT INTO aifina_cp.cp_account_ai_credit_budget (
        tenant_account_id, period_ym, configured_limit_minor, limit_minor, reserved_minor, spent_minor, updated_at
    ) VALUES (
        p_account_id, p_period_ym, p_monthly_ai_credits_minor, p_monthly_ai_credits_minor, 0, 0, now()
    )
    ON CONFLICT (tenant_account_id, period_ym) DO UPDATE SET
        configured_limit_minor = EXCLUDED.configured_limit_minor,
        limit_minor = GREATEST(
            EXCLUDED.configured_limit_minor,
            aifina_cp.cp_account_ai_credit_budget.reserved_minor + aifina_cp.cp_account_ai_credit_budget.spent_minor
        ),
        updated_at = now();

    FOR v_pod_id IN
        SELECT DISTINCT p.pod_id
        FROM aifina_cp.cp_tenant_placement p
        WHERE p.tenant_account_id = p_account_id
    LOOP
        INSERT INTO aifina_cp.cp_entitlement_outbox (
            tenant_account_id, scope_key, envelope_seq, payload_sha256,
            envelope_jcs, plane_a_state, target_pod_id
        ) VALUES (
            p_account_id, p_scope_key, p_envelope_seq, p_payload_sha256,
            p_envelope_jcs, p_plane_a_state, v_pod_id
        )
        ON CONFLICT (scope_key, envelope_seq, payload_sha256, target_pod_id) DO NOTHING;
    END LOOP;

    RETURN QUERY SELECT 'ACCEPTED_ADVANCE'::TEXT, p_envelope_seq, p_payload_sha256, p_plane_a_state;
END;
$$;
ALTER FUNCTION aifina_cp.cp_apply_entitlement_envelope(
    TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, JSONB,
    BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, TEXT
) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_apply_entitlement_envelope(
    TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, JSONB,
    BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, TEXT
) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_apply_entitlement_envelope(
    TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, JSONB,
    BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, TEXT
) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_record_entitlement_tamper(
    p_account_id      TEXT,
    p_scope_key       TEXT,
    p_clock_hwm_epoch BIGINT,
    p_reason          TEXT
)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    UPDATE aifina_cp.cp_entitlement_instance_seq
    SET plane_a_state = 'TAMPER_FAIL_CLOSED',
        tamper_reason = p_reason,
        updated_at = now()
    WHERE scope_key = p_scope_key;

    UPDATE aifina_cp.cp_account_entitlement
    SET plane_a_state = 'TAMPER_FAIL_CLOSED',
        clock_hwm_epoch = GREATEST(clock_hwm_epoch, p_clock_hwm_epoch),
        tamper_reason = p_reason,
        updated_at = now()
    WHERE tenant_account_id = p_account_id;
END;
$$;
ALTER FUNCTION aifina_cp.cp_record_entitlement_tamper(TEXT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_record_entitlement_tamper(TEXT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_record_entitlement_tamper(TEXT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(p_outbox_id BIGINT)
RETURNS VOID
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
BEGIN
    UPDATE aifina_cp.cp_entitlement_outbox
    SET status = 'DELIVERED',
        attempts = attempts + 1,
        delivered_at = now()
    WHERE outbox_id = p_outbox_id;
END;
$$;
ALTER FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(BIGINT) TO aifina_cp_runtime;

