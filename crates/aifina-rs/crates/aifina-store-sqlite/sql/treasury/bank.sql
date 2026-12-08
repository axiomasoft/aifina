CREATE TABLE IF NOT EXISTS bnk_connection (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    provider_code TEXT NOT NULL COLLATE BINARY CHECK (length(trim(provider_code)) > 0),
    proxyma_secret_ref TEXT NOT NULL COLLATE BINARY CHECK (length(trim(proxyma_secret_ref)) > 0),
    expires_at_ms INTEGER NOT NULL DEFAULT 0,
    refresh_pending INTEGER NOT NULL DEFAULT 0 CHECK (refresh_pending IN (0,1)),
    token_generation INTEGER NOT NULL DEFAULT 0 CHECK (token_generation >= 0),
    fencing_token_seq INTEGER NOT NULL DEFAULT 0 CHECK (fencing_token_seq >= 0),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TABLE IF NOT EXISTS bnk_account (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    connection_id TEXT NOT NULL COLLATE BINARY CHECK (length(connection_id) BETWEEN 30 AND 31),
    account_20 TEXT NOT NULL COLLATE BINARY CHECK (length(account_20) = 20),
    bik_9 TEXT NOT NULL COLLATE BINARY CHECK (length(bik_9) = 9),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    CHECK (account_20 NOT GLOB '*[^0-9]*' AND length(CAST(account_20 AS BLOB)) = 20 AND bik_9 NOT GLOB '*[^0-9]*' AND length(CAST(bik_9 AS BLOB)) = 9),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_account_number_uq ON bnk_account (org_id, account_20, bik_9);
CREATE TABLE IF NOT EXISTS bnk_sbp_qr (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31),
    qrc_id TEXT NOT NULL COLLATE BINARY CHECK (length(trim(qrc_id)) > 0),
    payload_url TEXT NOT NULL COLLATE BINARY,
    amount_minor INTEGER NOT NULL CHECK (amount_minor BETWEEN 1 AND 999999999999999),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    expires_at_ms INTEGER NOT NULL CHECK (expires_at_ms > 0),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_sbp_qr_qrc_uq ON bnk_sbp_qr (org_id, qrc_id);
CREATE TABLE IF NOT EXISTS bnk_sync_job (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    connection_id TEXT NOT NULL COLLATE BINARY CHECK (length(connection_id) BETWEEN 30 AND 31),
    job_kind TEXT NOT NULL COLLATE BINARY CHECK (job_kind IN ('QR','STATEMENT','DRAFT')),
    request_key TEXT NOT NULL COLLATE BINARY,
    request_jcs TEXT NOT NULL COLLATE BINARY,
    state TEXT NOT NULL COLLATE BINARY CHECK (state IN ('QUEUED','DISPATCHING','DONE')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_sync_request_uq ON bnk_sync_job (org_id, request_key);
CREATE TABLE IF NOT EXISTS bnk_provider_quota (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    provider_code TEXT NOT NULL COLLATE BINARY,
    next_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_provider_quota_uq ON bnk_provider_quota (org_id, provider_code);
