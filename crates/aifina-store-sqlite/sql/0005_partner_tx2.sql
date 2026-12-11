-- P2.7 Paired SQLite 3.54 STRICT DDL for local/offline portability.

CREATE TABLE IF NOT EXISTS agt_autonomy_grants (
    id                      TEXT NOT NULL PRIMARY KEY,
    tenant_id               TEXT NOT NULL,
    org_id                  TEXT NOT NULL,
    issuer_identity_id      TEXT NOT NULL,
    cap_minor INTEGER NOT NULL DEFAULT 0 CHECK(cap_minor>=0),
    used_minor INTEGER NOT NULL DEFAULT 0 CHECK(used_minor>=0),
    currency TEXT,
    issuer_engagement_id    TEXT,
    engagement_epoch        INTEGER NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1),
    status                  TEXT NOT NULL DEFAULT 'ACTIVE' CHECK (status IN ('ACTIVE', 'REVOKED')),
    revoked_at              INTEGER,
    created_at              INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS agt_autonomy_grants_eng_idx
    ON agt_autonomy_grants (tenant_id, org_id, issuer_engagement_id, status);

CREATE TABLE IF NOT EXISTS partner_confirmation_tokens (
    token_id            TEXT NOT NULL PRIMARY KEY,
    tenant_id           TEXT NOT NULL,
    org_id              TEXT NOT NULL,
    engagement_epoch    INTEGER NOT NULL DEFAULT 1 CHECK (engagement_epoch >= 1),
    status              TEXT NOT NULL DEFAULT 'PREPARED' CHECK (status IN ('PREPARED', 'CONSUMED', 'INVALIDATED')),
    invalidated_at      INTEGER,
    created_at          INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS partner_handover_step_log (
    handover_id         TEXT NOT NULL,
    tenant_id           TEXT NOT NULL,
    org_id              TEXT NOT NULL,
    engagement_epoch    INTEGER NOT NULL CHECK (engagement_epoch >= 1),
    step_name           TEXT NOT NULL,
    result_jcs          TEXT NOT NULL DEFAULT '{}',
    completed_at        INTEGER NOT NULL,
    PRIMARY KEY (handover_id, engagement_epoch, step_name)
) STRICT;
