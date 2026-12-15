-- =============================================================================
-- AiFina 2.0 — Control Plane Licensing, P0-02 CAS Fix, xid8 Outbox,
-- 21-Table Ownership/GRANT Matrix, org_placement & Distributed Auth Epochs
-- Schema: aifina_cp (additive migration 0004)
-- =============================================================================

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'cp_entitlement_applier') THEN
        CREATE ROLE cp_entitlement_applier
            LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
    END IF;
END
$$;
GRANT USAGE ON SCHEMA aifina_cp TO cp_entitlement_applier;

ALTER TABLE aifina_cp.cp_account_entitlement
    ADD COLUMN IF NOT EXISTS envelope_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS key_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS instance_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS contour TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS grace_days INTEGER NOT NULL DEFAULT 14 CHECK (grace_days BETWEEN 14 AND 30),
    ADD COLUMN IF NOT EXISTS warn_before_days INTEGER NOT NULL DEFAULT 14 CHECK (warn_before_days BETWEEN 7 AND 30),
    ADD COLUMN IF NOT EXISTS monotonic_clock_anchor_epoch BIGINT NOT NULL DEFAULT 0 CHECK (monotonic_clock_anchor_epoch >= 0),
    ADD COLUMN IF NOT EXISTS clock_hwm_epoch BIGINT NOT NULL DEFAULT 0 CHECK (clock_hwm_epoch >= 0),
    ADD COLUMN IF NOT EXISTS account_policy_epoch BIGINT NOT NULL DEFAULT 0 CHECK (account_policy_epoch >= 0),
    ADD COLUMN IF NOT EXISTS tamper_reason TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ NOT NULL DEFAULT now();

CREATE TABLE IF NOT EXISTS aifina_cp.cp_entitlement_instance_seq (
    scope_key                  TEXT COLLATE "C" PRIMARY KEY,
    tenant_account_id          TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    instance_id                TEXT COLLATE "C",
    last_accepted_envelope_seq BIGINT NOT NULL DEFAULT 0 CHECK (last_accepted_envelope_seq >= 0),
    instance_envelope_seq      BIGINT NOT NULL DEFAULT 0 CHECK (instance_envelope_seq >= 0),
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
    ADD COLUMN IF NOT EXISTS ticks_per_token BIGINT CHECK(ticks_per_token>=0),
    ADD COLUMN IF NOT EXISTS tariffler_policy_epoch BIGINT NOT NULL DEFAULT 0 CHECK (tariffler_policy_epoch >= 0),
    ADD COLUMN IF NOT EXISTS instance_envelope_seq BIGINT NOT NULL DEFAULT 0 CHECK (instance_envelope_seq >= 0);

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

CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_instance_seq_monotonic()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.instance_envelope_seq < OLD.instance_envelope_seq THEN
        RAISE EXCEPTION 'ERR_CP_ENTITLEMENT_ROLLBACK: instance_envelope_seq cannot decrease'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_instance_seq_monotonic() OWNER TO aifina_cp_owner;

CREATE UNIQUE INDEX IF NOT EXISTS uq_cp_entitlement_instance_seq_scope
    ON aifina_cp.cp_entitlement_instance_seq (tenant_account_id, COALESCE(instance_id, '__NULL__'));

DROP TRIGGER IF EXISTS trg_cp_entitlement_instance_seq_monotonic ON aifina_cp.cp_entitlement_instance_seq;
CREATE TRIGGER trg_cp_entitlement_instance_seq_monotonic
    BEFORE UPDATE ON aifina_cp.cp_entitlement_instance_seq
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_entitlement_monotonic();

DROP TRIGGER IF EXISTS trg_cp_instance_envelope_seq_monotonic ON aifina_cp.cp_entitlement_instance_seq;
CREATE TRIGGER trg_cp_instance_envelope_seq_monotonic
    BEFORE UPDATE ON aifina_cp.cp_entitlement_instance_seq
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_instance_seq_monotonic();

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
    commit_xid         xid8 NOT NULL DEFAULT pg_current_xact_id(),
    status             TEXT COLLATE "C" NOT NULL DEFAULT 'PENDING'
        CHECK (status IN ('PENDING', 'DELIVERED')),
    attempts           INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    delivered_at       TIMESTAMPTZ,
    UNIQUE (scope_key, envelope_seq, payload_sha256, target_pod_id)
);

ALTER TABLE aifina_cp.cp_entitlement_outbox
    ADD COLUMN IF NOT EXISTS commit_xid xid8 NOT NULL DEFAULT pg_current_xact_id();

CREATE INDEX IF NOT EXISTS ix_cp_entitlement_outbox_pending
    ON aifina_cp.cp_entitlement_outbox (target_pod_id, status, outbox_id)
    WHERE status = 'PENDING';

CREATE INDEX IF NOT EXISTS ix_cp_entitlement_outbox_xid8
    ON aifina_cp.cp_entitlement_outbox (target_pod_id, commit_xid, outbox_id);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_account_ai_credit_budget (
    tenant_account_id      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    period_ym              TEXT COLLATE "C" NOT NULL CHECK (period_ym ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    configured_limit_minor BIGINT NOT NULL CHECK (configured_limit_minor >= 0),
    limit_minor            BIGINT NOT NULL CHECK (limit_minor >= 0),
    reserved_minor         BIGINT NOT NULL DEFAULT 0 CHECK (reserved_minor >= 0),
    spent_minor            BIGINT NOT NULL DEFAULT 0 CHECK (spent_minor >= 0),
    updated_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_account_id, period_ym),
    CHECK (reserved_minor + spent_minor <= limit_minor)
);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_account_ai_credit_reservation (
    id TEXT NOT NULL,
    tenant_account_id   TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    period_ym           TEXT COLLATE "C" NOT NULL CHECK (period_ym ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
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
    state               TEXT COLLATE "C" NOT NULL,
    lease_expires_at    TIMESTAMPTZ NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    settled_at          TIMESTAMPTZ,
    PRIMARY KEY (id),
    UNIQUE (tenant_account_id, period_ym, plan_id, step_id)
);
ALTER TABLE aifina_cp.cp_account_ai_credit_budget
    ADD COLUMN IF NOT EXISTS wallet_id TEXT GENERATED ALWAYS AS (tenant_account_id || period_ym) STORED,
    ADD COLUMN IF NOT EXISTS cap_minor BIGINT GENERATED ALWAYS AS (limit_minor) STORED,
    ADD COLUMN IF NOT EXISTS carry_ticks BIGINT NOT NULL DEFAULT 0 CHECK (carry_ticks BETWEEN 0 AND 2999999),
    ADD COLUMN IF NOT EXISTS debt_minor BIGINT NOT NULL DEFAULT 0 CHECK (debt_minor >= 0);
ALTER TABLE aifina_cp.cp_account_ai_credit_budget DROP CONSTRAINT IF EXISTS ai_budget_cap,
    ADD CONSTRAINT ai_budget_cap CHECK (spent_minor + reserved_minor <= cap_minor);
ALTER TABLE aifina_cp.cp_account_ai_credit_reservation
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
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid='aifina_cp.cp_account_ai_credit_reservation'::regclass AND conname='ai_lease_state') THEN
        ALTER TABLE aifina_cp.cp_account_ai_credit_reservation DROP CONSTRAINT IF EXISTS cp_account_ai_credit_reservation_state_check;
        ALTER TABLE aifina_cp.cp_account_ai_credit_reservation ADD COLUMN IF NOT EXISTS id TEXT;
        UPDATE aifina_cp.cp_account_ai_credit_reservation SET id='ail_0'||left(replace(uuidv7()::text,'-',''),25) WHERE id IS NULL;
        ALTER TABLE aifina_cp.cp_account_ai_credit_reservation DROP CONSTRAINT cp_account_ai_credit_reservation_pkey, ADD PRIMARY KEY(id);
        UPDATE aifina_cp.cp_account_ai_credit_reservation SET state=CASE state WHEN 'RESERVED' THEN 'HELD' ELSE 'EXPIRED' END
            WHERE state IN ('RESERVED','EXPIRE_RELEASED');
        UPDATE aifina_cp.cp_account_ai_credit_reservation x SET usage_minor=settled_minor,usage_ticks=0,
            receipt_reserved=b.reserved_minor,receipt_spent=b.spent_minor,receipt_limit=least(b.limit_minor,b.configured_limit_minor)
            FROM aifina_cp.cp_account_ai_credit_budget b WHERE x.tenant_account_id=b.tenant_account_id AND x.period_ym=b.period_ym AND x.state='SETTLED';
        ALTER TABLE aifina_cp.cp_account_ai_credit_reservation ADD CONSTRAINT ai_lease_id CHECK (id ~ '^ail_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
            ADD CONSTRAINT ai_lease_state CHECK (state IN ('HELD','EXPIRED','DISPATCHING','SETTLED','PARTIALLY_SETTLED','PENDING_RECONCILIATION','RELEASED'));
    END IF;
END $upgrade$;
CREATE UNIQUE INDEX IF NOT EXISTS cp_account_ai_credit_reservation_key ON aifina_cp.cp_account_ai_credit_reservation (tenant_account_id,operation_key_uuid) WHERE tariff <> 'legacy';
CREATE OR REPLACE FUNCTION aifina_cp.immutable_credit_terms() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF (NEW.period_ym,NEW.tariff,NEW.ticks_per_token,NEW.currency,NEW.rounding_mode,NEW.operation_key_uuid,NEW.org_id,NEW.id)
        IS DISTINCT FROM (OLD.period_ym,OLD.tariff,OLD.ticks_per_token,OLD.currency,OLD.rounding_mode,OLD.operation_key_uuid,OLD.org_id,OLD.id)
    THEN RAISE EXCEPTION 'immutable credit terms' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER immutable_credit_terms BEFORE UPDATE ON aifina_cp.cp_account_ai_credit_reservation
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.immutable_credit_terms();

CREATE TABLE IF NOT EXISTS aifina_cp.org_placement (
    org_id            TEXT COLLATE "C" PRIMARY KEY
        CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_account_id TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE RESTRICT,
    instance_id       TEXT COLLATE "C",
    pod_id            TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_pod_catalog (pod_id) ON DELETE RESTRICT,
    db_name           TEXT COLLATE "C" NOT NULL,
    placement_epoch   BIGINT NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    freeze_state      TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (freeze_state IN ('ACTIVE', 'MIGRATING_FENCED', 'EVACUATED', 'ARCHIVED')),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS aifina_cp.auth_policy_epochs (
    scope_kind TEXT COLLATE "C" NOT NULL CHECK (scope_kind IN ('policy', 'staff')),
    scope_id   TEXT COLLATE "C" NOT NULL,
    generation BIGINT NOT NULL DEFAULT 1 CHECK (generation >= 1),
    counter    BIGINT NOT NULL DEFAULT 1 CHECK (counter >= 1),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (scope_kind, scope_id)
);

CREATE TABLE IF NOT EXISTS aifina_cp.auth_jti_seen (
    jti                  TEXT COLLATE "C" PRIMARY KEY,
    sibling_policy_epoch TEXT COLLATE "C" NOT NULL,
    correlation_id       TEXT COLLATE "C" NOT NULL,
    expires_at_utc_ms    BIGINT NOT NULL
);

CREATE OR REPLACE VIEW aifina_cp.cp_entitlement_cache AS
SELECT p.org_id, e.*
FROM aifina_cp.cp_tenant_placement p
JOIN aifina_cp.cp_account_entitlement e ON e.tenant_account_id = p.tenant_account_id;

ALTER TABLE aifina_cp.cp_entitlement_instance_seq      OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_entitlement_outbox            OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_account_ai_credit_budget      OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_account_ai_credit_reservation OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.org_placement                    OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.auth_policy_epochs               OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.auth_jti_seen                    OWNER TO aifina_cp_owner;
ALTER VIEW  aifina_cp.cp_entitlement_cache             OWNER TO aifina_cp_owner;

REVOKE ALL ON
    aifina_cp.cp_entitlement_instance_seq, aifina_cp.cp_entitlement_outbox,
    aifina_cp.cp_account_ai_credit_budget, aifina_cp.cp_account_ai_credit_reservation,
    aifina_cp.org_placement, aifina_cp.auth_policy_epochs, aifina_cp.cp_entitlement_cache
FROM PUBLIC, aifina_cp_runtime, cp_entitlement_applier;

GRANT SELECT ON
    aifina_cp.cp_entitlement_instance_seq, aifina_cp.cp_entitlement_outbox,
    aifina_cp.cp_account_ai_credit_budget, aifina_cp.cp_account_ai_credit_reservation,
    aifina_cp.org_placement, aifina_cp.auth_policy_epochs, aifina_cp.cp_entitlement_cache
TO aifina_cp_runtime;

GRANT SELECT ON
    aifina_cp.cp_tenant_account, aifina_cp.cp_tenant_placement,
    aifina_cp.cp_account_entitlement, aifina_cp.cp_entitlement_instance_seq,
    aifina_cp.cp_entitlement_outbox
TO cp_entitlement_applier;

-- SECURITY DEFINER: P0-02 hardened monotonic .axlic applier (parent FOR UPDATE + split epochs)
CREATE OR REPLACE FUNCTION aifina_cp.fn_guard_cp_account_entitlement_monotonic()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.account_policy_epoch < OLD.account_policy_epoch THEN
        RAISE EXCEPTION 'ERR_CP_ENTITLEMENT_ROLLBACK: account_policy_epoch cannot decrease'
            USING ERRCODE = '55000';
    END IF;
    IF (NEW.account_policy_epoch = OLD.account_policy_epoch
        OR NEW.instance_id IS NOT DISTINCT FROM OLD.instance_id)
       AND NEW.last_accepted_envelope_seq < OLD.last_accepted_envelope_seq THEN
        RAISE EXCEPTION 'ERR_CP_ENTITLEMENT_ROLLBACK: last_accepted_envelope_seq cannot decrease'
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION aifina_cp.fn_guard_cp_account_entitlement_monotonic() OWNER TO aifina_cp_owner;
DROP TRIGGER IF EXISTS trg_cp_entitlement_monotonic ON aifina_cp.cp_account_entitlement;
CREATE TRIGGER trg_cp_entitlement_monotonic
    BEFORE UPDATE ON aifina_cp.cp_account_entitlement
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_account_entitlement_monotonic();

CREATE OR REPLACE FUNCTION aifina_cp.cp_apply_entitlement_envelope(
    p_account_id                TEXT,
    p_scope_key                 TEXT,
    p_instance_id               TEXT,
    p_contour                   TEXT,
    p_envelope_id               TEXT,
    p_key_id                    TEXT,
    p_envelope_seq              BIGINT,
    p_payload_sha256            TEXT,
    p_envelope_jcs              TEXT,
    p_ed25519_sig_b64           TEXT,
    p_plane_a_state             TEXT,
    p_paid_through_period       TEXT,
    p_slot_paid_through_jcs     TEXT,
    p_plane_b_updates_until     TEXT,
    p_plane_c_active_slots_json JSONB,
    p_tariffler_policy_epoch    BIGINT,
    p_max_active_orgs           INTEGER,
    p_max_concurrent_seats      INTEGER,
    p_monthly_ai_credits_minor  BIGINT,
    p_expires_at_epoch          BIGINT,
    p_grace_until_epoch         BIGINT,
    p_grace_days                INTEGER,
    p_warn_before_days          INTEGER,
    p_clock_anchor_epoch        BIGINT,
    p_clock_hwm_epoch           BIGINT,
    p_period_ym                 TEXT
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
    v_acct_seq       BIGINT;
    v_stored_epoch   BIGINT := 0;
    v_exp_ts         TIMESTAMPTZ := CASE WHEN p_expires_at_epoch IS NULL THEN NULL ELSE to_timestamp(p_expires_at_epoch) END;
    v_grace_ts       TIMESTAMPTZ := CASE WHEN p_grace_until_epoch IS NULL THEN NULL ELSE to_timestamp(p_grace_until_epoch) END;
    v_pod_id         TEXT;
BEGIN
    -- P0-02: Serialize first-insert and concurrent updates on the parent tenant account row (FOR UPDATE).
    PERFORM 1 FROM aifina_cp.cp_tenant_account WHERE id = p_account_id FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_ACCOUNT_NOT_FOUND: tenant account % not found', p_account_id
            USING ERRCODE = 'P0002';
    END IF;

    SELECT GREATEST(s.last_accepted_envelope_seq, s.instance_envelope_seq),
           s.payload_sha256, s.plane_a_state, s.tariffler_policy_epoch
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

    SELECT GREATEST(e.tariffler_policy_epoch, e.account_policy_epoch), e.last_accepted_envelope_seq
    INTO v_acct_epoch, v_acct_seq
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
        instance_envelope_seq, tariffler_policy_epoch, payload_sha256,
        plane_a_state, tamper_reason, updated_at
    ) VALUES (
        p_scope_key, p_account_id, p_instance_id, p_envelope_seq,
        p_envelope_seq, p_tariffler_policy_epoch, p_payload_sha256,
        p_plane_a_state, NULL, now()
    )
    ON CONFLICT (scope_key) DO UPDATE SET
        last_accepted_envelope_seq = EXCLUDED.last_accepted_envelope_seq,
        instance_envelope_seq = EXCLUDED.instance_envelope_seq,
        tariffler_policy_epoch = EXCLUDED.tariffler_policy_epoch,
        payload_sha256 = EXCLUDED.payload_sha256,
        plane_a_state = EXCLUDED.plane_a_state,
        tamper_reason = NULL,
        updated_at = now();

    IF v_acct_seq IS NULL
       OR p_tariffler_policy_epoch > v_acct_epoch
       OR (p_tariffler_policy_epoch = v_acct_epoch AND p_envelope_seq >= v_acct_seq) THEN
        INSERT INTO aifina_cp.cp_account_entitlement (
            tenant_account_id, last_accepted_envelope_seq, payload_sha256, envelope_jcs,
            ed25519_signature_hex, plane_a_state, paid_through_period, slot_paid_through_jcs,
            plane_b_updates_until, plane_c_active_slots_json, tariffler_policy_epoch,
            account_policy_epoch, max_active_orgs, max_concurrent_seats, monthly_ai_credits_minor,
            grace_until, verified_at, envelope_id, key_id, instance_id, contour, expires_at,
            grace_days, warn_before_days, monotonic_clock_anchor_epoch, clock_hwm_epoch,
            tamper_reason, updated_at
        ) VALUES (
            p_account_id, p_envelope_seq, p_payload_sha256, p_envelope_jcs,
            p_ed25519_sig_b64, p_plane_a_state, p_paid_through_period, p_slot_paid_through_jcs,
            p_plane_b_updates_until, p_plane_c_active_slots_json, p_tariffler_policy_epoch,
            p_tariffler_policy_epoch, p_max_active_orgs, p_max_concurrent_seats, p_monthly_ai_credits_minor,
            v_grace_ts, now(), p_envelope_id, p_key_id, p_instance_id, p_contour, v_exp_ts,
            p_grace_days, p_warn_before_days, p_clock_anchor_epoch, p_clock_hwm_epoch,
            NULL, now()
        )
        ON CONFLICT (tenant_account_id) DO UPDATE SET
            last_accepted_envelope_seq = EXCLUDED.last_accepted_envelope_seq,
            payload_sha256 = EXCLUDED.payload_sha256,
            envelope_jcs = EXCLUDED.envelope_jcs,
            ed25519_signature_hex = EXCLUDED.ed25519_signature_hex,
            plane_a_state = EXCLUDED.plane_a_state,
            paid_through_period = EXCLUDED.paid_through_period,
            slot_paid_through_jcs = EXCLUDED.slot_paid_through_jcs,
            plane_b_updates_until = EXCLUDED.plane_b_updates_until,
            plane_c_active_slots_json = EXCLUDED.plane_c_active_slots_json,
            tariffler_policy_epoch = EXCLUDED.tariffler_policy_epoch,
            account_policy_epoch = EXCLUDED.account_policy_epoch,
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
    ELSE
        UPDATE aifina_cp.cp_account_entitlement
        SET monotonic_clock_anchor_epoch = GREATEST(monotonic_clock_anchor_epoch, p_clock_anchor_epoch),
            clock_hwm_epoch = GREATEST(clock_hwm_epoch, p_clock_hwm_epoch),
            updated_at = now()
        WHERE tenant_account_id = p_account_id;
    END IF;

    FOR v_pod_id IN
        SELECT DISTINCT p.pod_id FROM aifina_cp.cp_tenant_placement p WHERE p.tenant_account_id = p_account_id
    LOOP
        INSERT INTO aifina_cp.cp_entitlement_outbox (
            tenant_account_id, scope_key, envelope_seq, payload_sha256,
            envelope_jcs, plane_a_state, target_pod_id, commit_xid
        ) VALUES (
            p_account_id, p_scope_key, p_envelope_seq, p_payload_sha256,
            p_envelope_jcs, p_plane_a_state, v_pod_id, pg_current_xact_id()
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
) FROM PUBLIC, aifina_cp_runtime;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_apply_entitlement_envelope(
    TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, JSONB,
    BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, BIGINT, INTEGER, INTEGER, BIGINT, BIGINT, TEXT
) TO cp_entitlement_applier;

CREATE OR REPLACE FUNCTION aifina_cp.cp_record_entitlement_tamper(
    p_account_id TEXT, p_scope_key TEXT, p_clock_hwm_epoch BIGINT, p_reason TEXT
)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    UPDATE aifina_cp.cp_entitlement_instance_seq
    SET plane_a_state = 'TAMPER_FAIL_CLOSED', tamper_reason = p_reason, updated_at = now()
    WHERE scope_key = p_scope_key;
    UPDATE aifina_cp.cp_account_entitlement
    SET plane_a_state = 'TAMPER_FAIL_CLOSED',
        clock_hwm_epoch = GREATEST(clock_hwm_epoch, p_clock_hwm_epoch),
        tamper_reason = p_reason, updated_at = now()
    WHERE tenant_account_id = p_account_id;
END;
$$;
ALTER FUNCTION aifina_cp.cp_record_entitlement_tamper(TEXT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_record_entitlement_tamper(TEXT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_record_entitlement_tamper(TEXT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(p_outbox_id BIGINT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    UPDATE aifina_cp.cp_entitlement_outbox
    SET status = 'DELIVERED', attempts = attempts + 1, delivered_at = now()
    WHERE outbox_id = p_outbox_id;
END;
$$;
ALTER FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_mark_entitlement_outbox_delivered(BIGINT) TO aifina_cp_runtime;

DROP TRIGGER IF EXISTS trg_org_placement_monotonic ON aifina_cp.org_placement;
CREATE TRIGGER trg_org_placement_monotonic
    BEFORE UPDATE ON aifina_cp.org_placement
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.fn_guard_cp_placement_monotonic();

CREATE OR REPLACE FUNCTION aifina_cp.cp_cas_org_placement(
    p_org_id TEXT, p_tenant_account_id TEXT, p_instance_id TEXT,
    p_pod_id TEXT, p_db_name TEXT, p_expected_epoch BIGINT, p_freeze_state TEXT
)
RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE
    v_next BIGINT;
    v_tp_epoch BIGINT;
    v_tp_pod TEXT;
    v_tp_db TEXT;
    v_tp_state TEXT;
BEGIN
    SELECT placement_epoch, pod_id, db_name, freeze_state
    INTO v_tp_epoch, v_tp_pod, v_tp_db, v_tp_state
    FROM aifina_cp.cp_tenant_placement
    WHERE org_id = p_org_id
    FOR UPDATE;

    IF p_expected_epoch = 0 THEN
        IF v_tp_epoch IS NOT NULL AND (
            v_tp_epoch <> 1 OR v_tp_pod IS DISTINCT FROM p_pod_id
            OR v_tp_db IS DISTINCT FROM p_db_name OR v_tp_state IS DISTINCT FROM p_freeze_state
        ) THEN
            RAISE EXCEPTION 'ERR_CP_ORG_PLACEMENT_CAS: cp_tenant_placement already at epoch % state % for org %',
                v_tp_epoch, v_tp_state, p_org_id USING ERRCODE = '40001';
        END IF;
        INSERT INTO aifina_cp.org_placement (
            org_id, tenant_account_id, instance_id, pod_id, db_name, placement_epoch, freeze_state
        ) VALUES (
            p_org_id, p_tenant_account_id, p_instance_id, p_pod_id, p_db_name, 1, p_freeze_state
        )
        RETURNING placement_epoch INTO v_next;
        RETURN v_next;
    END IF;

    IF v_tp_epoch IS NOT NULL AND v_tp_epoch > p_expected_epoch THEN
        RAISE EXCEPTION 'ERR_CP_ORG_PLACEMENT_CAS: cp_tenant_placement epoch % ahead of expected % for org %',
            v_tp_epoch, p_expected_epoch, p_org_id USING ERRCODE = '40001';
    END IF;

    UPDATE aifina_cp.org_placement
    SET instance_id = p_instance_id, pod_id = p_pod_id, db_name = p_db_name,
        placement_epoch = placement_epoch + 1, freeze_state = p_freeze_state, updated_at = now()
    WHERE org_id = p_org_id AND placement_epoch = p_expected_epoch
    RETURNING placement_epoch INTO v_next;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_ORG_PLACEMENT_CAS: stale placement_epoch % for org %',
            p_expected_epoch, p_org_id USING ERRCODE = '40001';
    END IF;
    IF v_tp_epoch IS NOT NULL THEN
        UPDATE aifina_cp.cp_tenant_placement
        SET pod_id = p_pod_id, db_name = p_db_name, placement_epoch = v_next,
            freeze_state = p_freeze_state, updated_at = now()
        WHERE org_id = p_org_id;
    END IF;
    RETURN v_next;
END;
$$;
ALTER FUNCTION aifina_cp.cp_cas_org_placement(TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_cas_org_placement(TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_cas_org_placement(TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_cas_placement(
    p_org_id TEXT, p_expected_epoch BIGINT, p_new_pod_id TEXT,
    p_new_db_name TEXT, p_new_freeze_state TEXT DEFAULT 'ACTIVE'
)
RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE
    v_next_epoch BIGINT;
    v_op_epoch BIGINT;
BEGIN
    PERFORM 1 FROM aifina_cp.cp_tenant_placement WHERE org_id = p_org_id FOR UPDATE;
    SELECT placement_epoch INTO v_op_epoch
    FROM aifina_cp.org_placement WHERE org_id = p_org_id FOR UPDATE;

    IF v_op_epoch IS NOT NULL AND v_op_epoch > p_expected_epoch THEN
        RAISE EXCEPTION 'ERR_CP_CAS_CONFLICT: org_placement epoch % ahead of expected % for org %',
            v_op_epoch, p_expected_epoch, p_org_id USING ERRCODE = '40001';
    END IF;

    UPDATE aifina_cp.cp_tenant_placement
    SET pod_id = p_new_pod_id, db_name = p_new_db_name,
        placement_epoch = p_expected_epoch + 1, freeze_state = p_new_freeze_state, updated_at = now()
    WHERE org_id = p_org_id AND placement_epoch = p_expected_epoch
    RETURNING placement_epoch INTO v_next_epoch;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_CAS_CONFLICT: placement CAS failed for org % at expected epoch %',
            p_org_id, p_expected_epoch USING ERRCODE = '40001';
    END IF;

    IF v_op_epoch IS NOT NULL THEN
        UPDATE aifina_cp.org_placement
        SET pod_id = p_new_pod_id, db_name = p_new_db_name,
            placement_epoch = v_next_epoch, freeze_state = p_new_freeze_state, updated_at = now()
        WHERE org_id = p_org_id;
    END IF;
    RETURN v_next_epoch;
END;
$$;
ALTER FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_cas_placement(TEXT, BIGINT, TEXT, TEXT, TEXT) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_bump_auth_epoch(
    p_scope_kind TEXT, p_scope_id TEXT, p_bump_generation BOOLEAN DEFAULT FALSE
)
RETURNS TABLE(out_generation BIGINT, out_counter BIGINT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE v_gen BIGINT; v_ctr BIGINT;
BEGIN
    INSERT INTO aifina_cp.auth_policy_epochs (scope_kind, scope_id, generation, counter)
    VALUES (
        p_scope_kind, p_scope_id,
        CASE WHEN p_bump_generation THEN 2 ELSE 1 END,
        CASE WHEN p_bump_generation THEN 1 ELSE 2 END
    )
    ON CONFLICT (scope_kind, scope_id) DO UPDATE SET
        generation = CASE WHEN p_bump_generation THEN aifina_cp.auth_policy_epochs.generation + 1 ELSE aifina_cp.auth_policy_epochs.generation END,
        counter    = CASE WHEN p_bump_generation THEN 1 ELSE aifina_cp.auth_policy_epochs.counter + 1 END,
        updated_at = now()
    RETURNING generation, counter INTO v_gen, v_ctr;
    PERFORM pg_notify('aifina_auth_epoch_invalidation', json_build_object('scopeKind', p_scope_kind, 'scopeId', p_scope_id, 'generation', v_gen, 'counter', v_ctr)::text);
    RETURN QUERY SELECT v_gen, v_ctr;
END;
$$;
ALTER FUNCTION aifina_cp.cp_bump_auth_epoch(TEXT, TEXT, BOOLEAN) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_bump_auth_epoch(TEXT, TEXT, BOOLEAN) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_bump_auth_epoch(TEXT, TEXT, BOOLEAN) TO aifina_cp_runtime;

CREATE OR REPLACE FUNCTION aifina_cp.cp_consume_stepup_jti(
    p_jti TEXT, p_scope_digest TEXT, p_correlation_id TEXT,
    p_expires_at_utc_ms BIGINT, p_now_utc_ms BIGINT
)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE v_rows INTEGER;
BEGIN
    INSERT INTO aifina_cp.auth_jti_seen (jti, sibling_policy_epoch, correlation_id, expires_at_utc_ms)
    VALUES (p_jti, p_scope_digest, p_correlation_id, p_expires_at_utc_ms)
    ON CONFLICT (jti) DO UPDATE SET
        sibling_policy_epoch = EXCLUDED.sibling_policy_epoch,
        correlation_id = EXCLUDED.correlation_id,
        expires_at_utc_ms = EXCLUDED.expires_at_utc_ms
    WHERE aifina_cp.auth_jti_seen.expires_at_utc_ms <= p_now_utc_ms;
    GET DIAGNOSTICS v_rows = ROW_COUNT;
    RETURN v_rows = 1;
END;
$$;
ALTER FUNCTION aifina_cp.cp_consume_stepup_jti(TEXT, TEXT, TEXT, BIGINT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_consume_stepup_jti(TEXT, TEXT, TEXT, BIGINT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_consume_stepup_jti(TEXT, TEXT, TEXT, BIGINT, BIGINT) TO aifina_cp_runtime;

-- Enforces the 21-table aifina_cp ownership & least-privilege GRANT matrix across runtime & applier roles.
CREATE OR REPLACE FUNCTION aifina_cp.cp_enforce_21_table_grant_matrix()
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE
    t TEXT;
    all_21 TEXT[] := ARRAY[
        'cp_tenant_account', 'cp_pod_catalog', 'cp_tenant_placement', 'cp_mode_migration_job',
        'cp_partner_firm', 'cp_partner_staff', 'cp_partner_pool_assignment', 'cp_partner_client_grant',
        'cp_partner_client_radar', 'cp_runtime_authority_ledger', 'cp_account_entitlement',
        'cp_entitlement_instance_seq', 'cp_entitlement_outbox', 'cp_account_ai_credit_budget',
        'cp_account_ai_credit_reservation', 'cp_partner_staff_revocation_log', 'cp_org_eio_verification',
        'cp_partner_handover', 'cp_partner_handover_outbox', 'cp_handover_tariffler_snapshot',
        'cp_partner_delegation'
    ];
    applier_ro TEXT[] := ARRAY[
        'cp_tenant_account', 'cp_tenant_placement', 'cp_account_entitlement',
        'cp_entitlement_instance_seq', 'cp_entitlement_outbox'
    ];
BEGIN
    FOREACH t IN ARRAY all_21 LOOP
        IF to_regclass('aifina_cp.' || t) IS NOT NULL THEN
            EXECUTE format('REVOKE ALL ON aifina_cp.%I FROM PUBLIC, cp_entitlement_applier', t);
        END IF;
    END LOOP;
    FOREACH t IN ARRAY applier_ro LOOP
        IF to_regclass('aifina_cp.' || t) IS NOT NULL THEN
            EXECUTE format('GRANT SELECT ON aifina_cp.%I TO cp_entitlement_applier', t);
        END IF;
    END LOOP;
END;
$$;
ALTER FUNCTION aifina_cp.cp_enforce_21_table_grant_matrix() OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_enforce_21_table_grant_matrix() FROM PUBLIC;
