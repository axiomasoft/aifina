-- =============================================================================
-- AiFina 2.0 — Reference Migration 0004 (Drift 2.34 / SQLite 3.45+ STRICT WAL)
-- Byte-Exact Dialect Parity with PostgreSQL 19.0 (Traps T01..T14, ADR-005, ADR-072)
-- Includes STRICT & WITHOUT ROWID Tables, Deferred Seal Dual-Balance (I1a + I1b),
-- Red Storno Ceiling (I3), Bitemporal Half-Open Non-Overlap, 76.АВ Open Items,
-- 5-Table 152-FZ PII Vault (402-FZ Legal Hold Shield) & WORM Append-Only Guards
-- =============================================================================
-- Mandatory Connection Prologue in Standalone / On-Prem SQLite (sqlite3mc 2.7.1):
--   PRAGMA cipher = 'chacha20';
--   PRAGMA hexkey = '<64_hex_dek>';
--   SELECT cipher FROM pragma_cipher; -- Barrier 1: must return 'chacha20'
--   SELECT count(*) FROM sqlite_master; -- Barrier 2: verify page-1 Poly1305 MAC
--   PRAGMA trusted_schema = OFF;
--   PRAGMA cell_size_check = ON;
--   PRAGMA memory_security = ON;
--   PRAGMA temp_store = MEMORY;
--   PRAGMA journal_mode = WAL;
--   PRAGMA synchronous = NORMAL;
--   PRAGMA foreign_keys = ON;
--   PRAGMA defer_foreign_keys = OFF;
--   PRAGMA busy_timeout = 5000;
-- =============================================================================

PRAGMA foreign_keys = ON;

-- -----------------------------------------------------------------------------
-- 1. Baseline Currencies, Organization, Catalogs & Audit Trail (STRICT)
-- -----------------------------------------------------------------------------
CREATE TABLE ref_currency (
    id                      TEXT    NOT NULL PRIMARY KEY,
    code                    TEXT    NOT NULL UNIQUE CHECK (length(code) = 3),
    numeric_code            TEXT    NOT NULL CHECK (length(numeric_code) = 3),
    minor_exponent          INTEGER NOT NULL CHECK (minor_exponent BETWEEN 0 AND 4),
    rounding_mode_amount    TEXT    NOT NULL DEFAULT 'halfUp',
    rounding_mode_price     TEXT    NOT NULL DEFAULT 'halfUp',
    created_at              INTEGER NOT NULL
) STRICT;

CREATE TABLE core_organization (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    created_at              INTEGER NOT NULL,
    name                    TEXT    NOT NULL,
    country_jurisdiction_id TEXT    NOT NULL,
    functional_currency     TEXT    NOT NULL REFERENCES ref_currency (code),
    self_party_id           TEXT,
    org_kind                TEXT    NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT,
    settings                TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(settings) = 1),
    period_locked_until     INTEGER,
    deleted_at              INTEGER,
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL)
) STRICT;

CREATE TABLE ref_direction (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    parent_id               TEXT,
    hierarchy_path          TEXT    NOT NULL,
    name                    TEXT    NOT NULL,
    name_sort_key           TEXT    NOT NULL,
    kpp                     TEXT,
    oktmo                   TEXT,
    is_active               INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE ref_article (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    name                    TEXT    NOT NULL,
    name_sort_key           TEXT    NOT NULL,
    parent_path             TEXT    NOT NULL,
    article_kind            TEXT    NOT NULL DEFAULT 'PNL_EXP'
        CHECK (article_kind IN ('PNL_REV', 'PNL_EXP', 'CF_OP', 'CF_INV', 'CF_FIN', 'BALANCE_OTHER')),
    nu_deductible_mode      TEXT    NOT NULL DEFAULT 'DEDUCTIBLE_100'
        CHECK (nu_deductible_mode IN ('DEDUCTIBLE_100', 'NORMATIVE_4PCT_FOT', 'NORMATIVE_1PCT_REV', 'NON_DEDUCTIBLE_270')),
    is_sensitive            INTEGER NOT NULL DEFAULT 0 CHECK (is_sensitive IN (0, 1)),
    is_active               INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id)
) STRICT;

CREATE TABLE party_party (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    kind                    TEXT    NOT NULL
        CHECK (kind IN ('org', 'sole_proprietor', 'person', 'tax_authority', 'foreign_org', 'folder')),
    is_folder               INTEGER NOT NULL DEFAULT 0 CHECK (is_folder IN (0, 1)),
    parent_id               TEXT,
    hierarchy_path          TEXT    NOT NULL DEFAULT '/',
    name                    TEXT    NOT NULL,
    name_sort_key           TEXT    NOT NULL,
    pii_subject_id          TEXT,
    dedup_fingerprint       TEXT,
    ext                     TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(ext) = 1),
    is_active               INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE cat_contract (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT    NOT NULL,
    contract_kind           TEXT    NOT NULL
        CHECK (contract_kind IN (
            'BUYER', 'SUPPLIER', 'COMMISSION_PRINCIPAL', 'COMMISSION_AGENT',
            'LOAN_ISSUED', 'LOAN_RECEIVED', 'LEASE_FSBU25', 'CONSTRUCTION_PBU2', 'GOV_IGK_44_223'
        )),
    number                  TEXT    NOT NULL,
    signed_on               TEXT    NOT NULL CHECK (length(signed_on) = 10),
    valid_to                TEXT    CHECK (valid_to IS NULL OR length(valid_to) = 10),
    contract_currency       TEXT    NOT NULL REFERENCES ref_currency (code),
    settlement_currency     TEXT    NOT NULL REFERENCES ref_currency (code),
    fx_clause_mode          TEXT    NOT NULL DEFAULT 'NONE'
        CHECK (fx_clause_mode IN ('NONE', 'CBR_SPOT', 'CBR_PLUS_PCT', 'FIXED_RATE', 'CORRIDOR')),
    fx_spread_bps           INTEGER NOT NULL DEFAULT 0,
    igk_code                TEXT,
    is_active               INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE sys_audit_record (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    created_at              INTEGER NOT NULL,
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    actor_kind              TEXT    NOT NULL,
    actor_id                TEXT    NOT NULL,
    initiator_user_id       TEXT,
    action                  TEXT    NOT NULL,
    object_type             TEXT    NOT NULL,
    object_id               TEXT    NOT NULL,
    old_json                TEXT    CHECK (old_json IS NULL OR json_valid(old_json) = 1),
    new_json                TEXT    CHECK (new_json IS NULL OR json_valid(new_json) = 1),
    reason                  TEXT,
    correlation_id          TEXT    NOT NULL,
    prev_record_hash        TEXT,
    record_hash             TEXT    NOT NULL
) STRICT;

-- -----------------------------------------------------------------------------
-- 2. Chart of Accounts & Bitemporal Tables (STRICT, Trap T10 & T11)
-- -----------------------------------------------------------------------------
CREATE TABLE fin_account (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    code                    TEXT    NOT NULL,
    book_scope              TEXT    NOT NULL DEFAULT 'RSBU'
        CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED')),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, book_scope, code)
) STRICT;

CREATE TABLE fin_account_version (
    id                          TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    account_id                  TEXT    NOT NULL,
    code                        TEXT    NOT NULL,
    name_i18n                   TEXT    NOT NULL CHECK (json_valid(name_i18n) = 1),
    parent_path                 TEXT    NOT NULL,
    account_class               TEXT    NOT NULL CHECK (account_class IN ('balance', 'off_balance')),
    account_kind                TEXT    NOT NULL
        CHECK (account_kind IN ('active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge')),
    is_postable                 INTEGER NOT NULL CHECK (is_postable IN (0, 1)),
    disallow_negative_balance   INTEGER NOT NULL DEFAULT 0 CHECK (disallow_negative_balance IN (0, 1)),
    is_tax_tracked_nu           INTEGER NOT NULL DEFAULT 0 CHECK (is_tax_tracked_nu IN (0, 1)),
    fx_reval_mode               TEXT    NOT NULL DEFAULT 'none'
        CHECK (fx_reval_mode IN (
            'none', 'monetary_spot', 'monetary_deferred_nu',
            'net_foreign_investment', 'non_monetary_historical'
        )),
    pbu18_category              TEXT    NOT NULL DEFAULT 'excluded',
    subkonto_schema             TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(subkonto_schema) = 1),
    valid_from                  TEXT    NOT NULL CHECK (length(valid_from) = 10),
    valid_to                    TEXT    CHECK (valid_to IS NULL OR length(valid_to) = 10),
    recorded_at                 INTEGER NOT NULL,
    superseded_by_id            TEXT    REFERENCES fin_account_version (id) DEFERRABLE INITIALLY DEFERRED,
    created_at                  INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES fin_account (org_id, id) ON DELETE RESTRICT,
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CHECK (
        (account_kind = 'off_balance_bridge' AND code = '000.OB' AND account_class = 'off_balance' AND is_postable = 1)
        OR (account_kind <> 'off_balance_bridge' AND code <> '000.OB')
    )
) STRICT;

CREATE INDEX fin_account_version_active_idx
    ON fin_account_version (org_id, account_id, valid_from)
    WHERE superseded_by_id IS NULL;

CREATE TABLE fa_asset_revision (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    asset_id                TEXT    NOT NULL CHECK (length(asset_id) = 26),
    gross_cost_bu_minor     INTEGER NOT NULL CHECK (gross_cost_bu_minor >= 0),
    salvage_value_bu_minor  INTEGER NOT NULL DEFAULT 0 CHECK (salvage_value_bu_minor >= 0 AND salvage_value_bu_minor <= gross_cost_bu_minor),
    useful_life_months_bu   INTEGER NOT NULL CHECK (useful_life_months_bu > 0),
    depr_method_bu          TEXT    NOT NULL CHECK (depr_method_bu IN ('LINEAR', 'DIMINISHING', 'UNITS_OF_PRODUCTION')),
    valid_from              TEXT    NOT NULL CHECK (length(valid_from) = 10),
    valid_to                TEXT    CHECK (valid_to IS NULL OR length(valid_to) = 10),
    recorded_at             INTEGER NOT NULL,
    superseded_by_id        TEXT    REFERENCES fa_asset_revision (id) DEFERRABLE INITIALLY DEFERRED,
    created_at              INTEGER NOT NULL,
    CHECK (valid_to IS NULL OR valid_to > valid_from)
) STRICT;

CREATE TABLE party_identifier_scheme (
    id                      TEXT    NOT NULL PRIMARY KEY,
    scheme_key              TEXT    NOT NULL UNIQUE,
    validation              TEXT    NOT NULL,
    created_at              INTEGER NOT NULL
) STRICT;

CREATE TABLE party_identifier (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT    NOT NULL,
    scheme_id               TEXT    NOT NULL REFERENCES party_identifier_scheme (id),
    value                   TEXT    NOT NULL,
    source                  TEXT    NOT NULL,
    valid_from              INTEGER NOT NULL,
    valid_to                INTEGER,
    recorded_at             INTEGER NOT NULL,
    superseded_by_id        TEXT    REFERENCES party_identifier (id) DEFERRABLE INITIALLY DEFERRED,
    created_at              INTEGER NOT NULL,
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (valid_to IS NULL OR valid_to > valid_from)
) STRICT;

-- -----------------------------------------------------------------------------
-- 3. Universal Journal, BLAKE3 Dimensions & Deferred Seal (`fin_entry_seal`, T12)
-- -----------------------------------------------------------------------------
CREATE TABLE fin_dimension_set (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    canonical_blake3_hex    TEXT    NOT NULL CHECK (length(canonical_blake3_hex) = 64),
    dims_jcs                TEXT    NOT NULL CHECK (json_valid(dims_jcs) = 1),
    dim_count               INTEGER NOT NULL CHECK (dim_count BETWEEN 1 AND 16),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, canonical_blake3_hex)
) STRICT;

CREATE TABLE fin_dimension_set_entry (
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    dimension_set_id        TEXT    NOT NULL,
    dim_type_code           TEXT    NOT NULL,
    target_ulid             TEXT    NOT NULL CHECK (length(target_ulid) = 26),
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT
) STRICT, WITHOUT ROWID;

-- Note circular deferred FK (`T12`): `fin_journal_entry` MUST be matched by a
-- `fin_entry_seal` row before COMMIT, forcing end-of-batch validation of I1a+I1b!
CREATE TABLE fin_journal_entry (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    seal_entry_id           TEXT    NOT NULL CHECK (seal_entry_id = id),
    book_code               TEXT    NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_group_id        TEXT    NOT NULL CHECK (length(posting_group_id) = 26),
    recon_bridge_code       TEXT    NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION'
        )),
    entry_kind              TEXT    NOT NULL DEFAULT 'regular'
        CHECK (entry_kind IN (
            'regular', 'storno', 'settlement_clearing', 'settlement_reclass',
            'fx_revaluation', 'cost_adjustment', 'month_close', 'year_reformation',
            'opening_balance', 'vgo_elimination'
        )),
    storno_mode             TEXT    NOT NULL DEFAULT 'red_negative'
        CHECK (storno_mode IN ('red_negative', 'counter_entry')),
    is_red_storno           INTEGER NOT NULL DEFAULT 0 CHECK (is_red_storno IN (0, 1)),
    reversal_of_id          TEXT,
    document_id             TEXT,
    close_run_id            TEXT,
    economic_date           TEXT    NOT NULL CHECK (length(economic_date) = 10),
    doc_signed_on           TEXT    CHECK (doc_signed_on IS NULL OR length(doc_signed_on) = 10),
    occurred_on             TEXT    NOT NULL CHECK (length(occurred_on) = 10),
    posting_period          TEXT    NOT NULL CHECK (length(posting_period) = 7),
    tax_period_nu           TEXT,
    vat_period              TEXT,
    vat_sheet_kind          TEXT    CHECK (vat_sheet_kind IS NULL OR vat_sheet_kind IN ('main', 'additional_sheet')),
    posted_at               INTEGER NOT NULL,
    posted_by               TEXT    NOT NULL,
    origin                  TEXT    NOT NULL,
    description             TEXT    NOT NULL,
    idempotency_key         TEXT,
    sequence                INTEGER NOT NULL CHECK (sequence >= 1),
    group_count             INTEGER NOT NULL DEFAULT 1 CHECK (group_count >= 1),
    request_hash            TEXT    NOT NULL,
    functional_currency     TEXT    NOT NULL REFERENCES ref_currency (code),
    classification_version  INTEGER NOT NULL DEFAULT 1,
    exact_emissions         TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(exact_emissions) = 1),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, book_code, sequence),
    FOREIGN KEY (org_id, reversal_of_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, seal_entry_id)  REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE UNIQUE INDEX fin_entry_idempotency_uq
    ON fin_journal_entry (org_id, book_code, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE UNIQUE INDEX fin_entry_full_storno_once_uq
    ON fin_journal_entry (org_id, book_code, reversal_of_id)
    WHERE entry_kind = 'storno' AND reversal_of_id IS NOT NULL;

CREATE TABLE fin_entry_seal (
    org_id                  TEXT    NOT NULL,
    entry_id                TEXT    NOT NULL,
    sealed_at               INTEGER NOT NULL,
    PRIMARY KEY (org_id, entry_id),
    FOREIGN KEY (org_id, entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
) STRICT, WITHOUT ROWID;

CREATE TABLE fin_journal_line (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT    NOT NULL,
    book_code               TEXT    NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    line_no                 INTEGER NOT NULL CHECK (line_no >= 1),
    side                    TEXT    NOT NULL CHECK (side IN ('debit', 'credit')),
    account_version_id      TEXT    NOT NULL,
    currency                TEXT    NOT NULL REFERENCES ref_currency (code),
    amount_minor            INTEGER NOT NULL,
    base_amount_minor       INTEGER NOT NULL,
    nu_amount_minor         INTEGER NOT NULL DEFAULT 0,
    pr_amount_minor         INTEGER NOT NULL DEFAULT 0,
    vr_amount_minor         INTEGER NOT NULL DEFAULT 0,
    qty_micro               INTEGER NOT NULL DEFAULT 0,
    party_id                TEXT,
    contract_id             TEXT,
    direction_id            TEXT,
    article_id              TEXT,
    dimension_set_id        TEXT,
    is_red_storno           INTEGER NOT NULL DEFAULT 0 CHECK (is_red_storno IN (0, 1)),
    storno_of_line_id       TEXT,
    recon_bridge_code       TEXT    NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION'
        )),
    pbu18_origin            TEXT    NOT NULL DEFAULT 'pnl_99'
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    tax_calculation_id      TEXT,
    is_sensitive_entry      INTEGER NOT NULL DEFAULT 0 CHECK (is_sensitive_entry IN (0, 1)),
    ext                     TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(ext) = 1),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, entry_id, line_no),
    FOREIGN KEY (org_id, entry_id)           REFERENCES fin_journal_entry   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, party_id)           REFERENCES party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)        REFERENCES cat_contract        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)       REFERENCES ref_direction       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)         REFERENCES ref_article         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, dimension_set_id)   REFERENCES fin_dimension_set   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, storno_of_line_id)  REFERENCES fin_journal_line    (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (is_red_storno = 0 AND amount_minor >= 0 AND base_amount_minor >= 0 AND nu_amount_minor >= 0
            AND (base_amount_minor > 0 OR nu_amount_minor > 0 OR amount_minor > 0 OR qty_micro > 0))
        OR
        (is_red_storno = 1 AND amount_minor <= 0 AND base_amount_minor <= 0 AND nu_amount_minor <= 0
            AND (base_amount_minor < 0 OR nu_amount_minor < 0 OR amount_minor < 0 OR qty_micro < 0))
    )
) STRICT;

CREATE VIEW fin_posting_line AS SELECT * FROM fin_journal_line;

-- Tier 1 & Tier 3 SKD 2.0 Rollup Cubes (`STRICT, WITHOUT ROWID` parity, ADR-052)
CREATE TABLE rpt_rollup_account_day (
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT    NOT NULL,
    occurred_on             TEXT    NOT NULL CHECK (length(occurred_on) = 10),
    account_version_id      TEXT    NOT NULL,
    is_sensitive_slice      INTEGER NOT NULL CHECK (is_sensitive_slice IN (0, 1)),
    debit_turnover_minor    INTEGER NOT NULL DEFAULT 0,
    credit_turnover_minor   INTEGER NOT NULL DEFAULT 0,
    nu_debit_minor          INTEGER NOT NULL DEFAULT 0,
    nu_credit_minor         INTEGER NOT NULL DEFAULT 0,
    watermark_seq           INTEGER NOT NULL,
    updated_at              INTEGER NOT NULL,
    PRIMARY KEY (org_id, book_code, occurred_on, account_version_id, is_sensitive_slice)
) STRICT, WITHOUT ROWID;

CREATE TABLE rpt_rollup_corr_month (
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT    NOT NULL,
    posting_period          TEXT    NOT NULL CHECK (length(posting_period) = 7),
    debit_account_ver_id    TEXT    NOT NULL,
    credit_account_ver_id   TEXT    NOT NULL,
    is_sensitive_slice      INTEGER NOT NULL CHECK (is_sensitive_slice IN (0, 1)),
    corr_amount_minor       INTEGER NOT NULL DEFAULT 0,
    watermark_seq           INTEGER NOT NULL,
    updated_at              INTEGER NOT NULL,
    PRIMARY KEY (org_id, book_code, posting_period, debit_account_ver_id, credit_account_ver_id, is_sensitive_slice)
) STRICT, WITHOUT ROWID;

-- -----------------------------------------------------------------------------
-- 4. Open Items (`76.АВ/76.ВА`) & 5-Table 152-FZ PII Vault (`STRICT`)
-- -----------------------------------------------------------------------------
CREATE TABLE fin_open_item (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT    NOT NULL DEFAULT 'RSBU' CHECK (book_code IN ('RSBU', 'MGMT')),
    item_kind               TEXT    NOT NULL CHECK (item_kind IN ('AR_INVOICE', 'AR_ADVANCE', 'AP_BILL', 'AP_ADVANCE')),
    party_id                TEXT    NOT NULL,
    contract_id             TEXT    NOT NULL,
    source_document_id      TEXT    NOT NULL,
    source_entry_id         TEXT    NOT NULL,
    economic_date           TEXT    NOT NULL CHECK (length(economic_date) = 10),
    currency                TEXT    NOT NULL REFERENCES ref_currency (code),
    orig_amount_minor       INTEGER NOT NULL CHECK (orig_amount_minor > 0),
    open_amount_minor       INTEGER NOT NULL CHECK (open_amount_minor >= 0 AND open_amount_minor <= orig_amount_minor),
    open_bu_base_minor      INTEGER NOT NULL CHECK (open_bu_base_minor >= 0),
    open_nu_base_minor      INTEGER NOT NULL CHECK (open_nu_base_minor >= 0),
    vat_subaccount_code     TEXT    CHECK (vat_subaccount_code IS NULL OR vat_subaccount_code IN ('76.АВ', '76.ВА')),
    orig_vat_minor          INTEGER NOT NULL DEFAULT 0 CHECK (orig_vat_minor >= 0),
    open_vat_minor          INTEGER NOT NULL DEFAULT 0 CHECK (open_vat_minor >= 0 AND open_vat_minor <= orig_vat_minor),
    advance_vat_invoice_id  TEXT,
    status                  TEXT    NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'CLEARED', 'WRITTEN_OFF')),
    created_at              INTEGER NOT NULL,
    updated_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)        REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)     REFERENCES cat_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (item_kind = 'AR_ADVANCE' AND (orig_vat_minor = 0 OR vat_subaccount_code = '76.АВ'))
        OR (item_kind = 'AP_ADVANCE' AND (orig_vat_minor = 0 OR vat_subaccount_code = '76.ВА'))
        OR (item_kind IN ('AR_INVOICE', 'AP_BILL') AND vat_subaccount_code IS NULL AND open_vat_minor = 0)
    ),
    CHECK (
        (open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND status <> 'OPEN')
        OR (open_amount_minor > 0 AND status = 'OPEN')
    )
) STRICT;

CREATE TABLE fin_settlement_allocation (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT    NOT NULL CHECK (book_code IN ('RSBU', 'MGMT')),
    invoice_item_id         TEXT    NOT NULL,
    advance_item_id         TEXT    NOT NULL,
    allocation_mode         TEXT    NOT NULL CHECK (allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass')),
    allocated_amount_minor  INTEGER NOT NULL CHECK (allocated_amount_minor > 0),
    allocated_bu_base_minor INTEGER NOT NULL CHECK (allocated_bu_base_minor >= 0),
    allocated_vat_minor     INTEGER NOT NULL DEFAULT 0 CHECK (allocated_vat_minor >= 0),
    clearing_entry_id       TEXT    NOT NULL,
    vat_deduction_entry_id  TEXT,
    fx_realized_entry_id    TEXT,
    created_at              INTEGER NOT NULL,
    CHECK (invoice_item_id <> advance_item_id),
    FOREIGN KEY (org_id, invoice_item_id)   REFERENCES fin_open_item     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, advance_item_id)   REFERENCES fin_open_item     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, clearing_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE pii_vault_subject (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT,
    subject_category        TEXT    NOT NULL
        CHECK (subject_category IN ('EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROPRIETOR', 'B2C_CLIENT', 'CANDIDATE', 'MCHD_SIGNER')),
    vault_status            TEXT    NOT NULL DEFAULT 'ACTIVE'
        CHECK (vault_status IN ('ACTIVE', 'RESTRICTED_LEGAL_HOLD', 'CRYPTO_SHREDDED')),
    max_retention_basis     TEXT    NOT NULL
        CHECK (max_retention_basis IN (
            'CANDIDATE_30D', 'PDN_CONSENT_3Y', 'FZ402_NK_5Y', 'PRI236_INS_6Y',
            'NK_LOSS_15Y', 'FZ125_HR_50Y', 'FZ125_HR_75Y'
        )),
    effective_retain_until  TEXT    NOT NULL CHECK (length(effective_retain_until) = 10),
    active_fz402_hold       INTEGER NOT NULL DEFAULT 0 CHECK (active_fz402_hold IN (0, 1)),
    litigation_hold         INTEGER NOT NULL DEFAULT 0 CHECK (litigation_hold IN (0, 1)),
    consent_revoked_at      INTEGER,
    shredded_at             INTEGER,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL AND active_fz402_hold = 0 AND litigation_hold = 0)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
) STRICT;

CREATE TABLE pii_vault_key (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT    NOT NULL,
    key_slot                TEXT    NOT NULL CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    kek_version             INTEGER NOT NULL CHECK (kek_version >= 1),
    wrapped_dek_blob        BLOB,
    dek_sha256_hex          TEXT    NOT NULL CHECK (length(dek_sha256_hex) = 64),
    key_state               TEXT    NOT NULL DEFAULT 'ACTIVE' CHECK (key_state IN ('ACTIVE', 'DESTROYED')),
    created_at              INTEGER NOT NULL,
    destroyed_at            INTEGER,
    UNIQUE (org_id, id),
    UNIQUE (org_id, subject_id, key_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (key_state = 'ACTIVE'    AND wrapped_dek_blob IS NOT NULL AND destroyed_at IS NULL)
        OR (key_state = 'DESTROYED' AND wrapped_dek_blob IS NULL  AND destroyed_at IS NOT NULL)
    )
) STRICT;

CREATE TABLE pii_vault_cipher (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT    NOT NULL,
    key_id                  TEXT    NOT NULL,
    cipher_slot             TEXT    NOT NULL CHECK (cipher_slot IN ('CORE_PII', 'OPERATIONAL_PII')),
    cipher_alg              TEXT    NOT NULL DEFAULT 'XChaCha20-Poly1305',
    nonce_24b               BLOB    CHECK (nonce_24b IS NULL OR length(nonce_24b) = 24),
    aad_context             TEXT    NOT NULL,
    ciphertext_blob         BLOB,
    updated_at              INTEGER NOT NULL,
    UNIQUE (org_id, subject_id, cipher_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, key_id)     REFERENCES pii_vault_key     (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE pii_vault_blind_index (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT    NOT NULL,
    field_kind              TEXT    NOT NULL
        CHECK (field_kind IN ('INN_FL_12', 'SNILS_11', 'PHONE_E164', 'EMAIL_NORM', 'PASSPORT_HASH')),
    bik_version             INTEGER NOT NULL CHECK (bik_version >= 1),
    hmac_sha256_hex         TEXT    NOT NULL CHECK (length(hmac_sha256_hex) = 64),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, field_kind, hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE pii_vault_destruction_act (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    act_number              TEXT    NOT NULL,
    subject_id              TEXT    NOT NULL,
    destroyed_slot          TEXT    NOT NULL CHECK (destroyed_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    destroyed_key_sha256    TEXT    NOT NULL CHECK (length(destroyed_key_sha256) = 64),
    destruction_reason_code TEXT    NOT NULL
        CHECK (destruction_reason_code IN ('CONSENT_REVOKED_21_5', 'PURPOSE_ACHIEVED_21_4', 'RETENTION_EXPIRED')),
    ispdn_identifier        TEXT    NOT NULL DEFAULT 'AiFina-ISPDn-v2',
    destruction_method      TEXT    NOT NULL DEFAULT 'Cryptographic key destruction (XChaCha20-Poly1305 DEK zeroization) + blind index purge',
    executed_by_actor_id    TEXT    NOT NULL,
    ukep_signature_id       TEXT,
    vaulter_pdfa_node_ref   TEXT,
    retain_act_until        TEXT    NOT NULL CHECK (length(retain_act_until) = 10),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, act_number),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
) STRICT;

-- -----------------------------------------------------------------------------
-- 5. SQLite Parity Triggers: Dual-Balance Seal (I1a + I1b), Storno Ceiling (I3),
--    Bitemporal Non-Overlap (T11), 402-FZ PII Legal Hold & WORM Immutability
-- -----------------------------------------------------------------------------

-- 5.1 Forbid inserting additional lines into an already-sealed journal entry
CREATE TRIGGER trg_sqlite_fin_line_no_post_after_seal
BEFORE INSERT ON fin_journal_line
FOR EACH ROW
WHEN EXISTS (
    SELECT 1 FROM fin_entry_seal s
    WHERE s.org_id = NEW.org_id AND s.entry_id = NEW.entry_id
)
BEGIN
    SELECT RAISE(ABORT, 'ERR_ENTRY_ALREADY_SEALED: cannot append lines after fin_entry_seal');
END;

-- 5.2 End-of-batch Dual-Balance Trigger on `fin_entry_seal` (I1a + I1b + Synthetic + Sensitivity)
CREATE TRIGGER trg_sqlite_fin_entry_seal_i1
BEFORE INSERT ON fin_entry_seal
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN (SELECT COUNT(*) FROM fin_journal_line WHERE org_id = NEW.org_id AND entry_id = NEW.entry_id) < 2
        THEN RAISE(ABORT, 'ERR_LEDGER_MIN_LINES')
    END;

    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_journal_line l
            JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND l.book_code <> e.book_code
        )
        THEN RAISE(ABORT, 'ERR_LEDGER_BOOK_MISMATCH')
    END;

    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_journal_line l
            JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.is_postable = 0
        )
        THEN RAISE(ABORT, 'SYNTHETIC_ACCOUNT_POSTING')
    END;

    SELECT CASE
        WHEN EXISTS (SELECT 1 FROM fin_journal_line WHERE org_id = NEW.org_id AND entry_id = NEW.entry_id AND is_sensitive_entry = 1)
         AND EXISTS (SELECT 1 FROM fin_journal_line WHERE org_id = NEW.org_id AND entry_id = NEW.entry_id AND is_sensitive_entry = 0)
        THEN RAISE(ABORT, 'ERR_SENSITIVE_ASYMMETRY')
    END;

    -- Invariant I1a: Balance-sheet accounts (01..99, 000.BAL, 000.UNM) Dr === Cr
    SELECT CASE
        WHEN COALESCE((
            SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
            FROM fin_journal_line l
            JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.account_class = 'balance'
        ), 0) <> 0
        THEN RAISE(ABORT, 'ERR_I1A_BALANCE_MISMATCH')
    END;

    -- Invariant I1b: Off-balance accounts (001..011 via 000.OB bridge) Dr === Cr
    SELECT CASE
        WHEN COALESCE((
            SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
            FROM fin_journal_line l
            JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.account_class = 'off_balance'
        ), 0) <> 0
        THEN RAISE(ABORT, 'ERR_I1B_OFFBALANCE_MISMATCH')
    END;
END;

-- 5.3 Red Storno Ceiling Trigger `I3` (ADR-020)
CREATE TRIGGER trg_sqlite_fin_journal_line_storno_i3
BEFORE INSERT ON fin_journal_line
FOR EACH ROW
WHEN NEW.storno_of_line_id IS NOT NULL
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id
              AND o.id = NEW.storno_of_line_id
              AND o.book_code = NEW.book_code
              AND o.is_red_storno = 0
        )
        THEN RAISE(ABORT, 'I3_INVALID_STORNO_TARGET')
    END;

    SELECT CASE
        WHEN NEW.is_red_storno = 1 AND NOT EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id
              AND o.id = NEW.storno_of_line_id
              AND o.side = NEW.side
              AND o.account_version_id = NEW.account_version_id
        )
        THEN RAISE(ABORT, 'I3_RED_STORNO_SIDE_MUTATION')
    END;

    SELECT CASE
        WHEN NEW.is_red_storno = 1 AND EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
              AND (
                  (o.base_amount_minor >= 0 AND NEW.base_amount_minor > 0)
                  OR (o.amount_minor >= 0 AND NEW.amount_minor > 0)
                  OR (o.nu_amount_minor >= 0 AND NEW.nu_amount_minor > 0)
                  OR (o.pr_amount_minor >= 0 AND NEW.pr_amount_minor > 0)
                  OR (o.vr_amount_minor >= 0 AND NEW.vr_amount_minor > 0)
                  OR (o.qty_micro >= 0 AND NEW.qty_micro > 0)
              )
        )
        THEN RAISE(ABORT, 'I3_RED_STORNO_SIGN_VIOLATION')
    END;

    SELECT CASE
        WHEN (
            COALESCE((
                SELECT SUM(ABS(s.base_amount_minor)) FROM fin_journal_line s
                WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id
            ), 0) + ABS(NEW.base_amount_minor)
        ) > ABS((
            SELECT o.base_amount_minor FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
        ))
        OR (
            COALESCE((
                SELECT SUM(ABS(s.amount_minor)) FROM fin_journal_line s
                WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id
            ), 0) + ABS(NEW.amount_minor)
        ) > ABS((
            SELECT o.amount_minor FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
        ))
        OR (
            COALESCE((
                SELECT SUM(ABS(s.nu_amount_minor)) FROM fin_journal_line s
                WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id
            ), 0) + ABS(NEW.nu_amount_minor)
        ) > ABS((
            SELECT o.nu_amount_minor FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
        ))
        OR (
            COALESCE((
                SELECT SUM(ABS(s.pr_amount_minor)) FROM fin_journal_line s
                WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id
            ), 0) + ABS(NEW.pr_amount_minor)
        ) > ABS((
            SELECT o.pr_amount_minor FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
        ))
        OR (
            COALESCE((
                SELECT SUM(ABS(s.vr_amount_minor)) FROM fin_journal_line s
                WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id
            ), 0) + ABS(NEW.vr_amount_minor)
        ) > ABS((
            SELECT o.vr_amount_minor FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
        ))
        OR (
            COALESCE((
                SELECT SUM(ABS(s.qty_micro)) FROM fin_journal_line s
                WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id
            ), 0) + ABS(NEW.qty_micro)
        ) > ABS((
            SELECT o.qty_micro FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
        ))
        THEN RAISE(ABORT, 'I3_STORNO_OVERFLOW')
    END;
END;

-- 5.4 Bitemporal Half-Open Interval `[valid_from, valid_to)` Non-Overlap (`T11`)
CREATE TRIGGER trg_sqlite_fin_account_version_no_overlap
BEFORE INSERT ON fin_account_version
FOR EACH ROW
WHEN NEW.superseded_by_id IS NULL
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_account_version existing
            WHERE existing.org_id = NEW.org_id
              AND existing.account_id = NEW.account_id
              AND existing.superseded_by_id IS NULL
              AND NEW.valid_from < COALESCE(existing.valid_to, '9999-12-31')
              AND existing.valid_from < COALESCE(NEW.valid_to, '9999-12-31')
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

CREATE TRIGGER trg_sqlite_fin_account_version_supersede_only
BEFORE UPDATE ON fin_account_version
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.org_id <> OLD.org_id
  OR NEW.account_id <> OLD.account_id
  OR NEW.code <> OLD.code
  OR NEW.account_class <> OLD.account_class
  OR NEW.account_kind <> OLD.account_kind
  OR NEW.is_postable <> OLD.is_postable
  OR NEW.valid_from <> OLD.valid_from
  OR COALESCE(NEW.valid_to, '') <> COALESCE(OLD.valid_to, '')
  OR NEW.name_i18n <> OLD.name_i18n
BEGIN
    SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN');
END;

CREATE TRIGGER trg_sqlite_fa_asset_revision_no_overlap
BEFORE INSERT ON fa_asset_revision
FOR EACH ROW
WHEN NEW.superseded_by_id IS NULL
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fa_asset_revision existing
            WHERE existing.org_id = NEW.org_id
              AND existing.asset_id = NEW.asset_id
              AND existing.superseded_by_id IS NULL
              AND NEW.valid_from < COALESCE(existing.valid_to, '9999-12-31')
              AND existing.valid_from < COALESCE(NEW.valid_to, '9999-12-31')
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

CREATE TRIGGER trg_sqlite_fa_asset_revision_supersede_only
BEFORE UPDATE ON fa_asset_revision
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.org_id <> OLD.org_id
  OR NEW.asset_id <> OLD.asset_id
  OR NEW.gross_cost_bu_minor <> OLD.gross_cost_bu_minor
  OR NEW.salvage_value_bu_minor <> OLD.salvage_value_bu_minor
  OR NEW.useful_life_months_bu <> OLD.useful_life_months_bu
  OR NEW.depr_method_bu <> OLD.depr_method_bu
  OR NEW.valid_from <> OLD.valid_from
  OR COALESCE(NEW.valid_to, '') <> COALESCE(OLD.valid_to, '')
BEGIN
    SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN');
END;

CREATE TRIGGER trg_sqlite_party_identifier_no_overlap
BEFORE INSERT ON party_identifier
FOR EACH ROW
WHEN NEW.superseded_by_id IS NULL
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM party_identifier existing
            WHERE existing.org_id = NEW.org_id
              AND existing.party_id = NEW.party_id
              AND existing.scheme_id = NEW.scheme_id
              AND existing.superseded_by_id IS NULL
              AND NEW.valid_from < COALESCE(existing.valid_to, 9223372036854775807)
              AND existing.valid_from < COALESCE(NEW.valid_to, 9223372036854775807)
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

CREATE TRIGGER trg_sqlite_party_identifier_supersede_only
BEFORE UPDATE ON party_identifier
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.org_id <> OLD.org_id
  OR NEW.party_id <> OLD.party_id
  OR NEW.scheme_id <> OLD.scheme_id
  OR NEW.value <> OLD.value
  OR NEW.valid_from <> OLD.valid_from
  OR COALESCE(NEW.valid_to, -1) <> COALESCE(OLD.valid_to, -1)
BEGIN
    SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN');
END;

-- 5.5 152-FZ vs 402-FZ `RESTRICTED_LEGAL_HOLD` Guard Against Premature Shredding
CREATE TRIGGER trg_sqlite_pii_subject_legal_hold_guard
BEFORE UPDATE ON pii_vault_subject
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN OLD.vault_status = 'CRYPTO_SHREDDED'
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
        WHEN NEW.vault_status = 'CRYPTO_SHREDDED'
         AND (
             OLD.active_fz402_hold = 1
             OR NEW.active_fz402_hold = 1
             OR OLD.litigation_hold = 1
             OR NEW.litigation_hold = 1
             OR date('now') <= OLD.effective_retain_until
         )
        THEN RAISE(ABORT, 'ERR_LEGAL_HOLD_423')
    END;
END;

CREATE TRIGGER trg_sqlite_pii_key_legal_hold_guard
BEFORE UPDATE ON pii_vault_key
FOR EACH ROW
WHEN OLD.key_state = 'ACTIVE' AND NEW.key_state = 'DESTROYED' AND OLD.key_slot = 'CORE_STATUTORY_DEK'
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = OLD.org_id
              AND s.id = OLD.subject_id
              AND (
                  s.vault_status = 'RESTRICTED_LEGAL_HOLD'
                  OR s.active_fz402_hold = 1
                  OR s.litigation_hold = 1
                  OR date('now') <= s.effective_retain_until
              )
        )
        THEN RAISE(ABORT, 'ERR_PII_CORE_DEK_PROTECTED_402FZ')
    END;
END;

-- 5.6 WORM Append-Only Triggers (INV-FIN-01, 402-FZ, RKN Order 179)
CREATE TRIGGER trg_sqlite_worm_upd_fin_journal_entry
BEFORE UPDATE ON fin_journal_entry
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_journal_entry is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_journal_entry
BEFORE DELETE ON fin_journal_entry
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_journal_entry is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_fin_journal_line
BEFORE UPDATE ON fin_journal_line
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_journal_line is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_journal_line
BEFORE DELETE ON fin_journal_line
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_journal_line is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_fin_entry_seal
BEFORE UPDATE ON fin_entry_seal
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_entry_seal is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_entry_seal
BEFORE DELETE ON fin_entry_seal
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_entry_seal is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_fin_dimension_set
BEFORE UPDATE ON fin_dimension_set
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_dimension_set is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_dimension_set
BEFORE DELETE ON fin_dimension_set
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_dimension_set is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_fin_dimension_set_entry
BEFORE UPDATE ON fin_dimension_set_entry
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_dimension_set_entry is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_dimension_set_entry
BEFORE DELETE ON fin_dimension_set_entry
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_dimension_set_entry is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_fin_settlement_allocation
BEFORE UPDATE ON fin_settlement_allocation
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_settlement_allocation is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_settlement_allocation
BEFORE DELETE ON fin_settlement_allocation
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_settlement_allocation is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_sys_audit_record
BEFORE UPDATE ON sys_audit_record
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on sys_audit_record is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_sys_audit_record
BEFORE DELETE ON sys_audit_record
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on sys_audit_record is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_pii_vault_destruction_act
BEFORE UPDATE ON pii_vault_destruction_act
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on pii_vault_destruction_act is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_pii_vault_destruction_act
BEFORE DELETE ON pii_vault_destruction_act
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on pii_vault_destruction_act is prohibited'); END;
