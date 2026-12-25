CREATE TABLE IF NOT EXISTS bnk_connection (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    igk_contract_id TEXT COLLATE BINARY CHECK ((igk_contract_id IS NULL OR (length(igk_contract_id) BETWEEN 30 AND 31))),
    provider_code TEXT NOT NULL COLLATE BINARY CHECK (length(trim(provider_code)) > 0),
    proxyma_secret_ref TEXT NOT NULL COLLATE BINARY CHECK (length(trim(proxyma_secret_ref)) > 0),
    expires_at_ms INTEGER NOT NULL DEFAULT 0,
    refresh_pending INTEGER NOT NULL DEFAULT 0 CHECK (refresh_pending IN (0,1)),
    token_generation INTEGER NOT NULL DEFAULT 0 CHECK (token_generation >= 0),
    fencing_token_seq INTEGER NOT NULL DEFAULT 0 CHECK (fencing_token_seq >= 0),
    refresh_job_id TEXT COLLATE BINARY CHECK ((refresh_job_id IS NULL OR (length(refresh_job_id) BETWEEN 30 AND 31 AND instr(refresh_job_id, char(0)) = 0 AND (refresh_job_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR refresh_job_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(refresh_job_id, -27, 1) = '_' AND substr(refresh_job_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    refresh_lease_until_ms INTEGER CHECK ((refresh_job_id IS NULL AND refresh_lease_until_ms IS NULL) OR (refresh_pending = 1 AND refresh_job_id IS NOT NULL AND refresh_lease_until_ms IS NOT NULL AND refresh_lease_until_ms > 0)),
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
    dispatch_fence INTEGER NOT NULL DEFAULT 0 CHECK (dispatch_fence >= 0),
    dispatch_until_ms INTEGER NOT NULL DEFAULT 0 CHECK (dispatch_until_ms >= 0),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, connection_id) REFERENCES bnk_connection (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_sync_request_uq ON bnk_sync_job (org_id, request_key);
CREATE TABLE IF NOT EXISTS bnk_draft_handoff_state (
    org_id TEXT PRIMARY KEY COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    state_jcs TEXT NOT NULL COLLATE BINARY CHECK (json_valid(state_jcs) = 1),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TABLE IF NOT EXISTS bnk_provider_quota (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    provider_code TEXT NOT NULL COLLATE BINARY,
    next_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_provider_quota_uq ON bnk_provider_quota (org_id, provider_code);
CREATE TABLE IF NOT EXISTS bnk_statement_import (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31),
    source_sha256 TEXT NOT NULL COLLATE BINARY CHECK (length(source_sha256) = 64),
    period_start TEXT NOT NULL COLLATE BINARY CHECK (length(period_start) = 10 AND date(period_start, '+0 days') IS period_start),
    period_end TEXT NOT NULL COLLATE BINARY CHECK (length(period_end) = 10 AND date(period_end, '+0 days') IS period_end AND period_end >= period_start),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_import_source_uq ON bnk_statement_import (org_id, account_id, source_sha256);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_import_account_id_uq ON bnk_statement_import (org_id, account_id, id);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_bnk_statement_import_upd BEFORE UPDATE ON bnk_statement_import BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_bnk_statement_import_del BEFORE DELETE ON bnk_statement_import BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS bnk_statement_tx (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31),
    import_id TEXT NOT NULL COLLATE BINARY CHECK (length(import_id) BETWEEN 30 AND 31),
    booking_date TEXT NOT NULL COLLATE BINARY CHECK (length(booking_date) = 10 AND date(booking_date, '+0 days') IS booking_date),
    amount_minor INTEGER NOT NULL CHECK (amount_minor BETWEEN 0 AND 999999999999999),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    is_credit INTEGER NOT NULL CHECK (is_credit IN (0, 1)),
    provider_tx_id TEXT COLLATE BINARY,
    provider_tx_id_mutable INTEGER NOT NULL CHECK (provider_tx_id_mutable IN (0, 1)),
    rrn TEXT COLLATE BINARY,
    sbp_trx_id TEXT COLLATE BINARY,
    settled_rail TEXT COLLATE BINARY,
    econ_fp_sha256 TEXT NOT NULL COLLATE BINARY CHECK (length(econ_fp_sha256) = 64),
    occurrence_seq INTEGER NOT NULL CHECK (occurrence_seq >= 0),
    dedup_slot_key TEXT NOT NULL COLLATE BINARY,
    status TEXT NOT NULL COLLATE BINARY CHECK (status IN ('PENDING_HOLD','POSTED_SETTLED','EXPIRED_HOLD')),
    journal_entry_id TEXT COLLATE BINARY CHECK ((journal_entry_id IS NULL OR (length(journal_entry_id) BETWEEN 30 AND 31))),
    counterparty_name TEXT NOT NULL COLLATE BINARY,
    counterparty_inn TEXT NOT NULL COLLATE BINARY,
    purpose TEXT NOT NULL COLLATE BINARY,
    purpose_taint_source TEXT NOT NULL COLLATE BINARY DEFAULT 'BANK_MEMO' CHECK (purpose_taint_source = 'BANK_MEMO'),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_id, import_id) REFERENCES bnk_statement_import (org_id, account_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CONSTRAINT "INV-BNK-02" CHECK (status = 'POSTED_SETTLED' OR journal_entry_id IS NULL),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_tx_provider_uq ON bnk_statement_tx (org_id, account_id, provider_tx_id) WHERE (provider_tx_id IS NOT NULL AND NOT provider_tx_id_mutable);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_tx_rail_uq ON bnk_statement_tx (org_id, account_id, sbp_trx_id) WHERE (sbp_trx_id IS NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_tx_slot_uq ON bnk_statement_tx (org_id, account_id, dedup_slot_key);
CREATE TABLE IF NOT EXISTS bnk_daily_balance (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31),
    balance_date TEXT NOT NULL COLLATE BINARY CHECK (length(balance_date) = 10 AND date(balance_date, '+0 days') IS balance_date),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    opening_minor INTEGER NOT NULL,
    inflow_minor INTEGER NOT NULL CHECK (inflow_minor >= 0),
    outflow_minor INTEGER NOT NULL CHECK (outflow_minor >= 0),
    closing_minor INTEGER NOT NULL,
    gl_closing_minor INTEGER NOT NULL,
    movement_variance_minor INTEGER NOT NULL,
    variance_minor INTEGER NOT NULL,
    status TEXT NOT NULL COLLATE BINARY CHECK (status IN ('RECONCILED','GAP_DETECTED')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    CHECK ((status = 'RECONCILED') = (variance_minor = 0 AND movement_variance_minor = 0)),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_daily_date_uq ON bnk_daily_balance (org_id, account_id, balance_date, currency_code);
CREATE TABLE IF NOT EXISTS bnk_cat_rule (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    rule_code TEXT NOT NULL COLLATE BINARY,
    priority INTEGER NOT NULL CHECK (priority IN (10,20,30,40,50,60)),
    predicate_jcs TEXT NOT NULL CHECK (json_valid(predicate_jcs) = 1),
    account_code TEXT NOT NULL COLLATE BINARY,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_cat_rule_code_uq ON bnk_cat_rule (org_id, rule_code);
CREATE TABLE IF NOT EXISTS bnk_payment_order_58n (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31 AND instr(id, char(0)) = 0 AND (id GLOB '[a-z][a-z][a-z]_[0-7]*' OR id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(id, -27, 1) = '_' AND substr(id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31 AND instr(org_id, char(0)) = 0 AND (org_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR org_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(org_id, -27, 1) = '_' AND substr(org_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31 AND instr(account_id, char(0)) = 0 AND (account_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR account_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(account_id, -27, 1) = '_' AND substr(account_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    payee_party_id TEXT NOT NULL COLLATE BINARY CHECK (length(payee_party_id) BETWEEN 30 AND 31 AND instr(payee_party_id, char(0)) = 0 AND (payee_party_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR payee_party_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(payee_party_id, -27, 1) = '_' AND substr(payee_party_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    order_kind TEXT NOT NULL COLLATE BINARY,
    document_number TEXT NOT NULL COLLATE BINARY CHECK (length(trim(document_number)) > 0),
    document_date TEXT NOT NULL COLLATE BINARY CHECK (length(document_date) = 10 AND date(document_date, '+0 days') IS document_date),
    amount_minor INTEGER NOT NULL CHECK (amount_minor BETWEEN 1 AND 999999999999999),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    state TEXT NOT NULL COLLATE BINARY CHECK (state IN ('DRAFT', 'VALIDATED', 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK')),
    purpose_24 TEXT NOT NULL COLLATE BINARY CHECK (length(trim(purpose_24)) > 0),
    payee_account TEXT NOT NULL COLLATE BINARY CHECK (length(payee_account) = 20),
    payee_bic TEXT NOT NULL COLLATE BINARY CHECK (length(payee_bic) = 9),
    payer_status_101 TEXT COLLATE BINARY,
    payer_kpp_102 TEXT COLLATE BINARY,
    payee_kpp_103 TEXT COLLATE BINARY,
    kbk_104 TEXT COLLATE BINARY,
    municipality_105 TEXT COLLATE BINARY,
    uin_22 TEXT COLLATE BINARY,
    order_jcs TEXT NOT NULL CHECK (json_valid(order_jcs) = 1),
    external_draft_id TEXT COLLATE BINARY,
    bank_signoff_url TEXT COLLATE BINARY,
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    CHECK (state <> 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK' OR (external_draft_id IS NOT NULL AND bank_signoff_url IS NOT NULL)),
    CHECK (substr(id, 1, 4) = 'pay_'),
    CONSTRAINT payment_requisites CHECK (
        length(CAST(payee_account AS BLOB)) = 20 AND substr(payee_account,1,5) NOT GLOB '*[^0-9]*' AND substr(payee_account,6,1) GLOB '[0-9ABCEHKMPTX]' AND substr(payee_account,7) NOT GLOB '*[^0-9]*' AND instr(purpose_24,char(0)) = 0 AND payee_bic IS NOT NULL AND payee_bic NOT GLOB '*[^0-9]*' AND length(payee_bic) = length(CAST(payee_bic AS BLOB)) AND length(payee_bic) IN (9) AND document_number IS NOT NULL AND document_number NOT GLOB '*[^0-9]*' AND length(document_number) = length(CAST(document_number AS BLOB)) AND length(document_number) IN (1,2,3,4,5,6) AND document_number NOT LIKE '%000'
        AND length(purpose_24) BETWEEN 1 AND 210 AND (
        (order_kind = 'COMMERCIAL' AND payer_status_101 IS NULL AND payer_kpp_102 IS NULL
          AND payee_kpp_103 IS NULL AND kbk_104 IS NULL AND municipality_105 IS NULL
          AND (uin_22 IS NULL OR uin_22 = '0' OR (uin_22 IS NOT NULL AND uin_22 NOT GLOB '*[^0-9]*' AND length(uin_22) = length(CAST(uin_22 AS BLOB)) AND length(uin_22) IN (20,25))))
        OR (payer_status_101 IS NOT NULL AND payer_status_101 NOT GLOB '*[^0-9]*' AND length(payer_status_101) = length(CAST(payer_status_101 AS BLOB)) AND length(payer_status_101) IN (2) AND payee_kpp_103 IS NOT NULL AND payee_kpp_103 NOT GLOB '*[^0-9]*' AND length(payee_kpp_103) = length(CAST(payee_kpp_103 AS BLOB)) AND length(payee_kpp_103) IN (9) AND kbk_104 IS NOT NULL AND kbk_104 NOT GLOB '*[^0-9]*' AND length(kbk_104) = length(CAST(kbk_104 AS BLOB)) AND length(kbk_104) IN (20)
          AND payer_kpp_102 IS NOT NULL AND municipality_105 IS NOT NULL AND uin_22 IS NOT NULL AND (
          (order_kind IN ('BUDGET_ENP_58N','BUDGET_THIRD_PARTY_ENP') AND payer_status_101 = '01'
            AND payer_kpp_102 = '0' AND municipality_105 = '0'
            AND (uin_22 = '0' OR (order_kind = 'BUDGET_ENP_58N' AND (uin_22 IS NOT NULL AND uin_22 NOT GLOB '*[^0-9]*' AND length(uin_22) = length(CAST(uin_22 AS BLOB)) AND length(uin_22) IN (20,25) AND substr(purpose_24,1,5+length(uin_22)) = 'ИГК ' || uin_22 || ' '))))
          OR ((payer_kpp_102 = '0' OR (payer_kpp_102 IS NOT NULL AND payer_kpp_102 NOT GLOB '*[^0-9]*' AND length(payer_kpp_102) = length(CAST(payer_kpp_102 AS BLOB)) AND length(payer_kpp_102) IN (9) AND payer_kpp_102 <> '000000000'))
            AND municipality_105 IS NOT NULL AND municipality_105 NOT GLOB '*[^0-9]*' AND length(municipality_105) = length(CAST(municipality_105 AS BLOB)) AND length(municipality_105) IN (8) AND municipality_105 <> '00000000' AND (
            (order_kind = 'BUDGET_SFR_TRAUMA_6911' AND payer_status_101 = '08' AND uin_22 = '0')
            OR (order_kind IN ('BUDGET_OTHER_UIN','FSSP_GARNISHMENT') AND payer_status_101 IN ('01','08','19')
              AND ((uin_22 = '0' AND coalesce(json_extract(order_jcs,'$.primaryCourtOrderId'),'') = id) OR (uin_22 IS NOT NULL AND uin_22 NOT GLOB '*[^0-9]*' AND length(uin_22) = length(CAST(uin_22 AS BLOB)) AND length(uin_22) IN (20,25) AND uin_22 NOT IN ('00000000000000000000','0000000000000000000000000')))))))))),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TABLE IF NOT EXISTS bnk_acquiring_batch (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31 AND instr(id, char(0)) = 0 AND (id GLOB '[a-z][a-z][a-z]_[0-7]*' OR id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(id, -27, 1) = '_' AND substr(id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31 AND instr(org_id, char(0)) = 0 AND (org_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR org_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(org_id, -27, 1) = '_' AND substr(org_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31 AND instr(account_id, char(0)) = 0 AND (account_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR account_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(account_id, -27, 1) = '_' AND substr(account_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    settlement_date TEXT NOT NULL COLLATE BINARY CHECK (length(settlement_date) = 10 AND date(settlement_date, '+0 days') IS settlement_date),
    settlement_tx_id TEXT COLLATE BINARY CHECK ((settlement_tx_id IS NULL OR (length(settlement_tx_id) BETWEEN 30 AND 31 AND instr(settlement_tx_id, char(0)) = 0 AND (settlement_tx_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR settlement_tx_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(settlement_tx_id, -27, 1) = '_' AND substr(settlement_tx_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    journal_entry_id TEXT COLLATE BINARY CHECK ((journal_entry_id IS NULL OR (length(journal_entry_id) BETWEEN 30 AND 31 AND instr(journal_entry_id, char(0)) = 0 AND (journal_entry_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR journal_entry_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(journal_entry_id, -27, 1) = '_' AND substr(journal_entry_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    status TEXT NOT NULL COLLATE BINARY CHECK (status IN ('REGISTERED','RECONCILED','SUBSET_SUM_PROVISIONAL','DISCREPANCY_HOLD')),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    gross_minor INTEGER NOT NULL CHECK (gross_minor BETWEEN 0 AND 999999999999999),
    net_minor INTEGER NOT NULL CHECK (net_minor BETWEEN 0 AND 999999999999999),
    fee_gross_minor INTEGER NOT NULL CHECK (fee_gross_minor BETWEEN 0 AND 999999999999999),
    fee_net_minor INTEGER NOT NULL CHECK (fee_net_minor BETWEEN 0 AND 999999999999999),
    fee_vat_minor INTEGER NOT NULL CHECK (fee_vat_minor BETWEEN 0 AND 999999999999999),
    refunds_minor INTEGER NOT NULL DEFAULT 0,
    chargebacks_minor INTEGER NOT NULL DEFAULT 0,
    representments_minor INTEGER NOT NULL DEFAULT 0,
    reserve_hold_minor INTEGER NOT NULL DEFAULT 0,
    reserve_release_minor INTEGER NOT NULL DEFAULT 0,
    carry_in_minor INTEGER NOT NULL DEFAULT 0,
    carry_out_minor INTEGER NOT NULL DEFAULT 0,
    fee_entry_id TEXT COLLATE BINARY CHECK ((fee_entry_id IS NULL OR (length(fee_entry_id) BETWEEN 30 AND 31 AND instr(fee_entry_id, char(0)) = 0 AND (fee_entry_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR fee_entry_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(fee_entry_id, -27, 1) = '_' AND substr(fee_entry_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    registry_hash TEXT COLLATE BINARY,
    channel_kind TEXT COLLATE BINARY CHECK (channel_kind IN ('CARD','SBP_NSPK_EXEMPT','SBP_PSP','BNPL','DIGITAL','MIXED')),
    fee_upd_invoice_id TEXT COLLATE BINARY CHECK ((fee_upd_invoice_id IS NULL OR (length(fee_upd_invoice_id) BETWEEN 30 AND 31 AND instr(fee_upd_invoice_id, char(0)) = 0 AND (fee_upd_invoice_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR fee_upd_invoice_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(fee_upd_invoice_id, -27, 1) = '_' AND substr(fee_upd_invoice_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    carry_from_id TEXT COLLATE BINARY CHECK ((carry_from_id IS NULL OR (length(carry_from_id) BETWEEN 30 AND 31 AND instr(carry_from_id, char(0)) = 0 AND (carry_from_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR carry_from_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(carry_from_id, -27, 1) = '_' AND substr(carry_from_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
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
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_settlement_uq ON bnk_acquiring_batch (org_id, settlement_tx_id);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_carry_uq ON bnk_acquiring_batch (org_id, carry_from_id);
CREATE TABLE IF NOT EXISTS bnk_acquiring_receipt (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31 AND instr(id, char(0)) = 0 AND (id GLOB '[a-z][a-z][a-z]_[0-7]*' OR id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(id, -27, 1) = '_' AND substr(id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31 AND instr(org_id, char(0)) = 0 AND (org_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR org_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(org_id, -27, 1) = '_' AND substr(org_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31 AND instr(account_id, char(0)) = 0 AND (account_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR account_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(account_id, -27, 1) = '_' AND substr(account_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    shift_id TEXT NOT NULL COLLATE BINARY CHECK (length(shift_id) BETWEEN 30 AND 31 AND instr(shift_id, char(0)) = 0 AND (shift_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR shift_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(shift_id, -27, 1) = '_' AND substr(shift_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    closed_on TEXT NOT NULL COLLATE BINARY CHECK (length(closed_on) = 10 AND date(closed_on, '+0 days') IS closed_on),
    currency_code TEXT NOT NULL COLLATE BINARY,
    gross_minor INTEGER NOT NULL CHECK (gross_minor > 0),
    expected_minor INTEGER NOT NULL CHECK (expected_minor BETWEEN 0 AND gross_minor),
    network_id TEXT COLLATE BINARY,
    batch_id TEXT COLLATE BINARY CHECK ((batch_id IS NULL OR (length(batch_id) BETWEEN 30 AND 31 AND instr(batch_id, char(0)) = 0 AND (batch_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR batch_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(batch_id, -27, 1) = '_' AND substr(batch_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    evidence_jcs TEXT CHECK ((evidence_jcs IS NULL OR (json_valid(evidence_jcs) = 1))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id),
    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_receipt_ref_uq ON bnk_acquiring_receipt (org_id, account_id, network_id);
CREATE TABLE IF NOT EXISTS bnk_acquiring_slip (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31 AND instr(id, char(0)) = 0 AND (id GLOB '[a-z][a-z][a-z]_[0-7]*' OR id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(id, -27, 1) = '_' AND substr(id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31 AND instr(org_id, char(0)) = 0 AND (org_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR org_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(org_id, -27, 1) = '_' AND substr(org_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    batch_id TEXT NOT NULL COLLATE BINARY CHECK (length(batch_id) BETWEEN 30 AND 31 AND instr(batch_id, char(0)) = 0 AND (batch_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR batch_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(batch_id, -27, 1) = '_' AND substr(batch_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    provider_slip_id TEXT NOT NULL COLLATE BINARY CHECK (length(trim(provider_slip_id)) > 0),
    is_sbp INTEGER NOT NULL CHECK (is_sbp IN (0, 1)),
    network_id TEXT COLLATE BINARY,
    rrn TEXT COLLATE BINARY,
    authorization_code TEXT COLLATE BINARY,
    terminal_id TEXT COLLATE BINARY,
    shift_ref TEXT COLLATE BINARY,
    gross_minor INTEGER NOT NULL CHECK (gross_minor BETWEEN 1 AND 999999999999999),
    net_minor INTEGER NOT NULL CHECK (net_minor BETWEEN 0 AND 999999999999999),
    fee_gross_minor INTEGER NOT NULL CHECK (fee_gross_minor BETWEEN 0 AND 999999999999999),
    fee_net_minor INTEGER NOT NULL CHECK (fee_net_minor BETWEEN 0 AND 999999999999999),
    fee_vat_minor INTEGER NOT NULL CHECK (fee_vat_minor BETWEEN 0 AND 999999999999999),
    evidence_jcs TEXT CHECK ((evidence_jcs IS NULL OR (json_valid(evidence_jcs) = 1))),
    fee_document_id TEXT COLLATE BINARY CHECK ((fee_document_id IS NULL OR (length(fee_document_id) BETWEEN 30 AND 31 AND instr(fee_document_id, char(0)) = 0 AND (fee_document_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR fee_document_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(fee_document_id, -27, 1) = '_' AND substr(fee_document_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    filing_unit_id TEXT COLLATE BINARY CHECK ((filing_unit_id IS NULL OR (length(filing_unit_id) BETWEEN 30 AND 31 AND instr(filing_unit_id, char(0)) = 0 AND (filing_unit_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR filing_unit_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(filing_unit_id, -27, 1) = '_' AND substr(filing_unit_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    receipt_id TEXT COLLATE BINARY CHECK ((receipt_id IS NULL OR (length(receipt_id) BETWEEN 30 AND 31 AND instr(receipt_id, char(0)) = 0 AND (receipt_id GLOB '[a-z][a-z][a-z]_[0-7]*' OR receipt_id GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr(receipt_id, -27, 1) = '_' AND substr(receipt_id, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, batch_id) REFERENCES bnk_acquiring_batch (org_id, id) ON DELETE RESTRICT,
    CHECK (NOT is_sbp OR fee_vat_minor = 0),
    CHECK (gross_minor = net_minor + fee_gross_minor),
    FOREIGN KEY (org_id, receipt_id) REFERENCES bnk_acquiring_receipt (org_id, id),
    FOREIGN KEY (org_id, fee_document_id) REFERENCES doc_header (org_id, id),
    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id),
    CHECK (fee_gross_minor = fee_net_minor + fee_vat_minor),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_batch_slip_uq ON bnk_acquiring_slip (org_id, batch_id, provider_slip_id);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_claim_uq ON bnk_acquiring_slip (org_id, receipt_id);
CREATE UNIQUE INDEX IF NOT EXISTS bnk_acquiring_fee_doc_uq ON bnk_acquiring_slip (org_id, fee_document_id);
CREATE TABLE IF NOT EXISTS trs_bdds_limit (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    limit_minor INTEGER NOT NULL CHECK (limit_minor BETWEEN 0 AND 999999999999999),
    reserved_minor INTEGER NOT NULL CHECK (reserved_minor BETWEEN 0 AND 999999999999999),
    consumed_minor INTEGER NOT NULL CHECK (consumed_minor BETWEEN 0 AND 999999999999999),
    policy TEXT NOT NULL COLLATE BINARY CHECK (policy IN ('SIGNAL','BLOCKING_ESCALATE')),
    PRIMARY KEY (org_id, id),
    CHECK (reserved_minor + consumed_minor <= 999999999999999),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TABLE IF NOT EXISTS trs_payment_request (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    limit_id TEXT NOT NULL COLLATE BINARY CHECK (length(limit_id) BETWEEN 30 AND 31),
    payer_account_id TEXT NOT NULL COLLATE BINARY CHECK (length(payer_account_id) BETWEEN 30 AND 31),
    payee_id TEXT NOT NULL COLLATE BINARY CHECK (length(payee_id) BETWEEN 30 AND 31),
    initiator_principal_id TEXT NOT NULL COLLATE BINARY CHECK (length(initiator_principal_id) BETWEEN 30 AND 31),
    payee_account TEXT NOT NULL COLLATE BINARY,
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    earmarked_contract TEXT COLLATE BINARY CHECK ((earmarked_contract IS NULL OR (length(earmarked_contract) BETWEEN 30 AND 31))),
    planned_day TEXT NOT NULL COLLATE BINARY CHECK (length(planned_day) = 10 AND date(planned_day, '+0 days') IS planned_day),
    statutory_priority_21 INTEGER NOT NULL CHECK (statutory_priority_21 BETWEEN 1 AND 5),
    priority_bucket INTEGER NOT NULL CHECK (priority_bucket BETWEEN 0 AND 255),
    amount_minor INTEGER NOT NULL CHECK (amount_minor BETWEEN 1 AND 999999999999999),
    settled_rows_jcs TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(settled_rows_jcs) = 1),
    paid_minor INTEGER NOT NULL CHECK (paid_minor BETWEEN 0 AND amount_minor),
    state TEXT NOT NULL COLLATE BINARY CHECK (state IN ('DRAFT','BEC_HOLD','ESCALATED_CFO','APPROVED_IN_CALENDAR','PARTIALLY_PAID','PAID','CANCELLED')),
    bec_quarantine_hold INTEGER NOT NULL DEFAULT 0 CHECK (bec_quarantine_hold IN (0,1)),
    PRIMARY KEY (org_id, id),
    CHECK ((bec_quarantine_hold = 1) = (state = 'BEC_HOLD')),
    CHECK (substr(id, 1, 4) = 'pay_'),
    CHECK ((state = 'PAID') = (paid_minor = amount_minor)),
    CHECK (state = 'CANCELLED' OR (state = 'PARTIALLY_PAID') = (paid_minor > 0 AND paid_minor < amount_minor)),
    FOREIGN KEY (org_id, limit_id) REFERENCES trs_bdds_limit (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payer_account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, payee_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TABLE IF NOT EXISTS trs_financial_contract (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    account_id TEXT NOT NULL COLLATE BINARY CHECK (length(account_id) BETWEEN 30 AND 31),
    contract_kind TEXT NOT NULL COLLATE BINARY CHECK (contract_kind IN ('TERM_LOAN','CREDIT_LINE','OVERDRAFT','LEASING_FSBU25','DEPOSIT_CALLABLE','DEPOSIT_IRREVOCABLE','INTERCOMPANY_LOAN')),
    side TEXT NOT NULL COLLATE BINARY CHECK (side IN ('LENDER','BORROWER')),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    principal_minor INTEGER NOT NULL CHECK (principal_minor BETWEEN 1 AND 999999999999999),
    start_day TEXT NOT NULL COLLATE BINARY CHECK (length(start_day) = 10 AND date(start_day, '+0 days') IS start_day),
    maturity_day TEXT NOT NULL COLLATE BINARY CHECK (length(maturity_day) = 10 AND date(maturity_day, '+0 days') IS maturity_day AND maturity_day > start_day),
    rate_nano INTEGER NOT NULL CHECK (rate_nano >= 0),
    day_basis INTEGER NOT NULL CHECK (day_basis BETWEEN 1 AND 65535),
    rounding_mode TEXT NOT NULL COLLATE BINARY CHECK (rounding_mode IN ('HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES bnk_account (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TABLE IF NOT EXISTS trs_contract_schedule (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    contract_id TEXT NOT NULL COLLATE BINARY CHECK (length(contract_id) BETWEEN 30 AND 31),
    due_day TEXT NOT NULL COLLATE BINARY CHECK (length(due_day) = 10 AND date(due_day, '+0 days') IS due_day),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    principal_minor INTEGER NOT NULL CHECK (principal_minor BETWEEN 0 AND 999999999999999),
    interest_minor INTEGER NOT NULL CHECK (interest_minor BETWEEN 0 AND 999999999999999),
    request_id TEXT COLLATE BINARY CHECK ((request_id IS NULL OR (length(request_id) BETWEEN 30 AND 31))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id, contract_id) REFERENCES trs_financial_contract (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, request_id) REFERENCES trs_payment_request (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS trs_contract_schedule_day_uq ON trs_contract_schedule (org_id, contract_id, due_day);
CREATE TABLE IF NOT EXISTS trs_cash_forecast_snap (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    as_of_day TEXT NOT NULL COLLATE BINARY CHECK (length(as_of_day) = 10 AND date(as_of_day, '+0 days') IS as_of_day),
    horizon_days INTEGER NOT NULL CHECK (horizon_days IN (30, 90)),
    currency_code TEXT NOT NULL COLLATE BINARY CHECK (length(currency_code) = 3 AND upper(currency_code) = currency_code),
    free_cash_b0_minor INTEGER NOT NULL,
    ens_upcoming_reserve_minor INTEGER NOT NULL CHECK (ens_upcoming_reserve_minor >= 0),
    min_balance_p10_minor INTEGER NOT NULL,
    min_balance_p50_minor INTEGER NOT NULL,
    min_balance_p90_minor INTEGER NOT NULL,
    first_gap_p10_day TEXT COLLATE BINARY CHECK ((first_gap_p10_day IS NULL OR (length(first_gap_p10_day) = 10 AND date(first_gap_p10_day, '+0 days') IS first_gap_p10_day))),
    first_gap_p50_day TEXT COLLATE BINARY CHECK ((first_gap_p50_day IS NULL OR (length(first_gap_p50_day) = 10 AND date(first_gap_p50_day, '+0 days') IS first_gap_p50_day))),
    first_gap_p90_day TEXT COLLATE BINARY CHECK ((first_gap_p90_day IS NULL OR (length(first_gap_p90_day) = 10 AND date(first_gap_p90_day, '+0 days') IS first_gap_p90_day))),
    daily_series_jcs TEXT NOT NULL CHECK (json_valid(daily_series_jcs) = 1),
    narrative_summary_ru TEXT NOT NULL COLLATE BINARY,
    drilldown_trace_jcs TEXT NOT NULL CHECK (json_valid(drilldown_trace_jcs) = 1),
    gap_cover_plan_jcs TEXT NOT NULL CHECK (json_valid(gap_cover_plan_jcs) = 1),
    PRIMARY KEY (org_id, id),
    CHECK (min_balance_p10_minor <= min_balance_p50_minor AND min_balance_p50_minor <= min_balance_p90_minor),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_trs_cash_forecast_snap_upd BEFORE UPDATE ON trs_cash_forecast_snap BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_trs_cash_forecast_snap_del BEFORE DELETE ON trs_cash_forecast_snap BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS trs_budget_scope (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    direction_id TEXT NOT NULL COLLATE BINARY CHECK (length(direction_id) BETWEEN 30 AND 31),
    article_id TEXT NOT NULL COLLATE BINARY CHECK (length(article_id) BETWEEN 30 AND 31),
    period_month TEXT NOT NULL COLLATE BINARY CHECK (length(period_month) = 7),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,id) REFERENCES trs_bdds_limit(org_id,id),
    FOREIGN KEY (org_id,direction_id) REFERENCES ref_direction(org_id,id),
    FOREIGN KEY (org_id,article_id) REFERENCES ref_article(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS trs_budget_scope_uq ON trs_budget_scope (org_id, direction_id, article_id, period_month);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_trs_budget_scope_upd BEFORE UPDATE ON trs_budget_scope BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_trs_budget_scope_del BEFORE DELETE ON trs_budget_scope BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS trs_payment_instruction (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    form_jcs TEXT NOT NULL CHECK (json_valid(form_jcs) = 1),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,id) REFERENCES trs_payment_request(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_trs_payment_instruction_upd BEFORE UPDATE ON trs_payment_instruction BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_trs_payment_instruction_del BEFORE DELETE ON trs_payment_instruction BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS procurement_contract (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    tenant_id TEXT NOT NULL COLLATE BINARY CHECK (length(tenant_id) BETWEEN 30 AND 31),
    local_contract_id TEXT NOT NULL COLLATE BINARY CHECK (length(local_contract_id) BETWEEN 30 AND 31),
    external_uuid TEXT NOT NULL COLLATE BINARY,
    regime TEXT NOT NULL COLLATE BINARY CHECK (regime IN ('44FZ','223FZ','275FZ')),
    mode TEXT NOT NULL COLLATE BINARY CHECK (mode IN ('TREASURY_LS_44FZ','BANK_SUPPORT_223FZ','SPECIAL_55_IGK_275FZ')),
    role TEXT NOT NULL COLLATE BINARY CHECK (role IN ('HEAD_CONTRACTOR','SUBCONTRACTOR_BUYER','SUBCONTRACTOR_SUPPLIER')),
    registry_number TEXT NOT NULL COLLATE BINARY,
    igk_code TEXT NOT NULL COLLATE BINARY,
    account_id TEXT COLLATE BINARY CHECK ((account_id IS NULL OR (length(account_id) BETWEEN 30 AND 31))),
    currency_code TEXT NOT NULL COLLATE BINARY DEFAULT 'RUB' CHECK (length(currency_code) = 3),
    contract_total_minor INTEGER NOT NULL CHECK (contract_total_minor >= 0),
    advance_target_minor INTEGER NOT NULL CHECK (advance_target_minor BETWEEN 0 AND contract_total_minor),
    bid_security_minor INTEGER NOT NULL CHECK (bid_security_minor >= 0),
    confirmed_profit_minor INTEGER NOT NULL DEFAULT 0 CHECK (confirmed_profit_minor BETWEEN 0 AND contract_total_minor),
    allowlist_jcs TEXT NOT NULL CHECK (json_valid(allowlist_jcs) = 1),
    effective_on TEXT NOT NULL COLLATE BINARY CHECK (length(effective_on) = 10 AND date(effective_on, '+0 days') IS effective_on),
    accepted_on TEXT COLLATE BINARY CHECK ((accepted_on IS NULL OR (length(accepted_on) = 10 AND date(accepted_on, '+0 days') IS accepted_on))),
    updated_at_ms INTEGER NOT NULL,
    status TEXT NOT NULL COLLATE BINARY CHECK (status IN ('BID_LOCKED','ACTIVE_EXECUTION','EIS_ACCEPTED','CLOSED')),
    PRIMARY KEY (org_id, id),
    CHECK (length(CAST(igk_code AS BLOB)) IN (20,25) AND length(igk_code)=length(CAST(igk_code AS BLOB)) AND igk_code NOT GLOB '*[^0-9]*'),
    CHECK (substr(id,1,4)='ext_' AND (status='BID_LOCKED' OR account_id IS NOT NULL)),
    FOREIGN KEY (org_id,id) REFERENCES ext_identity_link(org_id,id),
    FOREIGN KEY (org_id,local_contract_id) REFERENCES cat_contract(org_id,id),
    FOREIGN KEY (org_id,account_id) REFERENCES bnk_account(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS procurement_external_uuid_uq ON procurement_contract (org_id, external_uuid);
CREATE UNIQUE INDEX IF NOT EXISTS procurement_local_contract_uq ON procurement_contract (org_id, local_contract_id);
CREATE INDEX IF NOT EXISTS procurement_igk_role_idx ON procurement_contract (org_id, igk_code, role);
CREATE INDEX IF NOT EXISTS procurement_account_idx ON procurement_contract (org_id, account_id);
CREATE TABLE IF NOT EXISTS procurement_event_log (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    contract_id TEXT NOT NULL COLLATE BINARY CHECK (length(contract_id) BETWEEN 30 AND 31),
    event_kind TEXT NOT NULL COLLATE BINARY CHECK (event_kind IN ('BID_SECURITY_LOCKED','CONTRACT_AWARDED','EIS_ACCEPTANCE_SIGNED')),
    digest TEXT NOT NULL COLLATE BINARY CHECK (length(digest)=64),
    recorded_at_ms INTEGER NOT NULL,
    result_jcs TEXT NOT NULL CHECK (json_valid(result_jcs) = 1),
    posting_entry_id TEXT COLLATE BINARY CHECK ((posting_entry_id IS NULL OR (length(posting_entry_id) BETWEEN 30 AND 31))),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,contract_id) REFERENCES procurement_contract(org_id,id),
    FOREIGN KEY (org_id,posting_entry_id) REFERENCES fin_journal_entry(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS procurement_digest_uq ON procurement_event_log (org_id, digest);
CREATE UNIQUE INDEX IF NOT EXISTS procurement_milestone_uq ON procurement_event_log (org_id, contract_id, event_kind);
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_procurement_event_log_upd BEFORE UPDATE ON procurement_event_log BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_procurement_event_log_del BEFORE DELETE ON procurement_event_log BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TABLE IF NOT EXISTS treasury_shield_incident (
    id TEXT NOT NULL COLLATE BINARY CHECK (length(id) BETWEEN 30 AND 31),
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    statement_tx_id TEXT NOT NULL COLLATE BINARY CHECK (length(statement_tx_id) BETWEEN 30 AND 31),
    reason TEXT NOT NULL COLLATE BINARY,
    category TEXT NOT NULL COLLATE BINARY CHECK (category='IGK_EXTERNAL_VIOLATION'),
    status TEXT NOT NULL COLLATE BINARY CHECK (status IN ('OPEN','RESOLVED')),
    PRIMARY KEY (org_id, id),
    FOREIGN KEY (org_id,statement_tx_id) REFERENCES bnk_statement_tx(org_id,id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS treasury_shield_tx_uq ON treasury_shield_incident (org_id, statement_tx_id);
