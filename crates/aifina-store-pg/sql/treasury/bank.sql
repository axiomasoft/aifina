CREATE TABLE IF NOT EXISTS public.bnk_connection (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    igk_contract_id TEXT COLLATE "C" CHECK ((igk_contract_id IS NULL OR (igk_contract_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    provider_code TEXT COLLATE "C" NOT NULL CHECK (length(trim(provider_code)) > 0),
    proxyma_secret_ref TEXT COLLATE "C" NOT NULL CHECK (length(trim(proxyma_secret_ref)) > 0),
    expires_at_ms BIGINT NOT NULL DEFAULT 0,
    refresh_pending BIGINT NOT NULL DEFAULT 0 CHECK (refresh_pending IN (0,1)),
    token_generation BIGINT NOT NULL DEFAULT 0 CHECK (token_generation >= 0),
    fencing_token_seq BIGINT NOT NULL DEFAULT 0 CHECK (fencing_token_seq >= 0),
    refresh_job_id TEXT COLLATE "C" CHECK ((refresh_job_id IS NULL OR (refresh_job_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    refresh_lease_until_ms BIGINT CHECK ((refresh_job_id IS NULL AND refresh_lease_until_ms IS NULL) OR (refresh_pending = 1 AND refresh_job_id IS NOT NULL AND refresh_lease_until_ms IS NOT NULL AND refresh_lease_until_ms > 0)),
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
    dispatch_fence BIGINT NOT NULL DEFAULT 0 CHECK (dispatch_fence >= 0),
    dispatch_until_ms BIGINT NOT NULL DEFAULT 0 CHECK (dispatch_until_ms >= 0),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_sync_request_uq ON public.bnk_sync_job (org_id, request_key);
CALL axioma.install_paired_force_rls('public', 'bnk_sync_job', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_sync_job_trunc ON public.bnk_sync_job;
CREATE TRIGGER trg_worm_bnk_sync_job_trunc BEFORE TRUNCATE ON public.bnk_sync_job FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_draft_handoff_state (
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    state_jcs TEXT COLLATE "C" NOT NULL CHECK ((state_jcs::jsonb IS NOT NULL)),
    PRIMARY KEY (org_id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'bnk_draft_handoff_state', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_draft_handoff_state_trunc ON public.bnk_draft_handoff_state;
CREATE TRIGGER trg_worm_bnk_draft_handoff_state_trunc BEFORE TRUNCATE ON public.bnk_draft_handoff_state FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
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
CREATE TABLE IF NOT EXISTS public.bnk_statement_import (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    source_sha256 TEXT COLLATE "C" NOT NULL CHECK (length(source_sha256) = 64),
    period_start TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(period_start)),
    period_end TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(period_end) AND period_end >= period_start),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_import_source_uq ON public.bnk_statement_import (org_id, account_id, source_sha256);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_import_account_id_uq ON public.bnk_statement_import (org_id, account_id, id);
CALL axioma.install_paired_force_rls('public', 'bnk_statement_import', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_statement_import ON public.bnk_statement_import;
CREATE TRIGGER trg_worm_bnk_statement_import BEFORE UPDATE OR DELETE ON public.bnk_statement_import FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_bnk_statement_import_stmt ON public.bnk_statement_import;
CREATE TRIGGER trg_worm_bnk_statement_import_stmt BEFORE UPDATE OR DELETE ON public.bnk_statement_import FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_bnk_statement_import_trunc ON public.bnk_statement_import;
CREATE TRIGGER trg_worm_bnk_statement_import_trunc BEFORE TRUNCATE ON public.bnk_statement_import FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_statement_tx (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    import_id TEXT COLLATE "C" NOT NULL CHECK (import_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    booking_date TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(booking_date)),
    amount_minor BIGINT NOT NULL CHECK (amount_minor BETWEEN 0 AND 999999999999999),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    is_credit BOOLEAN NOT NULL,
    provider_tx_id TEXT COLLATE "C",
    provider_tx_id_mutable BOOLEAN NOT NULL,
    rrn TEXT COLLATE "C",
    sbp_trx_id TEXT COLLATE "C",
    settled_rail TEXT COLLATE "C",
    econ_fp_sha256 TEXT COLLATE "C" NOT NULL CHECK (length(econ_fp_sha256) = 64),
    occurrence_seq BIGINT NOT NULL CHECK (occurrence_seq >= 0),
    dedup_slot_key TEXT COLLATE "C" NOT NULL,
    status TEXT COLLATE "C" NOT NULL CHECK (status IN ('PENDING_HOLD','POSTED_SETTLED','EXPIRED_HOLD')),
    journal_entry_id TEXT COLLATE "C" CHECK ((journal_entry_id IS NULL OR (journal_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    counterparty_name TEXT COLLATE "C" NOT NULL,
    counterparty_inn TEXT COLLATE "C" NOT NULL,
    purpose TEXT COLLATE "C" NOT NULL,
    purpose_taint_source TEXT COLLATE "C" NOT NULL DEFAULT 'BANK_MEMO' CHECK (purpose_taint_source = 'BANK_MEMO'),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_id, import_id) REFERENCES bnk_statement_import (org_id, account_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CONSTRAINT "INV-BNK-02" CHECK (status = 'POSTED_SETTLED' OR journal_entry_id IS NULL),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_tx_provider_uq ON public.bnk_statement_tx (org_id, account_id, provider_tx_id) WHERE (provider_tx_id IS NOT NULL AND NOT provider_tx_id_mutable);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_tx_rail_uq ON public.bnk_statement_tx (org_id, account_id, sbp_trx_id) WHERE (sbp_trx_id IS NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_tx_slot_uq ON public.bnk_statement_tx (org_id, account_id, dedup_slot_key);
CALL axioma.install_paired_force_rls('public', 'bnk_statement_tx', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_statement_tx_trunc ON public.bnk_statement_tx;
CREATE TRIGGER trg_worm_bnk_statement_tx_trunc BEFORE TRUNCATE ON public.bnk_statement_tx FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_daily_balance (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    balance_date TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(balance_date)),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    opening_minor BIGINT NOT NULL,
    inflow_minor BIGINT NOT NULL CHECK (inflow_minor >= 0),
    outflow_minor BIGINT NOT NULL CHECK (outflow_minor >= 0),
    closing_minor BIGINT NOT NULL,
    gl_closing_minor BIGINT NOT NULL,
    movement_variance_minor BIGINT NOT NULL,
    variance_minor BIGINT NOT NULL,
    status TEXT COLLATE "C" NOT NULL CHECK (status IN ('RECONCILED','GAP_DETECTED')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    CHECK ((status = 'RECONCILED') = (variance_minor = 0 AND movement_variance_minor = 0)),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_daily_date_uq ON public.bnk_daily_balance (org_id, account_id, balance_date, currency_code);
CALL axioma.install_paired_force_rls('public', 'bnk_daily_balance', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_daily_balance_trunc ON public.bnk_daily_balance;
CREATE TRIGGER trg_worm_bnk_daily_balance_trunc BEFORE TRUNCATE ON public.bnk_daily_balance FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_cat_rule (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    rule_code TEXT COLLATE "C" NOT NULL,
    priority BIGINT NOT NULL CHECK (priority IN (10,20,30,40,50,60)),
    predicate_jcs TEXT COLLATE "C" NOT NULL CHECK ((predicate_jcs::jsonb IS NOT NULL)),
    account_code TEXT COLLATE "C" NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_cat_rule_code_uq ON public.bnk_cat_rule (org_id, rule_code);
CALL axioma.install_paired_force_rls('public', 'bnk_cat_rule', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_cat_rule_trunc ON public.bnk_cat_rule;
CREATE TRIGGER trg_worm_bnk_cat_rule_trunc BEFORE TRUNCATE ON public.bnk_cat_rule FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_payment_order_58n (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    payee_party_id TEXT COLLATE "C" NOT NULL CHECK (payee_party_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    order_kind TEXT COLLATE "C" NOT NULL,
    document_number TEXT COLLATE "C" NOT NULL CHECK (length(trim(document_number)) > 0),
    document_date TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(document_date)),
    amount_minor BIGINT NOT NULL CHECK (amount_minor BETWEEN 1 AND 999999999999999),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    state TEXT COLLATE "C" NOT NULL CHECK (state IN ('DRAFT', 'VALIDATED', 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK')),
    purpose_24 TEXT COLLATE "C" NOT NULL CHECK (length(trim(purpose_24)) > 0),
    payee_account TEXT COLLATE "C" NOT NULL CHECK (length(payee_account) = 20),
    payee_bic TEXT COLLATE "C" NOT NULL CHECK (length(payee_bic) = 9),
    payer_status_101 TEXT COLLATE "C",
    payer_kpp_102 TEXT COLLATE "C",
    payee_kpp_103 TEXT COLLATE "C",
    kbk_104 TEXT COLLATE "C",
    municipality_105 TEXT COLLATE "C",
    uin_22 TEXT COLLATE "C",
    order_jcs TEXT COLLATE "C" NOT NULL CHECK ((order_jcs::jsonb IS NOT NULL)),
    external_draft_id TEXT COLLATE "C",
    bank_signoff_url TEXT COLLATE "C",
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    CHECK (state <> 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK' OR (external_draft_id IS NOT NULL AND bank_signoff_url IS NOT NULL)),
    CHECK (substr(id, 1, 4) = 'pay_'),
    CONSTRAINT payment_requisites CHECK (
        payee_account ~ '^[0-9]{5}[0-9ABCEHKMPTX][0-9]{14}$' AND payee_bic IS NOT NULL AND payee_bic ~ '^[0-9]+$' AND octet_length(payee_bic) IN (9) AND document_number IS NOT NULL AND document_number ~ '^[0-9]+$' AND octet_length(document_number) IN (1,2,3,4,5,6) AND document_number NOT LIKE '%000'
        AND length(purpose_24) BETWEEN 1 AND 210 AND (
        (order_kind = 'COMMERCIAL' AND payer_status_101 IS NULL AND payer_kpp_102 IS NULL
          AND payee_kpp_103 IS NULL AND kbk_104 IS NULL AND municipality_105 IS NULL
          AND (uin_22 IS NULL OR uin_22 = '0' OR (uin_22 IS NOT NULL AND uin_22 ~ '^[0-9]+$' AND octet_length(uin_22) IN (20,25))))
        OR (payer_status_101 IS NOT NULL AND payer_status_101 ~ '^[0-9]+$' AND octet_length(payer_status_101) IN (2) AND payee_kpp_103 IS NOT NULL AND payee_kpp_103 ~ '^[0-9]+$' AND octet_length(payee_kpp_103) IN (9) AND kbk_104 IS NOT NULL AND kbk_104 ~ '^[0-9]+$' AND octet_length(kbk_104) IN (20)
          AND payer_kpp_102 IS NOT NULL AND municipality_105 IS NOT NULL AND uin_22 IS NOT NULL AND (
          (order_kind IN ('BUDGET_ENP_58N','BUDGET_THIRD_PARTY_ENP') AND payer_status_101 = '01'
            AND payer_kpp_102 = '0' AND municipality_105 = '0'
            AND (uin_22 = '0' OR (order_kind = 'BUDGET_ENP_58N' AND (uin_22 IS NOT NULL AND uin_22 ~ '^[0-9]+$' AND octet_length(uin_22) IN (20,25) AND substr(purpose_24,1,5+length(uin_22)) = 'ИГК ' || uin_22 || ' '))))
          OR ((payer_kpp_102 = '0' OR (payer_kpp_102 IS NOT NULL AND payer_kpp_102 ~ '^[0-9]+$' AND octet_length(payer_kpp_102) IN (9) AND payer_kpp_102 <> '000000000'))
            AND municipality_105 IS NOT NULL AND municipality_105 ~ '^[0-9]+$' AND octet_length(municipality_105) IN (8) AND municipality_105 <> '00000000' AND (
            (order_kind = 'BUDGET_SFR_TRAUMA_6911' AND payer_status_101 = '08' AND uin_22 = '0')
            OR (order_kind IN ('BUDGET_OTHER_UIN','FSSP_GARNISHMENT') AND payer_status_101 IN ('01','08','19')
              AND ((uin_22 = '0' AND coalesce(order_jcs::jsonb ->> 'primaryCourtOrderId','') = id) OR (uin_22 IS NOT NULL AND uin_22 ~ '^[0-9]+$' AND octet_length(uin_22) IN (20,25) AND uin_22 NOT IN ('00000000000000000000','0000000000000000000000000')))))))))),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'bnk_payment_order_58n', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_payment_order_58n_trunc ON public.bnk_payment_order_58n;
CREATE TRIGGER trg_worm_bnk_payment_order_58n_trunc BEFORE TRUNCATE ON public.bnk_payment_order_58n FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_acquiring_batch (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    settlement_date TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(settlement_date)),
    settlement_tx_id TEXT COLLATE "C" CHECK ((settlement_tx_id IS NULL OR (settlement_tx_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    journal_entry_id TEXT COLLATE "C" CHECK ((journal_entry_id IS NULL OR (journal_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    status TEXT COLLATE "C" NOT NULL CHECK (status IN ('REGISTERED','RECONCILED','SUBSET_SUM_PROVISIONAL','DISCREPANCY_HOLD')),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    gross_minor BIGINT NOT NULL CHECK (gross_minor BETWEEN 0 AND 999999999999999),
    net_minor BIGINT NOT NULL CHECK (net_minor BETWEEN 0 AND 999999999999999),
    fee_gross_minor BIGINT NOT NULL CHECK (fee_gross_minor BETWEEN 0 AND 999999999999999),
    fee_net_minor BIGINT NOT NULL CHECK (fee_net_minor BETWEEN 0 AND 999999999999999),
    fee_vat_minor BIGINT NOT NULL CHECK (fee_vat_minor BETWEEN 0 AND 999999999999999),
    refunds_minor BIGINT NOT NULL DEFAULT 0,
    chargebacks_minor BIGINT NOT NULL DEFAULT 0,
    representments_minor BIGINT NOT NULL DEFAULT 0,
    reserve_hold_minor BIGINT NOT NULL DEFAULT 0,
    reserve_release_minor BIGINT NOT NULL DEFAULT 0,
    carry_in_minor BIGINT NOT NULL DEFAULT 0,
    carry_out_minor BIGINT NOT NULL DEFAULT 0,
    fee_entry_id TEXT COLLATE "C" CHECK ((fee_entry_id IS NULL OR (fee_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    registry_hash TEXT COLLATE "C",
    channel_kind TEXT COLLATE "C" CHECK (channel_kind IN ('CARD','SBP_NSPK_EXEMPT','SBP_PSP','BNPL','DIGITAL','MIXED')),
    fee_upd_invoice_id TEXT COLLATE "C" CHECK ((fee_upd_invoice_id IS NULL OR (fee_upd_invoice_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    carry_from_id TEXT COLLATE "C" CHECK ((carry_from_id IS NULL OR (carry_from_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, settlement_tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (status <> 'RECONCILED' OR settlement_tx_id IS NOT NULL),
    FOREIGN KEY (org_id, fee_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (refunds_minor >= 0 AND chargebacks_minor >= 0 AND representments_minor >= 0 AND reserve_hold_minor >= 0 AND reserve_release_minor >= 0),
    CHECK (gross_minor - refunds_minor - chargebacks_minor + representments_minor - reserve_hold_minor + reserve_release_minor + carry_in_minor - carry_out_minor - fee_gross_minor = net_minor),
    CHECK (carry_out_minor >= 0 OR net_minor = 0),
    CHECK (channel_kind <> 'SBP_NSPK_EXEMPT' OR fee_vat_minor = 0),
    CHECK (refunds_minor <= 999999999999999 AND chargebacks_minor <= 999999999999999 AND representments_minor <= 999999999999999 AND reserve_hold_minor <= 999999999999999 AND reserve_release_minor <= 999999999999999 AND carry_in_minor BETWEEN -999999999999999 AND 999999999999999 AND carry_out_minor BETWEEN -999999999999999 AND 999999999999999),
    FOREIGN KEY (org_id, fee_upd_invoice_id) REFERENCES ru_vat_invoice (org_id, id),
    CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_settlement_uq ON public.bnk_acquiring_batch (org_id, settlement_tx_id);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_carry_uq ON public.bnk_acquiring_batch (org_id, carry_from_id);
CALL axioma.install_paired_force_rls('public', 'bnk_acquiring_batch', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_acquiring_batch_trunc ON public.bnk_acquiring_batch;
CREATE TRIGGER trg_worm_bnk_acquiring_batch_trunc BEFORE TRUNCATE ON public.bnk_acquiring_batch FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_acquiring_receipt (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    shift_id TEXT COLLATE "C" NOT NULL CHECK (shift_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    closed_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(closed_on)),
    currency_code TEXT COLLATE "C" NOT NULL,
    gross_minor BIGINT NOT NULL CHECK (gross_minor > 0),
    expected_minor BIGINT NOT NULL CHECK (expected_minor BETWEEN 0 AND gross_minor),
    network_id TEXT COLLATE "C",
    batch_id TEXT COLLATE "C" CHECK ((batch_id IS NULL OR (batch_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    evidence_jcs TEXT COLLATE "C" CHECK ((evidence_jcs IS NULL OR ((evidence_jcs::jsonb IS NOT NULL)))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id),
    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_receipt_ref_uq ON public.bnk_acquiring_receipt (org_id, account_id, network_id);
CALL axioma.install_paired_force_rls('public', 'bnk_acquiring_receipt', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_acquiring_receipt_trunc ON public.bnk_acquiring_receipt;
CREATE TRIGGER trg_worm_bnk_acquiring_receipt_trunc BEFORE TRUNCATE ON public.bnk_acquiring_receipt FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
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
    evidence_jcs TEXT COLLATE "C" CHECK ((evidence_jcs IS NULL OR ((evidence_jcs::jsonb IS NOT NULL)))),
    fee_document_id TEXT COLLATE "C" CHECK ((fee_document_id IS NULL OR (fee_document_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    filing_unit_id TEXT COLLATE "C" CHECK ((filing_unit_id IS NULL OR (filing_unit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    receipt_id TEXT COLLATE "C" CHECK ((receipt_id IS NULL OR (receipt_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id) ON DELETE RESTRICT,
    CHECK (NOT is_sbp OR fee_vat_minor = 0),
    CHECK (gross_minor = net_minor + fee_gross_minor),
    FOREIGN KEY (org_id, receipt_id) REFERENCES bnk_acquiring_receipt (org_id, id),
    FOREIGN KEY (org_id, fee_document_id) REFERENCES doc_header (org_id, id),
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id),
    CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_batch_slip_uq ON public.bnk_acquiring_slip (org_id, batch_id, provider_slip_id);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_claim_uq ON public.bnk_acquiring_slip (org_id, receipt_id);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_fee_doc_uq ON public.bnk_acquiring_slip (org_id, fee_document_id);
CALL axioma.install_paired_force_rls('public', 'bnk_acquiring_slip', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_acquiring_slip_trunc ON public.bnk_acquiring_slip;
CREATE TRIGGER trg_worm_bnk_acquiring_slip_trunc BEFORE TRUNCATE ON public.bnk_acquiring_slip FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.trs_bdds_limit (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    limit_minor BIGINT NOT NULL CHECK (limit_minor BETWEEN 0 AND 999999999999999),
    reserved_minor BIGINT NOT NULL CHECK (reserved_minor BETWEEN 0 AND 999999999999999),
    consumed_minor BIGINT NOT NULL CHECK (consumed_minor BETWEEN 0 AND 999999999999999),
    policy TEXT COLLATE "C" NOT NULL CHECK (policy IN ('SIGNAL','BLOCKING_ESCALATE')),
    PRIMARY KEY (org_id, id),
    CHECK (reserved_minor + consumed_minor <= 999999999999999),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'trs_bdds_limit', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_trs_bdds_limit_trunc ON public.trs_bdds_limit;
CREATE TRIGGER trg_worm_trs_bdds_limit_trunc BEFORE TRUNCATE ON public.trs_bdds_limit FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.trs_payment_request (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    limit_id TEXT COLLATE "C" NOT NULL CHECK (limit_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    payer_account_id TEXT COLLATE "C" NOT NULL CHECK (payer_account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    payee_id TEXT COLLATE "C" NOT NULL CHECK (payee_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    initiator_principal_id TEXT COLLATE "C" NOT NULL CHECK (initiator_principal_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    payee_account TEXT COLLATE "C" NOT NULL,
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    earmarked_contract TEXT COLLATE "C" CHECK ((earmarked_contract IS NULL OR (earmarked_contract ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    planned_day TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(planned_day)),
    statutory_priority_21 BIGINT NOT NULL CHECK (statutory_priority_21 BETWEEN 1 AND 5),
    priority_bucket BIGINT NOT NULL CHECK (priority_bucket BETWEEN 0 AND 255),
    amount_minor BIGINT NOT NULL CHECK (amount_minor BETWEEN 1 AND 999999999999999),
    settled_rows_jcs TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK ((settled_rows_jcs::jsonb IS NOT NULL)),
    paid_minor BIGINT NOT NULL CHECK (paid_minor BETWEEN 0 AND amount_minor),
    state TEXT COLLATE "C" NOT NULL CHECK (state IN ('DRAFT','BEC_HOLD','ESCALATED_CFO','APPROVED_IN_CALENDAR','PARTIALLY_PAID','PAID','CANCELLED')),
    bec_quarantine_hold BIGINT NOT NULL DEFAULT 0 CHECK (bec_quarantine_hold IN (0,1)),
    PRIMARY KEY (org_id, id),
    CHECK ((bec_quarantine_hold = 1) = (state = 'BEC_HOLD')),
    CHECK (substr(id, 1, 4) = 'pay_'),
    CHECK ((state = 'PAID') = (paid_minor = amount_minor)),
    CHECK (state = 'CANCELLED' OR (state = 'PARTIALLY_PAID') = (paid_minor > 0 AND paid_minor < amount_minor)),
    FOREIGN KEY (org_id, limit_id) REFERENCES trs_bdds_limit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payer_account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payee_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'trs_payment_request', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_trs_payment_request_trunc ON public.trs_payment_request;
CREATE TRIGGER trg_worm_trs_payment_request_trunc BEFORE TRUNCATE ON public.trs_payment_request FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.trs_financial_contract (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    account_id TEXT COLLATE "C" NOT NULL CHECK (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    contract_kind TEXT COLLATE "C" NOT NULL CHECK (contract_kind IN ('TERM_LOAN','CREDIT_LINE','OVERDRAFT','LEASING_FSBU25','DEPOSIT_CALLABLE','DEPOSIT_IRREVOCABLE','INTERCOMPANY_LOAN')),
    side TEXT COLLATE "C" NOT NULL CHECK (side IN ('LENDER','BORROWER')),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    principal_minor BIGINT NOT NULL CHECK (principal_minor BETWEEN 1 AND 999999999999999),
    start_day TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(start_day)),
    maturity_day TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(maturity_day) AND maturity_day > start_day),
    rate_nano BIGINT NOT NULL CHECK (rate_nano >= 0),
    day_basis BIGINT NOT NULL CHECK (day_basis BETWEEN 1 AND 65535),
    rounding_mode TEXT COLLATE "C" NOT NULL CHECK (rounding_mode IN ('HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'trs_financial_contract', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_trs_financial_contract_trunc ON public.trs_financial_contract;
CREATE TRIGGER trg_worm_trs_financial_contract_trunc BEFORE TRUNCATE ON public.trs_financial_contract FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.trs_contract_schedule (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    contract_id TEXT COLLATE "C" NOT NULL CHECK (contract_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    due_day TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(due_day)),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    principal_minor BIGINT NOT NULL CHECK (principal_minor BETWEEN 0 AND 999999999999999),
    interest_minor BIGINT NOT NULL CHECK (interest_minor BETWEEN 0 AND 999999999999999),
    request_id TEXT COLLATE "C" CHECK ((request_id IS NULL OR (request_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, contract_id) REFERENCES trs_financial_contract (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, request_id) REFERENCES trs_payment_request (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS trs_contract_schedule_day_uq ON public.trs_contract_schedule (org_id, contract_id, due_day);
CALL axioma.install_paired_force_rls('public', 'trs_contract_schedule', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_trs_contract_schedule_trunc ON public.trs_contract_schedule;
CREATE TRIGGER trg_worm_trs_contract_schedule_trunc BEFORE TRUNCATE ON public.trs_contract_schedule FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.trs_cash_forecast_snap (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    as_of_day TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(as_of_day)),
    horizon_days BIGINT NOT NULL CHECK (horizon_days IN (30, 90)),
    currency_code TEXT COLLATE "C" NOT NULL CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    free_cash_b0_minor BIGINT NOT NULL,
    ens_upcoming_reserve_minor BIGINT NOT NULL CHECK (ens_upcoming_reserve_minor >= 0),
    min_balance_p10_minor BIGINT NOT NULL,
    min_balance_p50_minor BIGINT NOT NULL,
    min_balance_p90_minor BIGINT NOT NULL,
    first_gap_p10_day TEXT COLLATE "C" CHECK ((first_gap_p10_day IS NULL OR (axioma.is_valid_iso_date(first_gap_p10_day)))),
    first_gap_p50_day TEXT COLLATE "C" CHECK ((first_gap_p50_day IS NULL OR (axioma.is_valid_iso_date(first_gap_p50_day)))),
    first_gap_p90_day TEXT COLLATE "C" CHECK ((first_gap_p90_day IS NULL OR (axioma.is_valid_iso_date(first_gap_p90_day)))),
    daily_series_jcs TEXT COLLATE "C" NOT NULL CHECK ((daily_series_jcs::jsonb IS NOT NULL)),
    narrative_summary_ru TEXT COLLATE "C" NOT NULL,
    drilldown_trace_jcs TEXT COLLATE "C" NOT NULL CHECK ((drilldown_trace_jcs::jsonb IS NOT NULL)),
    gap_cover_plan_jcs TEXT COLLATE "C" NOT NULL CHECK ((gap_cover_plan_jcs::jsonb IS NOT NULL)),
    PRIMARY KEY (org_id, id),
    CHECK (min_balance_p10_minor <= min_balance_p50_minor AND min_balance_p50_minor <= min_balance_p90_minor),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'trs_cash_forecast_snap', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_trs_cash_forecast_snap ON public.trs_cash_forecast_snap;
CREATE TRIGGER trg_worm_trs_cash_forecast_snap BEFORE UPDATE OR DELETE ON public.trs_cash_forecast_snap FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_trs_cash_forecast_snap_stmt ON public.trs_cash_forecast_snap;
CREATE TRIGGER trg_worm_trs_cash_forecast_snap_stmt BEFORE UPDATE OR DELETE ON public.trs_cash_forecast_snap FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_trs_cash_forecast_snap_trunc ON public.trs_cash_forecast_snap;
CREATE TRIGGER trg_worm_trs_cash_forecast_snap_trunc BEFORE TRUNCATE ON public.trs_cash_forecast_snap FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.trs_budget_scope (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    direction_id TEXT COLLATE "C" NOT NULL CHECK (direction_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    article_id TEXT COLLATE "C" NOT NULL CHECK (article_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    period_month TEXT COLLATE "C" NOT NULL CHECK (length(period_month) = 7),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,id) REFERENCES trs_bdds_limit(org_id,id),
    FOREIGN KEY (org_id,direction_id) REFERENCES ref_direction(org_id,id),
    FOREIGN KEY (org_id,article_id) REFERENCES ref_article(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS trs_budget_scope_uq ON public.trs_budget_scope (org_id, direction_id, article_id, period_month);
CALL axioma.install_paired_force_rls('public', 'trs_budget_scope', 'org_id', 'direction_id', NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_trs_budget_scope ON public.trs_budget_scope;
CREATE TRIGGER trg_worm_trs_budget_scope BEFORE UPDATE OR DELETE ON public.trs_budget_scope FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_trs_budget_scope_stmt ON public.trs_budget_scope;
CREATE TRIGGER trg_worm_trs_budget_scope_stmt BEFORE UPDATE OR DELETE ON public.trs_budget_scope FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_trs_budget_scope_trunc ON public.trs_budget_scope;
CREATE TRIGGER trg_worm_trs_budget_scope_trunc BEFORE TRUNCATE ON public.trs_budget_scope FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.trs_payment_instruction (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    form_jcs TEXT COLLATE "C" NOT NULL CHECK ((form_jcs::jsonb IS NOT NULL)),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,id) REFERENCES trs_payment_request(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'trs_payment_instruction', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_trs_payment_instruction ON public.trs_payment_instruction;
CREATE TRIGGER trg_worm_trs_payment_instruction BEFORE UPDATE OR DELETE ON public.trs_payment_instruction FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_trs_payment_instruction_stmt ON public.trs_payment_instruction;
CREATE TRIGGER trg_worm_trs_payment_instruction_stmt BEFORE UPDATE OR DELETE ON public.trs_payment_instruction FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_trs_payment_instruction_trunc ON public.trs_payment_instruction;
CREATE TRIGGER trg_worm_trs_payment_instruction_trunc BEFORE TRUNCATE ON public.trs_payment_instruction FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
-- Install after the instruction table. The scope inherits direction and article
-- policies. Limits are inserted before their immutable scope in the same TX.
DROP POLICY IF EXISTS treasury_article ON public.trs_budget_scope;
CREATE POLICY treasury_article ON public.trs_budget_scope AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.ref_article a
        WHERE a.org_id = trs_budget_scope.org_id AND a.id = trs_budget_scope.article_id));

DROP POLICY IF EXISTS treasury_read ON public.trs_bdds_limit;
CREATE POLICY treasury_read ON public.trs_bdds_limit AS RESTRICTIVE FOR SELECT TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_bdds_limit.org_id AND s.id = trs_bdds_limit.id));
DROP POLICY IF EXISTS treasury_write ON public.trs_bdds_limit;
CREATE POLICY treasury_write ON public.trs_bdds_limit AS RESTRICTIVE FOR UPDATE TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_bdds_limit.org_id AND s.id = trs_bdds_limit.id));

DROP POLICY IF EXISTS treasury_scope ON public.trs_payment_request;
CREATE POLICY treasury_scope ON public.trs_payment_request AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_payment_request.org_id AND s.id = trs_payment_request.limit_id));
DROP POLICY IF EXISTS treasury_request ON public.trs_payment_instruction;
CREATE POLICY treasury_request ON public.trs_payment_instruction AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_payment_request p
        WHERE p.org_id = trs_payment_instruction.org_id AND p.id = trs_payment_instruction.id));
CREATE TABLE IF NOT EXISTS public.procurement_contract (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tenant_id TEXT COLLATE "C" NOT NULL CHECK (tenant_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    local_contract_id TEXT COLLATE "C" NOT NULL CHECK (local_contract_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    external_uuid TEXT COLLATE "C" NOT NULL,
    regime TEXT COLLATE "C" NOT NULL CHECK (regime IN ('44FZ','223FZ','275FZ')),
    mode TEXT COLLATE "C" NOT NULL CHECK (mode IN ('TREASURY_LS_44FZ','BANK_SUPPORT_223FZ','SPECIAL_55_IGK_275FZ')),
    role TEXT COLLATE "C" NOT NULL CHECK (role IN ('HEAD_CONTRACTOR','SUBCONTRACTOR_BUYER','SUBCONTRACTOR_SUPPLIER')),
    registry_number TEXT COLLATE "C" NOT NULL,
    igk_code TEXT COLLATE "C" NOT NULL,
    account_id TEXT COLLATE "C" CHECK ((account_id IS NULL OR (account_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    currency_code TEXT COLLATE "C" NOT NULL DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    contract_total_minor BIGINT NOT NULL CHECK (contract_total_minor >= 0),
    advance_target_minor BIGINT NOT NULL CHECK (advance_target_minor BETWEEN 0 AND contract_total_minor),
    bid_security_minor BIGINT NOT NULL CHECK (bid_security_minor >= 0),
    confirmed_profit_minor BIGINT NOT NULL DEFAULT 0 CHECK (confirmed_profit_minor BETWEEN 0 AND contract_total_minor),
    allowlist_jcs TEXT COLLATE "C" NOT NULL CHECK ((allowlist_jcs::jsonb IS NOT NULL)),
    effective_on TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(effective_on)),
    accepted_on TEXT COLLATE "C" CHECK ((accepted_on IS NULL OR (axioma.is_valid_iso_date(accepted_on)))),
    updated_at_ms BIGINT NOT NULL,
    status TEXT COLLATE "C" NOT NULL CHECK (status IN ('BID_LOCKED','ACTIVE_EXECUTION','EIS_ACCEPTED','CLOSED')),
    PRIMARY KEY (org_id, id),
    CHECK (igk_code ~ '^([0-9]{20}|[0-9]{25})$'),
    CHECK (substr(id,1,4)='ext_' AND (status='BID_LOCKED' OR account_id IS NOT NULL)),
    FOREIGN KEY (org_id,id) REFERENCES ext_identity_link(org_id,id),
    FOREIGN KEY (org_id,local_contract_id) REFERENCES cat_contract(org_id,id),
    FOREIGN KEY (org_id,account_id) REFERENCES bnk_account(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS procurement_external_uuid_uq ON public.procurement_contract (org_id, external_uuid);
CREATE UNIQUE INDEX IF NOT EXISTS procurement_local_contract_uq ON public.procurement_contract (org_id, local_contract_id);
CREATE INDEX IF NOT EXISTS procurement_igk_role_idx ON public.procurement_contract (org_id, igk_code, role);
CREATE INDEX IF NOT EXISTS procurement_account_idx ON public.procurement_contract (org_id, account_id);
CALL axioma.install_paired_force_rls('public', 'procurement_contract', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_procurement_contract_trunc ON public.procurement_contract;
CREATE TRIGGER trg_worm_procurement_contract_trunc BEFORE TRUNCATE ON public.procurement_contract FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.procurement_event_log (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    contract_id TEXT COLLATE "C" NOT NULL CHECK (contract_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    event_kind TEXT COLLATE "C" NOT NULL CHECK (event_kind IN ('BID_SECURITY_LOCKED','CONTRACT_AWARDED','EIS_ACCEPTANCE_SIGNED')),
    digest TEXT COLLATE "C" NOT NULL CHECK (length(digest)=64),
    recorded_at_ms BIGINT NOT NULL,
    result_jcs TEXT COLLATE "C" NOT NULL CHECK ((result_jcs::jsonb IS NOT NULL)),
    posting_entry_id TEXT COLLATE "C" CHECK ((posting_entry_id IS NULL OR (posting_entry_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,contract_id) REFERENCES procurement_contract(org_id,id),
    FOREIGN KEY (org_id,posting_entry_id) REFERENCES fin_journal_entry(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS procurement_digest_uq ON public.procurement_event_log (org_id, digest);
CREATE UNIQUE INDEX IF NOT EXISTS procurement_milestone_uq ON public.procurement_event_log (org_id, contract_id, event_kind);
CALL axioma.install_paired_force_rls('public', 'procurement_event_log', 'org_id', NULL, NULL, true, false, false);
DROP TRIGGER IF EXISTS trg_worm_procurement_event_log ON public.procurement_event_log;
CREATE TRIGGER trg_worm_procurement_event_log BEFORE UPDATE OR DELETE ON public.procurement_event_log FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_procurement_event_log_stmt ON public.procurement_event_log;
CREATE TRIGGER trg_worm_procurement_event_log_stmt BEFORE UPDATE OR DELETE ON public.procurement_event_log FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_procurement_event_log_trunc ON public.procurement_event_log;
CREATE TRIGGER trg_worm_procurement_event_log_trunc BEFORE TRUNCATE ON public.procurement_event_log FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.treasury_shield_incident (
    id TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id TEXT COLLATE "C" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    statement_tx_id TEXT COLLATE "C" NOT NULL CHECK (statement_tx_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    reason TEXT COLLATE "C" NOT NULL,
    category TEXT COLLATE "C" NOT NULL CHECK (category='IGK_EXTERNAL_VIOLATION'),
    status TEXT COLLATE "C" NOT NULL CHECK (status IN ('OPEN','RESOLVED')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,statement_tx_id) REFERENCES bnk_statement_tx(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX IF NOT EXISTS treasury_shield_tx_uq ON public.treasury_shield_incident (org_id, statement_tx_id);
CALL axioma.install_paired_force_rls('public', 'treasury_shield_incident', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_treasury_shield_incident_trunc ON public.treasury_shield_incident;
CREATE TRIGGER trg_worm_treasury_shield_incident_trunc BEFORE TRUNCATE ON public.treasury_shield_incident FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
