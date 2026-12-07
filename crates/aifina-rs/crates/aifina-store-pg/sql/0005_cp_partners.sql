-- P2.7 Control Plane (`aifina_cp`) Partner Conveyor, Sub-Second Revocation, Radar & Handover
-- Additive migration extending `0001_aifina_cp_roles_and_11_tables.sql`.

ALTER TABLE aifina_cp.cp_partner_client_radar
    ADD COLUMN IF NOT EXISTS signal_seq BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS month_close_step INTEGER NOT NULL DEFAULT 0
        CHECK (month_close_step BETWEEN 0 AND 11);

CREATE TABLE IF NOT EXISTS aifina_cp.cp_partner_staff_revocation_log (
    id                  TEXT COLLATE "C" PRIMARY KEY,
    partner_firm_id     TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_firm (id) ON DELETE CASCADE,
    staff_id            TEXT COLLATE "C" NOT NULL
        REFERENCES aifina_cp.cp_partner_staff (id) ON DELETE CASCADE,
    staff_identity_id   TEXT COLLATE "C" NOT NULL,
    new_staff_epoch     BIGINT           NOT NULL CHECK (new_staff_epoch >= 1),
    new_assignment_epoch BIGINT          NOT NULL CHECK (new_assignment_epoch >= 1),
    revoked_by          TEXT COLLATE "C" NOT NULL,
    reason              TEXT             NOT NULL DEFAULT 'INSTANT_REVOKE',
    revoked_at          TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS cp_partner_staff_rev_log_firm_idx
    ON aifina_cp.cp_partner_staff_revocation_log (partner_firm_id, revoked_at DESC);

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
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'INITIATED'
        CHECK (status IN ('INITIATED', 'COMPLETED')),
    created_at              TIMESTAMPTZ      NOT NULL DEFAULT now(),
    completed_at            TIMESTAMPTZ,
    UNIQUE (org_id, idempotency_key)
);

CREATE INDEX IF NOT EXISTS cp_partner_handover_org_idx
    ON aifina_cp.cp_partner_handover (org_id, created_at DESC);

ALTER TABLE aifina_cp.cp_partner_staff_revocation_log OWNER TO aifina_cp_owner;
ALTER TABLE aifina_cp.cp_partner_handover OWNER TO aifina_cp_owner;

REVOKE ALL ON aifina_cp.cp_partner_staff_revocation_log FROM PUBLIC;
REVOKE ALL ON aifina_cp.cp_partner_handover FROM PUBLIC;
GRANT SELECT, INSERT ON aifina_cp.cp_partner_staff_revocation_log TO aifina_cp_runtime;
GRANT SELECT, INSERT, UPDATE ON aifina_cp.cp_partner_handover TO aifina_cp_runtime;
GRANT SELECT, INSERT, UPDATE ON aifina_cp.cp_partner_client_radar TO aifina_cp_runtime;
GRANT UPDATE (dtcg_brand_tokens_jcs, updated_at) ON aifina_cp.cp_partner_firm TO aifina_cp_runtime;

-- Atomically revokes partner staff in a single CP transaction:
-- updates cp_partner_staff.status + assignment_epoch, deactivates pool assignments,
-- increments cp_partner_firm.staff_epoch, and inserts cp_partner_staff_revocation_log.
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
    v_new_staff_epoch      BIGINT;
    v_new_assignment_epoch BIGINT;
    v_identity_id          TEXT;
BEGIN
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

    UPDATE aifina_cp.cp_partner_firm
    SET staff_epoch = staff_epoch + 1,
        updated_at  = now()
    WHERE id = p_partner_firm_id
    RETURNING staff_epoch INTO v_new_staff_epoch;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_CP_PARTNER_FIRM_NOT_FOUND: firm %',
            p_partner_firm_id USING ERRCODE = 'P0002';
    END IF;

    INSERT INTO aifina_cp.cp_partner_staff_revocation_log (
        id, partner_firm_id, staff_id, staff_identity_id,
        new_staff_epoch, new_assignment_epoch, revoked_by, reason
    ) VALUES (
        p_revocation_id, p_partner_firm_id, p_staff_id, v_identity_id,
        v_new_staff_epoch, v_new_assignment_epoch, p_revoked_by, COALESCE(p_reason, 'INSTANT_REVOKE')
    );

    RETURN QUERY SELECT v_new_staff_epoch, v_new_assignment_epoch, v_identity_id;
END;
$$;

ALTER FUNCTION aifina_cp.cp_revoke_partner_staff_instant(TEXT, TEXT, TEXT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_revoke_partner_staff_instant(TEXT, TEXT, TEXT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_revoke_partner_staff_instant(TEXT, TEXT, TEXT, TEXT, TEXT) TO aifina_cp_runtime;

-- Atomically initiates 1-click Client Handover in CP (Owner/CEO non-blocking disconnect):
-- serializes on cp_partner_client_grant, revokes ACTIVE grant, increments engagement_epoch,
-- deactivates pool assignments, and records durable cp_partner_handover with MCHD_REVOKE_PENDING.
CREATE OR REPLACE FUNCTION aifina_cp.cp_initiate_client_handover(
    p_handover_id     TEXT,
    p_org_id          TEXT,
    p_actor_id        TEXT,
    p_mchd_task_id    TEXT,
    p_idempotency_key TEXT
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
    out_status               TEXT
)
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_existing aifina_cp.cp_partner_handover%ROWTYPE;
    v_grant    aifina_cp.cp_partner_client_grant%ROWTYPE;
    v_new_ep   BIGINT;
BEGIN
    SELECT * INTO v_existing
    FROM aifina_cp.cp_partner_handover
    WHERE org_id = p_org_id AND idempotency_key = p_idempotency_key
    FOR UPDATE;

    IF FOUND THEN
        RETURN QUERY SELECT
            v_existing.handover_id, v_existing.org_id, v_existing.tenant_account_id,
            v_existing.partner_firm_id, v_existing.revoked_grant_id,
            v_existing.old_engagement_epoch, v_existing.new_engagement_epoch,
            v_existing.mchd_revoke_task_id, v_existing.mchd_task_status,
            v_existing.pod_revoked, v_existing.kek_rewrapped,
            v_existing.direct_axlic_id, v_existing.status;
        RETURN;
    END IF;

    SELECT * INTO v_grant
    FROM aifina_cp.cp_partner_client_grant
    WHERE org_id = p_org_id AND status = 'ACTIVE'
    FOR UPDATE;

    IF NOT FOUND THEN
        SELECT * INTO v_existing
        FROM aifina_cp.cp_partner_handover
        WHERE org_id = p_org_id
        ORDER BY created_at DESC
        LIMIT 1;
        IF FOUND THEN
            RETURN QUERY SELECT
                v_existing.handover_id, v_existing.org_id, v_existing.tenant_account_id,
                v_existing.partner_firm_id, v_existing.revoked_grant_id,
                v_existing.old_engagement_epoch, v_existing.new_engagement_epoch,
                v_existing.mchd_revoke_task_id, v_existing.mchd_task_status,
                v_existing.pod_revoked, v_existing.kek_rewrapped,
                v_existing.direct_axlic_id, v_existing.status;
            RETURN;
        END IF;
        RAISE EXCEPTION 'ERR_CP_NO_ACTIVE_PARTNER_GRANT: org % has no ACTIVE partner grant',
            p_org_id USING ERRCODE = 'P0002';
    END IF;

    v_new_ep := v_grant.engagement_epoch + 1;

    UPDATE aifina_cp.cp_partner_client_grant
    SET status               = 'TERMINATED_BY_CLIENT_HANDOVER',
        engagement_epoch     = v_new_ep,
        terminated_at        = now(),
        handover_grace_until = now() + INTERVAL '14 days'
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
        mchd_revoke_task_id, mchd_task_status, idempotency_key, status
    ) VALUES (
        p_handover_id, p_org_id, v_grant.tenant_account_id, v_grant.partner_firm_id, v_grant.id,
        v_grant.engagement_epoch, v_new_ep, p_actor_id,
        p_mchd_task_id, 'MCHD_REVOKE_PENDING', p_idempotency_key, 'INITIATED'
    );

    RETURN QUERY SELECT
        p_handover_id, p_org_id, v_grant.tenant_account_id, v_grant.partner_firm_id, v_grant.id,
        v_grant.engagement_epoch, v_new_ep, p_mchd_task_id, 'MCHD_REVOKE_PENDING'::TEXT,
        FALSE, FALSE, NULL::TEXT, 'INITIATED'::TEXT;
END;
$$;

ALTER FUNCTION aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.cp_initiate_client_handover(TEXT, TEXT, TEXT, TEXT, TEXT) TO aifina_cp_runtime;
