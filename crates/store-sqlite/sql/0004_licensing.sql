-- =============================================================================
-- AiFina 2.0 — P2.6 SQLite 3.54 STRICT Licensing, Clock Anchor & AI Credits
-- =============================================================================

CREATE TABLE IF NOT EXISTS lic_scope_state (
    scope_key                  TEXT PRIMARY KEY,
    lic_state_id               TEXT NOT NULL REFERENCES lic_state (id),
    account_id                 TEXT NOT NULL,
    instance_id                TEXT,
    last_accepted_envelope_seq INTEGER NOT NULL DEFAULT 0 CHECK (last_accepted_envelope_seq >= 0),
    payload_sha256             TEXT NOT NULL CHECK (length(payload_sha256) = 64),
    signed_envelope_jcs        TEXT NOT NULL,
    plane_a_state              TEXT NOT NULL CHECK (plane_a_state IN (
        'VALID', 'EXPIRING_WARN', 'GRACE', 'LEGACY_STATUTORY_COMPLETION',
        'READ_ONLY_EXPIRED', 'READ_ONLY_OVER_QUOTA', 'ENVELOPE_CONFLICT_QUARANTINE', 'TAMPER_FAIL_CLOSED'
    )),
    tariffler_policy_epoch     INTEGER NOT NULL DEFAULT 0 CHECK (tariffler_policy_epoch >= 0),
    clock_anchor_epoch         INTEGER NOT NULL DEFAULT 0 CHECK (clock_anchor_epoch >= 0),
    tamper_detected            INTEGER NOT NULL DEFAULT 0 CHECK (tamper_detected IN (0, 1)),
    tamper_reason              TEXT,
    hw_rebind_request_json     TEXT,
    updated_at                 INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS uq_lic_scope_acct_inst
    ON lic_scope_state (account_id, COALESCE(instance_id, '__NULL__'));

CREATE TRIGGER IF NOT EXISTS trg_lic_scope_state_monotonic
BEFORE UPDATE ON lic_scope_state
WHEN NEW.last_accepted_envelope_seq < OLD.last_accepted_envelope_seq
  OR NEW.tariffler_policy_epoch < OLD.tariffler_policy_epoch
BEGIN
    SELECT RAISE(ABORT, 'ERR_LIC_MONOTONIC_ROLLBACK');
END;

CREATE TABLE IF NOT EXISTS lic_clock_anchor (
    scope_key        TEXT PRIMARY KEY,
    hwm_epoch_secs   INTEGER NOT NULL CHECK (hwm_epoch_secs >= 0),
    last_os_now_secs INTEGER NOT NULL CHECK (last_os_now_secs >= 0),
    tamper_detected  INTEGER NOT NULL DEFAULT 0 CHECK (tamper_detected IN (0, 1)),
    tamper_reason    TEXT,
    envelope_seq     INTEGER NOT NULL DEFAULT 0 CHECK (envelope_seq >= 0),
    updated_at       INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS lic_org_scope_binding (
    org_id             TEXT PRIMARY KEY,
    scope_key          TEXT NOT NULL,
    account_id         TEXT NOT NULL,
    quota_rank         INTEGER NOT NULL DEFAULT 100,
    over_quota_demoted INTEGER NOT NULL DEFAULT 0 CHECK (over_quota_demoted IN (0, 1)),
    updated_at         INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS lic_close_run_admission (
    id           TEXT PRIMARY KEY,
    org_id       TEXT NOT NULL,
    period_ym    TEXT NOT NULL,
    close_run_id TEXT NOT NULL,
    status       TEXT NOT NULL CHECK (status IN ('OPEN', 'CLOSED')),
    opened_at    INTEGER NOT NULL,
    closed_at    INTEGER,
    UNIQUE (org_id, close_run_id)
) STRICT;

CREATE TABLE IF NOT EXISTS lic_ai_credit_budget (
    org_id                 TEXT NOT NULL,
    period_ym              TEXT NOT NULL,
    configured_limit_minor INTEGER NOT NULL CHECK (configured_limit_minor >= 0),
    limit_minor            INTEGER NOT NULL CHECK (limit_minor >= 0),
    reserved_minor         INTEGER NOT NULL DEFAULT 0 CHECK (reserved_minor >= 0),
    spent_minor            INTEGER NOT NULL DEFAULT 0 CHECK (spent_minor >= 0),
    updated_at             INTEGER NOT NULL,
    cap_minor INTEGER GENERATED ALWAYS AS (limit_minor) STORED,
    carry_ticks INTEGER NOT NULL DEFAULT 0 CHECK (carry_ticks BETWEEN 0 AND 2999999),
    debt_minor INTEGER NOT NULL DEFAULT 0 CHECK (debt_minor >= 0),
    PRIMARY KEY (org_id, period_ym),
    CHECK (spent_minor + reserved_minor <= cap_minor)
) STRICT;

CREATE TABLE IF NOT EXISTS lic_ai_credit_reservation (
    org_id                 TEXT NOT NULL,
    period_ym              TEXT NOT NULL,
    operation_key_uuid     TEXT NOT NULL,
    plan_id                TEXT NOT NULL,
    step_id                TEXT NOT NULL,
    lease_token            TEXT NOT NULL,
    cmd_receipt_id         TEXT NOT NULL,
    tx1_lease_token        TEXT NOT NULL,
    request_fingerprint    TEXT NOT NULL,
    reserved_minor         INTEGER NOT NULL CHECK (reserved_minor > 0),
    settled_minor          INTEGER NOT NULL DEFAULT 0 CHECK (settled_minor >= 0),
    state                  TEXT NOT NULL CHECK (state IN ('HELD','EXPIRED','DISPATCHING','SETTLED','PARTIALLY_SETTLED','PENDING_RECONCILIATION','RELEASED')),
    lease_expires_at_epoch INTEGER NOT NULL,
    created_at             INTEGER NOT NULL,
    settled_at             INTEGER,
    id TEXT PRIMARY KEY CHECK(length(id)=30 AND id GLOB 'ail_[0-7]*' AND substr(id,5) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    tariff TEXT NOT NULL,
    ticks_per_token INTEGER CHECK(ticks_per_token >= 0),
    currency TEXT NOT NULL DEFAULT 'RUB' CHECK(currency GLOB '[A-Z][A-Z][A-Z]'),
    rounding_mode TEXT NOT NULL DEFAULT 'Floor' CHECK(rounding_mode='Floor'),
    debt_debit_minor INTEGER NOT NULL DEFAULT 0 CHECK(debt_debit_minor >= 0),
    usage_minor INTEGER, usage_ticks INTEGER,
    receipt_reserved INTEGER, receipt_spent INTEGER, receipt_limit INTEGER,
    FOREIGN KEY (org_id,period_ym) REFERENCES lic_ai_credit_budget(org_id,period_ym),
    UNIQUE (org_id, period_ym, plan_id, step_id)
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS lic_ai_credit_key ON lic_ai_credit_reservation(org_id,operation_key_uuid) WHERE tariff <> 'legacy';
CREATE TRIGGER IF NOT EXISTS immutable_credit_terms BEFORE UPDATE OF period_ym,tariff,ticks_per_token,currency,rounding_mode,operation_key_uuid,org_id,id ON lic_ai_credit_reservation
BEGIN SELECT RAISE(ABORT,'immutable credit terms'); END;

-- Lock pre-existing unverified lic_state rows fail-closed until verified .axlic activation
UPDATE lic_state
SET verification_state = 'UNVERIFIED_LOCKED',
    plane_a_state = 'READ_ONLY_EXPIRED',
    tamper_detected = 0
WHERE signed_envelope_jcs IS NULL
  AND verification_state <> 'UNVERIFIED_LOCKED';
