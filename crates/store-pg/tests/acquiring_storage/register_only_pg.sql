-- Register-only deployment from 974f283f, before refunds and receipt tracking.
CREATE TABLE IF NOT EXISTS public.bnk_acquiring_batch (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    settlement_date TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(settlement_date)),
    settlement_tx_id TEXT COLLATE "C" CHECK ((settlement_tx_id IS NULL OR (settlement_tx_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    journal_entry_id TEXT COLLATE "C" CHECK ((journal_entry_id IS NULL OR (journal_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    status TEXT COLLATE "C" NOT NULL CHECK (status IN ('REGISTERED','RECONCILED','SUBSET_SUM_PROVISIONAL','DISCREPANCY_HOLD')),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    gross_minor BIGINT NOT NULL CHECK (gross_minor BETWEEN 1 AND 999999999999999),
    net_minor BIGINT NOT NULL CHECK (net_minor BETWEEN 0 AND 999999999999999),
    fee_gross_minor BIGINT NOT NULL CHECK (fee_gross_minor BETWEEN 0 AND 999999999999999),
    fee_net_minor BIGINT NOT NULL CHECK (fee_net_minor BETWEEN 0 AND 999999999999999),
    fee_vat_minor BIGINT NOT NULL CHECK (fee_vat_minor BETWEEN 0 AND 999999999999999),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, settlement_tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (status <> 'RECONCILED' OR settlement_tx_id IS NOT NULL),
    CHECK (status = 'RECONCILED' OR journal_entry_id IS NULL),
    CHECK (gross_minor = net_minor + fee_gross_minor),
    CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_settlement_uq ON public.bnk_acquiring_batch (org_id, settlement_tx_id);
CALL axioma.install_paired_force_rls('public', 'bnk_acquiring_batch', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_acquiring_batch_trunc ON public.bnk_acquiring_batch;
CREATE TRIGGER trg_worm_bnk_acquiring_batch_trunc BEFORE TRUNCATE ON public.bnk_acquiring_batch FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_acquiring_slip (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    batch_id TEXT COLLATE "C" NOT NULL CHECK (batch_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    provider_slip_id TEXT COLLATE "C" NOT NULL CHECK (length(trim(provider_slip_id)) > 0),
    is_sbp BOOLEAN NOT NULL,
    network_id TEXT COLLATE "C",
    rrn TEXT COLLATE "C",
    authorization_code TEXT COLLATE "C",
    terminal_id TEXT COLLATE "C",
    shift_ref TEXT COLLATE "C",
    gross_minor BIGINT NOT NULL CHECK (gross_minor BETWEEN 1 AND 999999999999999),
    net_minor BIGINT NOT NULL CHECK (net_minor BETWEEN 0 AND 999999999999999),
    fee_gross_minor BIGINT NOT NULL CHECK (fee_gross_minor BETWEEN 0 AND 999999999999999),
    fee_net_minor BIGINT NOT NULL CHECK (fee_net_minor BETWEEN 0 AND 999999999999999),
    fee_vat_minor BIGINT NOT NULL CHECK (fee_vat_minor BETWEEN 0 AND 999999999999999),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id) ON DELETE RESTRICT,
    CHECK (NOT is_sbp OR fee_vat_minor = 0),
    CHECK (gross_minor = net_minor + fee_gross_minor),
    CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_batch_slip_uq ON public.bnk_acquiring_slip (org_id, batch_id, provider_slip_id);
CALL axioma.install_paired_force_rls('public', 'bnk_acquiring_slip', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_acquiring_slip_trunc ON public.bnk_acquiring_slip;
CREATE TRIGGER trg_worm_bnk_acquiring_slip_trunc BEFORE TRUNCATE ON public.bnk_acquiring_slip FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
