-- P2.7 Control Plane (`aifina_cp`) Partner Conveyor, Sub-Second Revocation, Radar & Handover
-- Additive migration extending `0001_aifina_cp_roles_and_11_tables.sql`.

ALTER TABLE aifina_cp.cp_partner_client_radar
    ADD COLUMN IF NOT EXISTS signal_seq BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS month_close_step INTEGER NOT NULL DEFAULT 0
        CHECK (month_close_step BETWEEN 0 AND 11);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_staff_revocation_log (
    id                   TEXT COLLATE "C" PRIMARY KEY,
    partner_firm_id      TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    staff_id             TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_staff (id) ON DELETE CASCADE,
    staff_identity_id    TEXT COLLATE "C" NOT NULL,
    new_staff_epoch      BIGINT           NOT NULL CHECK (new_staff_epoch >= 1),
    new_assignment_epoch BIGINT           NOT NULL CHECK (new_assignment_epoch >= 1),
    revoked_by           TEXT COLLATE "C" NOT NULL,
    reason               TEXT             NOT NULL DEFAULT 'INSTANT_REVOKE',
    revoked_at           TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS cp_partner_staff_rev_log_firm_idx
    ON aifina_cp.cp_partner_staff_revocation_log (partner_firm_id, revoked_at DESC);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_org_eio_verification (
    org_id          TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE CASCADE,
    identity_id     TEXT COLLATE "C" NOT NULL,
    egrul_verified  BOOLEAN          NOT NULL DEFAULT FALSE,
    verified_at     TIMESTAMPTZ      NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, identity_id)
);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_handover (
    handover_id             TEXT COLLATE "C" PRIMARY KEY,
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE RESTRICT,
    tenant_account_id       TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE RESTRICT,
    partner_firm_id         TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE RESTRICT,
    revoked_grant_id        TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_client_grant (id) ON DELETE RESTRICT,
    old_engagement_epoch    BIGINT           NOT NULL CHECK (old_engagement_epoch >= 1),
    new_engagement_epoch    BIGINT           NOT NULL CHECK (new_engagement_epoch >= 2),
    initiated_by_actor_id   TEXT COLLATE "C" NOT NULL,
    mchd_revoke_task_id     TEXT COLLATE "C" NOT NULL,
    mchd_task_status        TEXT COLLATE "C" NOT NULL DEFAULT 'MCHD_REVOKE_PENDING'
        CHECK (mchd_task_status IN ('MCHD_REVOKE_PENDING', 'MCHD_REVOKED')),
    pod_revoked             BOOLEAN          NOT NULL DEFAULT FALSE,
    kek_rewrapped           BOOLEAN          NOT NULL DEFAULT FALSE,
    direct_axlic_id         TEXT COLLATE "C",
    direct_axlic_jcs        TEXT COLLATE "C",
    idempotency_key         TEXT COLLATE "C" NOT NULL,
    intent                  TEXT COLLATE "C" NOT NULL DEFAULT 'TERMINATE_PARTNER_HANDOVER',
    basis_started_at        TIMESTAMPTZ,
    grace_until_at          TIMESTAMPTZ,
    paid_through_at         TIMESTAMPTZ,
    grace_basis_status      TEXT COLLATE "C" NOT NULL DEFAULT 'GRANTED'
        CHECK (grace_basis_status IN ('GRANTED', 'SUSPENDED_NO_BASIS', 'HOLD_VERIFY_TERM')),
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'INITIATED'
        CHECK (status IN ('INITIATED', 'COMPLETED')),
    created_at              TIMESTAMPTZ      NOT NULL DEFAULT now(),
    completed_at            TIMESTAMPTZ,
    UNIQUE (org_id, idempotency_key)
);

ALTER TABLE aifina_cp.cp_partner_handover
    ADD COLUMN IF NOT EXISTS intent TEXT COLLATE "C" NOT NULL DEFAULT 'TERMINATE_PARTNER_HANDOVER',
    ADD COLUMN IF NOT EXISTS basis_started_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS grace_until_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS paid_through_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS grace_basis_status TEXT COLLATE "C" NOT NULL DEFAULT 'GRANTED';

CREATE INDEX IF NOT EXISTS cp_partner_handover_org_idx
    ON aifina_cp.cp_partner_handover (org_id, created_at DESC);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_handover_outbox (
    handover_id          TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_handover (handover_id) ON DELETE CASCADE,
    new_engagement_epoch BIGINT           NOT NULL CHECK (new_engagement_epoch >= 2),
    step_name            TEXT COLLATE "C" NOT NULL
        CHECK (step_name IN ('POD_REVOKE', 'KEK_REWRAP', 'DIRECT_AXLIC_ISSUE')),
    status               TEXT COLLATE "C" NOT NULL DEFAULT 'PENDING'
        CHECK (status IN ('PENDING', 'COMPLETED')),
    result_jcs           TEXT COLLATE "C" NOT NULL DEFAULT '{}',
    claimed_by_worker_id TEXT COLLATE "C",
    lease_expires_at     TIMESTAMPTZ,
    attempt_count        INTEGER          NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    created_at           TIMESTAMPTZ      NOT NULL DEFAULT now(),
    completed_at         TIMESTAMPTZ,
    PRIMARY KEY (handover_id, new_engagement_epoch, step_name)
);

ALTER TABLE aifina_cp.cp_partner_handover_outbox
    ADD COLUMN IF NOT EXISTS claimed_by_worker_id TEXT COLLATE "C",
    ADD COLUMN IF NOT EXISTS lease_expires_at TIMESTAMPTZ,
    ADD COLUMN IF NOT EXISTS attempt_count INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS aifina_cp.cp_handover_tariffler_snapshot (
    tenant_account_id   TEXT COLLATE "C" PRIMARY KEY
        REFERENCES aifina_cp.cp_tenant_account (id) ON DELETE CASCADE,
    snapshot_jcs        TEXT COLLATE "C" NOT NULL,
    updated_at          TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_delegation (
    id                         TEXT COLLATE "C" PRIMARY KEY,
    partner_firm_id            TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    org_id                     TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_tenant_placement (org_id) ON DELETE CASCADE,
    from_identity_id           TEXT COLLATE "C" NOT NULL,
    to_identity_id             TEXT COLLATE "C" NOT NULL,
    delegator_staff_epoch      BIGINT           NOT NULL CHECK (delegator_staff_epoch >= 1),
    delegator_assignment_epoch BIGINT           NOT NULL CHECK (delegator_assignment_epoch >= 1),
    delegator_engagement_epoch BIGINT           NOT NULL CHECK (delegator_engagement_epoch >= 1),
    expires_at                 TIMESTAMPTZ      NOT NULL,
    revoked_at                 TIMESTAMPTZ,
    created_at                 TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS cp_partner_delegation_to_idx
    ON aifina_cp.cp_partner_delegation (org_id, to_identity_id);

ALTER TABLE aifina_cp.cp_partner_staff_revocation_log OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_org_eio_verification         OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_handover             OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_handover_outbox      OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_handover_tariffler_snapshot  OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_delegation           OWNER TO aifina_cp_owner;

REVOKE ALL ON aifina_cp.cp_partner_staff_revocation_log FROM PUBLIC;
REVOKE ALL ON aifina_cp.cp_org_eio_verification         FROM PUBLIC;
REVOKE ALL ON aifina_cp.cp_partner_handover             FROM PUBLIC;
REVOKE ALL ON aifina_cp.cp_partner_handover_outbox      FROM PUBLIC;
REVOKE ALL ON aifina_cp.cp_handover_tariffler_snapshot  FROM PUBLIC;
REVOKE ALL ON aifina_cp.cp_partner_delegation           FROM PUBLIC;

GRANT SELECT, INSERT ON aifina_cp.cp_partner_staff_revocation_log TO aifina_cp_runtime;
GRANT SELECT ON aifina_cp.cp_org_eio_verification TO aifina_cp_runtime;
GRANT SELECT, INSERT, UPDATE ON aifina_cp.cp_partner_handover TO aifina_cp_runtime;
GRANT SELECT, INSERT, UPDATE ON aifina_cp.cp_partner_handover_outbox TO aifina_cp_runtime;
GRANT SELECT, INSERT, UPDATE ON aifina_cp.cp_handover_tariffler_snapshot TO aifina_cp_runtime;
GRANT SELECT, INSERT, UPDATE ON aifina_cp.cp_partner_delegation TO aifina_cp_runtime;
GRANT SELECT, INSERT, UPDATE ON aifina_cp.cp_partner_client_radar TO aifina_cp_runtime;
GRANT UPDATE (dtcg_brand_tokens_jcs, updated_at) ON aifina_cp.cp_partner_firm TO aifina_cp_runtime;

-- Emit post-commit NOTIFY on firm-wide staff_epoch CAS bump as well.
CREATE OR REPLACE FUNCTION aifina_cp.cp_bump_partner_staff_epoch(
    p_partner_firm_id TEXT,
    p_expected_epoch  BIGINT
)
RETURNS BIGINT
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_next_epoch BIGINT;
BEGIN
    UPDATE aifina_cp.cp_partner_firm
    SET staff_epoch = p_expected_epoch + 1,
        updated_at  = now()
    WHERE id = p_partner_firm_id
      AND staff_epoch = p_expected_epoch
    RETURNING staff_epoch INTO v_next_epoch;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_CAS_CONFLICT: staff_epoch CAS failed for firm % at expected epoch %',
            p_partner_firm_id, p_expected_epoch USING ERRCODE = '40001';
    END IF;

    PERFORM pg_notify(
        'aifina_partner_invalidation',
        json_build_object(
            'kind', 'firm_epoch',
            'partnerFirmId', p_partner_firm_id,
            'newStaffEpoch', v_next_epoch
        )::text
    );
    RETURN v_next_epoch;
END;
$$;
ALTER FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_bump_partner_staff_epoch(TEXT, BIGINT) TO aifina_cp_runtime;

-- Atomically revokes partner staff in a single CP transaction:
-- verifies firm owner authority, locks firm -> staff -> pool_assignment in canonical order,
-- updates cp_partner_firm.staff_epoch + cp_partner_staff.status/assignment_epoch + pool assignments,
-- inserts cp_partner_staff_revocation_log, and emits post-commit pg_notify across all replicas.
CREATE OR REPLACE FUNCTION aifina_cp.cp_revoke_partner_staff_instant(
    p_partner_firm_id TEXT,
    p_staff_id        TEXT,
    p_revocation_id   TEXT,
    p_revoked_by      TEXT,
    p_reason          TEXT
)
RETURNS TABLE (
    out_new_staff_epoch      BIGINT,
    out_new_assignment_epoch BIGINT,
    out_staff_identity_id    TEXT
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_firm_owner           TEXT;
    v_firm_status          TEXT;
    v_new_staff_epoch      BIGINT;
    v_new_assignment_epoch BIGINT;
    v_identity_id          TEXT;
BEGIN
    SELECT owner_identity_id, status
    INTO v_firm_owner, v_firm_status
    FROM aifina_cp.cp_partner_firm
    WHERE id = p_partner_firm_id
    FOR UPDATE;

    IF NOT FOUND OR v_firm_status <> 'ACTIVE' OR v_firm_owner <> p_revoked_by THEN
        RAISE EXCEPTION 'ERR_CP_PARTNER_FIRM_FORBIDDEN: actor % cannot revoke staff of firm %',
            p_revoked_by, p_partner_firm_id USING ERRCODE = '42501';
    END IF;

    UPDATE aifina_cp.cp_partner_firm
    SET staff_epoch = staff_epoch + 1,
        updated_at  = now()
    WHERE id = p_partner_firm_id
    RETURNING staff_epoch INTO v_new_staff_epoch;

    UPDATE aifina_cp.cp_partner_staff
    SET status           = 'TERMINATED',
        assignment_epoch = assignment_epoch + 1,
        revoked_at       = now()
    WHERE id = p_staff_id
      AND partner_firm_id = p_partner_firm_id
    RETURNING assignment_epoch, identity_id
      INTO v_new_assignment_epoch, v_identity_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_PARTNER_STAFF_NOT_FOUND: staff % not in firm %',
            p_staff_id, p_partner_firm_id USING ERRCODE = 'P0002';
    END IF;

    UPDATE aifina_cp.cp_partner_pool_assignment
    SET is_active        = FALSE,
        assignment_epoch = v_new_assignment_epoch
    WHERE partner_firm_id = p_partner_firm_id
      AND staff_id = p_staff_id
      AND is_active = TRUE;

    INSERT INTO aifina_cp.cp_partner_staff_revocation_log (
        id, partner_firm_id, staff_id, staff_identity_id,
        new_staff_epoch, new_assignment_epoch, revoked_by, reason
    ) VALUES (
        p_revocation_id, p_partner_firm_id, p_staff_id, v_identity_id,
        v_new_staff_epoch, v_new_assignment_epoch, p_revoked_by, COALESCE(p_reason, 'INSTANT_REVOKE')
    );

    PERFORM pg_notify(
        'aifina_partner_invalidation',
        json_build_object(
            'kind', 'staff_revoke',
            'revocationId', p_revocation_id,
            'partnerFirmId', p_partner_firm_id,
            'staffId', p_staff_id,
            'staffIdentityId', v_identity_id,
            'newStaffEpoch', v_new_staff_epoch,
            'newAssignmentEpoch', v_new_assignment_epoch
        )::text
    );

    RETURN QUERY SELECT v_new_staff_epoch, v_new_assignment_epoch, v_identity_id;
END;
$$;

ALTER FUNCTION aifina_cp.cp_revoke_partner_staff_instant(TEXT, TEXT, TEXT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_revoke_partner_staff_instant(TEXT, TEXT, TEXT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_revoke_partner_staff_instant(TEXT, TEXT, TEXT, TEXT, TEXT) TO aifina_cp_runtime;

-- Atomically initiates 1-click Client Handover in CP (Owner/CEO non-blocking disconnect):
-- serializes on cp_tenant_placement(org_id) FOR UPDATE, verifies owner_identity_id = p_actor_id
-- AND server-side EGRUL EIO record, matches idempotent replay strictly by (org_id, idempotency_key)
-- with owner/firm/grant/epoch/intent verification, rejects fresh keys without an ACTIVE grant
-- (never returning historical handovers for another key), locks ACTIVE cp_partner_client_grant
-- FOR UPDATE, checks expected firm/grant/epoch under lock, revokes ACTIVE grant, increments
-- engagement_epoch, deactivates pool assignments for that org+firm, records durable
-- cp_partner_handover + MCHD_REVOKE_PENDING + 3 cp_partner_handover_outbox tasks, and emits
-- post-commit pg_notify across all replicas.
DROP FUNCTION IF EXISTS aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT);
DROP FUNCTION IF EXISTS aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT);
DROP FUNCTION IF EXISTS aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, BIGINT);

CREATE OR REPLACE FUNCTION aifina_cp.cp_initiate_client_handover(
    p_handover_id               TEXT,
    p_org_id                    TEXT,
    p_actor_id                  TEXT,
    p_mchd_task_id              TEXT,
    p_idempotency_key           TEXT,
    p_expected_partner_firm_id  TEXT DEFAULT NULL,
    p_expected_grant_id         TEXT DEFAULT NULL,
    p_expected_engagement_epoch BIGINT DEFAULT NULL,
    p_intent                    TEXT DEFAULT NULL,
    p_decision_at_secs          BIGINT DEFAULT NULL
)
RETURNS TABLE (
    out_handover_id          TEXT,
    out_org_id               TEXT,
    out_tenant_account_id    TEXT,
    out_partner_firm_id      TEXT,
    out_revoked_grant_id     TEXT,
    out_old_engagement_epoch BIGINT,
    out_new_engagement_epoch BIGINT,
    out_mchd_revoke_task_id  TEXT,
    out_mchd_task_status     TEXT,
    out_pod_revoked          BOOLEAN,
    out_kek_rewrapped        BOOLEAN,
    out_direct_axlic_id      TEXT,
    out_status               TEXT,
    out_is_replay            BOOLEAN
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_owner_id           TEXT;
    v_existing           aifina_cp.cp_partner_handover%ROWTYPE;
    v_grant              aifina_cp.cp_partner_client_grant%ROWTYPE;
    v_new_ep             BIGINT;
    v_intent             TEXT;
    v_decision_at        TIMESTAMPTZ;
    v_entitlement_state  TEXT;
    v_grace_basis_status TEXT;
    v_grace_until        TIMESTAMPTZ;
BEGIN
    IF p_idempotency_key IS NULL OR btrim(p_idempotency_key) = '' THEN
        RAISE EXCEPTION 'ERR_CP_HANDOVER_INVALID_KEY: idempotency_key must be non-empty'
            USING ERRCODE = '22023';
    END IF;

    v_intent := COALESCE(NULLIF(btrim(p_intent), ''), 'TERMINATE_PARTNER_HANDOVER');

    SELECT a.owner_identity_id
    INTO v_owner_id
    FROM aifina_cp.cp_tenant_placement p
    JOIN aifina_cp.cp_tenant_account a ON a.id = p.tenant_account_id
    WHERE p.org_id = p_org_id
    FOR UPDATE OF p;

    IF NOT FOUND OR v_owner_id <> p_actor_id THEN
        RAISE EXCEPTION 'ERR_CP_HANDOVER_FORBIDDEN: actor % is not owner of org %',
            p_actor_id, p_org_id USING ERRCODE = '42501';
    END IF;

    IF NOT EXISTS (
        SELECT 1
        FROM aifina_cp.cp_org_eio_verification e
        WHERE e.org_id = p_org_id
          AND e.identity_id = p_actor_id
          AND e.egrul_verified = TRUE
    ) THEN
        RAISE EXCEPTION 'ERR_CP_HANDOVER_EIO_REQUIRED: actor % lacks verified EGRUL EIO for org %',
            p_actor_id, p_org_id USING ERRCODE = '42501';
    END IF;

    SELECT * INTO v_existing
    FROM aifina_cp.cp_partner_handover
    WHERE org_id = p_org_id AND idempotency_key = p_idempotency_key
    FOR UPDATE;

    IF FOUND THEN
        IF v_existing.initiated_by_actor_id <> p_actor_id THEN
            RAISE EXCEPTION 'ERR_CP_HANDOVER_IDEMPOTENCY_CONFLICT: key % for org % belongs to another actor',
                p_idempotency_key, p_org_id USING ERRCODE = '23505';
        END IF;
        IF p_expected_partner_firm_id IS NOT NULL
           AND v_existing.partner_firm_id <> p_expected_partner_firm_id THEN
            RAISE EXCEPTION 'ERR_CP_HANDOVER_IDEMPOTENCY_CONFLICT: key % bound to partner %, not %',
                p_idempotency_key, v_existing.partner_firm_id, p_expected_partner_firm_id
                USING ERRCODE = '23505';
        END IF;
        IF p_expected_grant_id IS NOT NULL
           AND v_existing.revoked_grant_id <> p_expected_grant_id THEN
            RAISE EXCEPTION 'ERR_CP_HANDOVER_IDEMPOTENCY_CONFLICT: key % bound to grant %, not %',
                p_idempotency_key, v_existing.revoked_grant_id, p_expected_grant_id
                USING ERRCODE = '23505';
        END IF;
        IF p_expected_engagement_epoch IS NOT NULL
           AND v_existing.old_engagement_epoch <> p_expected_engagement_epoch THEN
            RAISE EXCEPTION 'ERR_CP_HANDOVER_IDEMPOTENCY_CONFLICT: key % bound to epoch %, not %',
                p_idempotency_key, v_existing.old_engagement_epoch, p_expected_engagement_epoch
                USING ERRCODE = '23505';
        END IF;
        IF p_intent IS NOT NULL AND v_existing.intent <> v_intent THEN
            RAISE EXCEPTION 'ERR_CP_HANDOVER_IDEMPOTENCY_CONFLICT: key % bound to intent %, not %',
                p_idempotency_key, v_existing.intent, v_intent
                USING ERRCODE = '23505';
        END IF;

        RETURN QUERY SELECT
            v_existing.handover_id, v_existing.org_id, v_existing.tenant_account_id,
            v_existing.partner_firm_id, v_existing.revoked_grant_id,
            v_existing.old_engagement_epoch, v_existing.new_engagement_epoch,
            v_existing.mchd_revoke_task_id, v_existing.mchd_task_status,
            v_existing.pod_revoked, v_existing.kek_rewrapped,
            v_existing.direct_axlic_id, v_existing.status,
            TRUE;
        RETURN;
    END IF;

    IF v_intent <> 'TERMINATE_PARTNER_HANDOVER' THEN
        RAISE EXCEPTION 'ERR_CP_HANDOVER_INVALID_INTENT: unsupported handover intent %',
            v_intent USING ERRCODE = '22023';
    END IF;

    SELECT * INTO v_grant
    FROM aifina_cp.cp_partner_client_grant
    WHERE org_id = p_org_id AND status = 'ACTIVE'
    FOR UPDATE;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_NO_ACTIVE_PARTNER_GRANT: org % has no ACTIVE partner grant for key %',
            p_org_id, p_idempotency_key USING ERRCODE = 'P0002';
    END IF;

    IF p_expected_partner_firm_id IS NOT NULL
       AND v_grant.partner_firm_id <> p_expected_partner_firm_id THEN
        RAISE EXCEPTION 'ERR_CP_HANDOVER_STALE_BINDING: active partner is %, expected %',
            v_grant.partner_firm_id, p_expected_partner_firm_id USING ERRCODE = '40001';
    END IF;
    IF p_expected_grant_id IS NOT NULL
       AND v_grant.id <> p_expected_grant_id THEN
        RAISE EXCEPTION 'ERR_CP_HANDOVER_STALE_BINDING: active grant is %, expected %',
            v_grant.id, p_expected_grant_id USING ERRCODE = '40001';
    END IF;
    IF p_expected_engagement_epoch IS NOT NULL
       AND v_grant.engagement_epoch <> p_expected_engagement_epoch THEN
        RAISE EXCEPTION 'ERR_CP_HANDOVER_STALE_BINDING: active engagement_epoch is %, expected %',
            v_grant.engagement_epoch, p_expected_engagement_epoch USING ERRCODE = '40001';
    END IF;

    v_new_ep := v_grant.engagement_epoch + 1;
    v_decision_at := CASE
        WHEN p_decision_at_secs IS NOT NULL THEN to_timestamp(p_decision_at_secs)
        ELSE now()
    END;

    -- E60 / Z102: do not silently grant GRACE_FULL write access if the subscription
    -- entitlement is already disabled/suspended before handover.
    SELECT e.plane_a_state
    INTO v_entitlement_state
    FROM aifina_cp.cp_account_entitlement e
    WHERE e.tenant_account_id = v_grant.tenant_account_id;

    IF v_entitlement_state IN (
        'LEGACY_STATUTORY_COMPLETION',
        'READ_ONLY_EXPIRED',
        'READ_ONLY_OVER_QUOTA',
        'ENVELOPE_CONFLICT_QUARANTINE',
        'TAMPER_FAIL_CLOSED'
    ) THEN
        v_grace_basis_status := 'SUSPENDED_NO_BASIS';
        v_grace_until := NULL;
    ELSE
        v_grace_basis_status := 'GRANTED';
        v_grace_until := v_decision_at + INTERVAL '1209600 seconds';
    END IF;

    UPDATE aifina_cp.cp_partner_client_grant
    SET status               = 'TERMINATED_BY_CLIENT_HANDOVER',
        engagement_epoch     = v_new_ep,
        terminated_at        = v_decision_at,
        handover_grace_until = v_grace_until
    WHERE id = v_grant.id;

    UPDATE aifina_cp.cp_partner_pool_assignment
    SET is_active        = FALSE,
        engagement_epoch = v_new_ep
    WHERE client_org_id = p_org_id
      AND partner_firm_id = v_grant.partner_firm_id
      AND is_active = TRUE;

    INSERT INTO aifina_cp.cp_partner_handover (
        handover_id, org_id, tenant_account_id, partner_firm_id, revoked_grant_id,
        old_engagement_epoch, new_engagement_epoch, initiated_by_actor_id,
        mchd_revoke_task_id, mchd_task_status, idempotency_key, intent,
        basis_started_at, grace_until_at, grace_basis_status, status
    ) VALUES (
        p_handover_id, p_org_id, v_grant.tenant_account_id, v_grant.partner_firm_id, v_grant.id,
        v_grant.engagement_epoch, v_new_ep, p_actor_id,
        p_mchd_task_id, 'MCHD_REVOKE_PENDING', p_idempotency_key, v_intent,
        v_decision_at, v_grace_until, v_grace_basis_status, 'INITIATED'
    );

    INSERT INTO aifina_cp.cp_partner_handover_outbox (
        handover_id, new_engagement_epoch, step_name, status
    ) VALUES
        (p_handover_id, v_new_ep, 'POD_REVOKE', 'PENDING'),
        (p_handover_id, v_new_ep, 'KEK_REWRAP', 'PENDING'),
        (p_handover_id, v_new_ep, 'DIRECT_AXLIC_ISSUE', 'PENDING');

    PERFORM pg_notify(
        'aifina_partner_invalidation',
        json_build_object(
            'kind', 'handover',
            'handoverId', p_handover_id,
            'partnerFirmId', v_grant.partner_firm_id,
            'orgId', p_org_id,
            'newEngagementEpoch', v_new_ep
        )::text
    );

    RETURN QUERY SELECT
        p_handover_id, p_org_id, v_grant.tenant_account_id, v_grant.partner_firm_id, v_grant.id,
        v_grant.engagement_epoch, v_new_ep, p_mchd_task_id, 'MCHD_REVOKE_PENDING'::TEXT,
        FALSE, FALSE, NULL::TEXT, 'INITIATED'::TEXT,
        FALSE;
END;
$$;

ALTER FUNCTION aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, BIGINT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, BIGINT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, BIGINT, TEXT, BIGINT) TO aifina_cp_runtime;
