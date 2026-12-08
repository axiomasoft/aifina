CREATE TABLE IF NOT EXISTS public.bnk_connection (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    provider_code TEXT COLLATE "C" NOT NULL CHECK (length(trim(provider_code)) > 0),
    proxyma_secret_ref TEXT COLLATE "C" NOT NULL CHECK (length(trim(proxyma_secret_ref)) > 0),
    expires_at_ms BIGINT NOT NULL DEFAULT 0,
    refresh_pending BIGINT NOT NULL DEFAULT 0 CHECK (refresh_pending IN (0,1)),
    token_generation BIGINT NOT NULL DEFAULT 0 CHECK (token_generation >= 0),
    fencing_token_seq BIGINT NOT NULL DEFAULT 0 CHECK (fencing_token_seq >= 0),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'bnk_connection', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_connection_trunc ON public.bnk_connection;
CREATE TRIGGER trg_worm_bnk_connection_trunc BEFORE TRUNCATE ON public.bnk_connection FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_account (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    connection_id TEXT COLLATE "C" NOT NULL CHECK (connection_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_20 TEXT COLLATE "C" NOT NULL CHECK (length(account_20) = 20),
    bik_9 TEXT COLLATE "C" NOT NULL CHECK (length(bik_9) = 9),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    CHECK (account_20 ~ '^[0-9]{20}$' AND bik_9 ~ '^[0-9]{9}$'),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_account_number_uq ON public.bnk_account (org_id, account_20, bik_9);
CALL axioma.install_paired_force_rls('public', 'bnk_account', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_account_trunc ON public.bnk_account;
CREATE TRIGGER trg_worm_bnk_account_trunc BEFORE TRUNCATE ON public.bnk_account FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_sbp_qr (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    qrc_id TEXT COLLATE "C" NOT NULL CHECK (length(trim(qrc_id)) > 0),
    payload_url TEXT COLLATE "C" NOT NULL,
    amount_minor BIGINT NOT NULL CHECK (amount_minor BETWEEN 1 AND 999999999999999),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    expires_at_ms BIGINT NOT NULL CHECK (expires_at_ms > 0),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_sbp_qr_qrc_uq ON public.bnk_sbp_qr (org_id, qrc_id);
CALL axioma.install_paired_force_rls('public', 'bnk_sbp_qr', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_sbp_qr_trunc ON public.bnk_sbp_qr;
CREATE TRIGGER trg_worm_bnk_sbp_qr_trunc BEFORE TRUNCATE ON public.bnk_sbp_qr FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_sync_job (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    connection_id TEXT COLLATE "C" NOT NULL CHECK (connection_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    job_kind TEXT COLLATE "C" NOT NULL CHECK (job_kind IN ('QR','STATEMENT','DRAFT')),
    request_key TEXT COLLATE "C" NOT NULL,
    request_jcs TEXT COLLATE "C" NOT NULL,
    state TEXT COLLATE "C" NOT NULL CHECK (state IN ('QUEUED','DISPATCHING','DONE')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_sync_request_uq ON public.bnk_sync_job (org_id, request_key);
CALL axioma.install_paired_force_rls('public', 'bnk_sync_job', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_sync_job_trunc ON public.bnk_sync_job;
CREATE TRIGGER trg_worm_bnk_sync_job_trunc BEFORE TRUNCATE ON public.bnk_sync_job FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_provider_quota (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    provider_code TEXT COLLATE "C" NOT NULL,
    next_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_provider_quota_uq ON public.bnk_provider_quota (org_id, provider_code);
CALL axioma.install_paired_force_rls('public', 'bnk_provider_quota', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_provider_quota_trunc ON public.bnk_provider_quota;
CREATE TRIGGER trg_worm_bnk_provider_quota_trunc BEFORE TRUNCATE ON public.bnk_provider_quota FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
