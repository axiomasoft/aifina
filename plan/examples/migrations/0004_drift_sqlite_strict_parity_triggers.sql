-- =============================================================================
-- AiFina 2.0 — Reference Migration 0004 (`aifina-store-sqlite`: rusqlite +
-- sqlite3mc 2.7.1, SQLite >= 3.54 STRICT WAL; legacy filename retained for links)
-- Byte-Exact Dialect Parity with PostgreSQL 19.0 (Traps T01..T14, ADR-005, ADR-072)
-- Includes STRICT & WITHOUT ROWID Tables, Prefixed ULID PKs (30..31 chars),
-- Multidimensional Period Locks, Deferred Seal Dual-Balance (I1a + I1b),
-- O(1) Red & Counter Storno Ceiling (`fin_storno_ceiling`, I3), Sentinel-Free
-- Bitemporal Non-Overlap, N-ary 76.АВ Settlement Clearing, 6-Table 152-FZ
-- PII Vault & WORM Append-Only Guards
-- =============================================================================
-- Mandatory Connection Prologue in Standalone / On-Prem SQLite (sqlite3mc 2.7.1):
--   PRAGMA cipher = 'chacha20';
--   PRAGMA hexkey = '<64_hex_dek>';
--   SELECT cipher FROM pragma_cipher;        -- Barrier 1: must return 'chacha20'
--   SELECT count(*) FROM sqlite_master;      -- Barrier 2: verify page-1 Poly1305 MAC
--   PRAGMA trusted_schema = OFF;
--   PRAGMA cell_size_check = ON;
--   PRAGMA memory_security = ON;
--   PRAGMA temp_store = MEMORY;
--   PRAGMA journal_mode = WAL;
--   PRAGMA synchronous = NORMAL;
--   PRAGMA foreign_keys = ON;
--   SELECT foreign_keys FROM pragma_foreign_keys; -- Barrier 3: must return 1
--   PRAGMA defer_foreign_keys = OFF;
--   PRAGMA busy_timeout = 5000;
-- =============================================================================

PRAGMA foreign_keys = ON;
PRAGMA recursive_triggers = ON; -- run DELETE guards on INSERT OR REPLACE

-- -----------------------------------------------------------------------------
-- 1. Baseline Currencies, Organization, Period Locks, Catalogs & Audit (STRICT)
-- -----------------------------------------------------------------------------
CREATE TABLE ref_currency (
    id                      TEXT    NOT NULL PRIMARY KEY,
    code                    TEXT    NOT NULL UNIQUE CHECK (length(code) = 3),
    numeric_code            TEXT    NOT NULL CHECK (length(numeric_code) = 3),
    minor_exponent          INTEGER NOT NULL CHECK (minor_exponent BETWEEN 0 AND 4),
    rounding_mode_amount    TEXT    NOT NULL
        CHECK (rounding_mode_amount IN ('HALF_UP', 'HALF_EVEN', 'FLOOR', 'CEIL', 'WHOLE_UNIT_HALF_UP')),
    rounding_mode_price     TEXT    NOT NULL
        CHECK (rounding_mode_price IN ('HALF_UP', 'HALF_EVEN', 'FLOOR', 'CEIL', 'WHOLE_UNIT_HALF_UP')),
    created_at              INTEGER NOT NULL
) STRICT;

CREATE TABLE core_organization (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    created_at              INTEGER NOT NULL,
    name                    TEXT    NOT NULL,
    country_jurisdiction_id TEXT    NOT NULL,
    functional_currency     TEXT    NOT NULL REFERENCES ref_currency (code),
    self_party_id           TEXT,
    org_kind                TEXT    NOT NULL DEFAULT 'LEGAL_ENTITY'
        CHECK (org_kind IN ('LEGAL_ENTITY', 'SOLE_PROPRIETOR', 'VIRTUAL_ELIMINATION')),
    tenant_account_id       TEXT,
    placement_epoch         INTEGER NOT NULL DEFAULT 1 CHECK (placement_epoch >= 1),
    write_fence_state       TEXT    NOT NULL DEFAULT 'ACTIVE'
        CHECK (write_fence_state IN ('ACTIVE', 'DRAINING_FREEZE', 'MOVED_READ_ONLY', 'ARCHIVED_READ_ONLY')),
    settings                TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(settings) = 1),
    period_locked_until     INTEGER,
    deleted_at              INTEGER,
    CHECK (org_kind <> 'VIRTUAL_ELIMINATION' OR self_party_id IS NULL)
) STRICT;

CREATE TABLE fin_period_lock (
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code                   TEXT    NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    period_id                   TEXT    NOT NULL CHECK (length(period_id) = 7 AND date(period_id || '-01', '+0 days') IS (period_id || '-01')),
    lock_status                 TEXT    NOT NULL DEFAULT 'OPEN'
        CHECK (lock_status IN ('OPEN', 'SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')),
    lock_epoch                  INTEGER NOT NULL DEFAULT 1 CHECK (lock_epoch >= 1),
    dual_control_reopen_token   TEXT,
    updated_by                  TEXT    NOT NULL,
    updated_at                  INTEGER NOT NULL,
    PRIMARY KEY (org_id, book_code, period_id)
) STRICT, WITHOUT ROWID;

-- GL projection. The universal tax_period_lock is versioned by filing unit (v2/02).
CREATE TABLE fin_tax_period_lock (
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    tax_regime                  TEXT    NOT NULL
        CHECK (tax_regime IN ('VAT', 'PROFIT_TAX', 'USN', 'NDFL_RSV', 'PROPERTY_LAND_TRANSPORT')),
    period_id                   TEXT    NOT NULL CHECK (length(period_id) BETWEEN 6 AND 7),
    lock_status                 TEXT    NOT NULL DEFAULT 'OPEN'
        CHECK (lock_status IN ('OPEN', 'DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED')),
    base_snapshot_id            TEXT,
    lock_epoch                  INTEGER NOT NULL DEFAULT 1 CHECK (lock_epoch >= 1),
    updated_by                  TEXT    NOT NULL,
    updated_at                  INTEGER NOT NULL,
    CHECK (lock_status = 'OPEN' OR (base_snapshot_id IS NOT NULL AND length(trim(base_snapshot_id)) > 0)),
    PRIMARY KEY (org_id, tax_regime, period_id)
) STRICT, WITHOUT ROWID;

-- One durable permission per approved reopen at the current epoch. The protected
-- handler records a completed authz decision and verifies the two actors' scopes.
CREATE TABLE fin_period_reopen_approval (
    org_id TEXT NOT NULL,
    book_code TEXT NOT NULL,
    period_id TEXT NOT NULL,
    lock_epoch INTEGER NOT NULL CHECK (lock_epoch >= 1),
    approval_id TEXT NOT NULL,
    requester_id TEXT NOT NULL,
    approver_id TEXT NOT NULL CHECK (approver_id <> requester_id),
    PRIMARY KEY (org_id, approval_id),
    UNIQUE (org_id, book_code, period_id, lock_epoch),
    FOREIGN KEY (org_id, book_code, period_id)
        REFERENCES fin_period_lock (org_id, book_code, period_id)
) STRICT, WITHOUT ROWID;

-- Issued inside the posting TX by the trusted period handler after PDP / run admission.
-- SQLite restricts writes to this table to that handler on the private writer connection.
CREATE TABLE fin_soft_post_admission (
    org_id TEXT NOT NULL,
    book_code TEXT NOT NULL,
    period_id TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    lock_epoch INTEGER NOT NULL CHECK (lock_epoch >= 1),
    close_run_id TEXT,
    override_reason TEXT,
    PRIMARY KEY (org_id, entry_id),
    FOREIGN KEY (org_id, book_code, period_id)
        REFERENCES fin_period_lock (org_id, book_code, period_id),
    CHECK ((close_run_id IS NOT NULL AND override_reason IS NULL) OR
           (close_run_id IS NULL AND override_reason IS NOT NULL AND length(trim(override_reason)) > 0))
) STRICT, WITHOUT ROWID;

CREATE TABLE ref_direction (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT    NOT NULL,
    contract_kind           TEXT    NOT NULL
        CHECK (contract_kind IN (
            'BUYER', 'SUPPLIER', 'COMMISSION_PRINCIPAL', 'COMMISSION_AGENT',
            'LOAN_ISSUED', 'LOAN_RECEIVED', 'LEASE_FSBU25', 'CONSTRUCTION_PBU2', 'GOV_IGK_44_223'
        )),
    number                  TEXT    NOT NULL,
    signed_on               TEXT    NOT NULL CHECK (length(signed_on) = 10 AND date(signed_on, '+0 days') IS signed_on),
    valid_to                TEXT    CHECK (valid_to IS NULL OR (length(valid_to) = 10 AND date(valid_to, '+0 days') IS valid_to)),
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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

CREATE INDEX sys_audit_org_created_idx ON sys_audit_record (org_id, created_at, id);

-- -----------------------------------------------------------------------------
-- 2. Chart of Accounts & Bitemporal Tables (STRICT, Trap T10 & T11)
-- -----------------------------------------------------------------------------
CREATE TABLE fin_account (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    code                    TEXT    NOT NULL,
    book_scope              TEXT    NOT NULL DEFAULT 'RSBU'
        CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED')),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, book_scope, code)
) STRICT;

CREATE TABLE fin_account_version (
    id                          TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
            'none', 'monetary_spot', 'monetary_deferred_nu', 'contract_driven',
            'net_foreign_investment', 'non_monetary_historical'
        )),
    pbu18_category              TEXT    NOT NULL DEFAULT 'excluded',
    subkonto_schema             TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(subkonto_schema) = 1),
    valid_from                  TEXT    NOT NULL CHECK (length(valid_from) = 10 AND date(valid_from, '+0 days') IS valid_from),
    valid_to                    TEXT    CHECK (valid_to IS NULL OR (length(valid_to) = 10 AND date(valid_to, '+0 days') IS valid_to)),
    recorded_at                 INTEGER NOT NULL,
    superseded_at               INTEGER,
    superseded_by_id            TEXT,
    created_at                  INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, account_id)       REFERENCES fin_account         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES fin_account_version (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    asset_id                TEXT    NOT NULL CHECK (length(asset_id) BETWEEN 30 AND 31),
    gross_cost_bu_minor     INTEGER NOT NULL CHECK (gross_cost_bu_minor >= 0),
    salvage_value_bu_minor  INTEGER NOT NULL DEFAULT 0 CHECK (salvage_value_bu_minor >= 0 AND salvage_value_bu_minor <= gross_cost_bu_minor),
    useful_life_months_bu   INTEGER NOT NULL CHECK (useful_life_months_bu > 0),
    depr_method_bu          TEXT    NOT NULL CHECK (depr_method_bu IN ('LINEAR', 'DIMINISHING', 'UNITS_OF_PRODUCTION')),
    valid_from              TEXT    NOT NULL CHECK (length(valid_from) = 10 AND date(valid_from, '+0 days') IS valid_from),
    valid_to                TEXT    CHECK (valid_to IS NULL OR (length(valid_to) = 10 AND date(valid_to, '+0 days') IS valid_to)),
    recorded_at             INTEGER NOT NULL,
    superseded_at           INTEGER,
    superseded_by_id        TEXT,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES fa_asset_revision (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from)
) STRICT;

CREATE INDEX fa_asset_revision_active_idx
    ON fa_asset_revision (org_id, asset_id, valid_from)
    WHERE superseded_by_id IS NULL;

CREATE TABLE party_identifier_scheme (
    id                      TEXT    NOT NULL PRIMARY KEY,
    scheme_key              TEXT    NOT NULL UNIQUE,
    validation              TEXT    NOT NULL,
    created_at              INTEGER NOT NULL
) STRICT;

CREATE TABLE party_identifier (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT    NOT NULL,
    scheme_id               TEXT    NOT NULL REFERENCES party_identifier_scheme (id),
    value                   TEXT    NOT NULL,
    source                  TEXT    NOT NULL,
    valid_from              INTEGER NOT NULL,
    valid_to                INTEGER,
    recorded_at             INTEGER NOT NULL,
    superseded_at           INTEGER,
    superseded_by_id        TEXT,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)         REFERENCES party_party      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES party_identifier (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from)
) STRICT;

CREATE INDEX party_identifier_active_idx
    ON party_identifier (org_id, party_id, scheme_id, valid_from)
    WHERE superseded_by_id IS NULL;

-- -----------------------------------------------------------------------------
-- 3. Universal Journal, BLAKE3 Dimensions, Corr Pairs & Storno Ceiling (T12)
-- -----------------------------------------------------------------------------
CREATE TABLE fin_dimension_set (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    target_ulid             TEXT    NOT NULL CHECK (length(target_ulid) BETWEEN 30 AND 31),
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT
) STRICT, WITHOUT ROWID;

CREATE INDEX fin_dim_entry_reverse_lookup_idx
    ON fin_dimension_set_entry (org_id, dim_type_code, target_ulid, dimension_set_id);

-- Circular deferred FK (`T12`): `fin_journal_entry` MUST be matched by a `fin_entry_seal` row before COMMIT
CREATE TABLE fin_journal_entry (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    seal_entry_id           TEXT    NOT NULL CHECK (seal_entry_id = id),
    book_code               TEXT    NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_group_id        TEXT    NOT NULL CHECK (length(posting_group_id) BETWEEN 30 AND 31),
    recon_bridge_code       TEXT    NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION',
            'PRIOR_PERIOD_RESTATEMENT_84'
        )),
    entry_kind              TEXT    NOT NULL DEFAULT 'regular'
        CHECK (entry_kind IN (
            'regular', 'storno', 'settlement_clearing', 'settlement_reclass',
            'fx_revaluation', 'cost_adjustment', 'month_close', 'year_reformation',
            'opening_balance', 'vgo_elimination'
        )),
    storno_mode             TEXT    NOT NULL DEFAULT 'red_negative'
        CHECK (storno_mode IN ('red_negative', 'counter_entry')),
    storno_scope            TEXT
        CHECK (storno_scope IS NULL OR storno_scope IN ('full', 'partial')),
    is_red_storno           INTEGER NOT NULL DEFAULT 0 CHECK (is_red_storno IN (0, 1)),
    reversal_of_id          TEXT,
    document_id             TEXT,
    close_run_id            TEXT,
    economic_date           TEXT    NOT NULL CHECK (length(economic_date) = 10 AND date(economic_date, '+0 days') IS economic_date),
    edo_received_on         TEXT CHECK (edo_received_on IS NULL OR (length(edo_received_on) = 10 AND date(edo_received_on, '+0 days') IS edo_received_on)),
    doc_signed_on           TEXT    CHECK (doc_signed_on IS NULL OR (length(doc_signed_on) = 10 AND date(doc_signed_on, '+0 days') IS doc_signed_on)),
    occurred_on             TEXT    NOT NULL CHECK (length(occurred_on) = 10 AND date(occurred_on, '+0 days') IS occurred_on),
    posting_period          TEXT    NOT NULL CHECK (length(posting_period) = 7 AND posting_period = substr(occurred_on, 1, 7)),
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
    UNIQUE (org_id, id, book_code),
    UNIQUE (org_id, book_code, sequence),
    FOREIGN KEY (org_id, reversal_of_id, book_code) REFERENCES fin_journal_entry (org_id, id, book_code) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, seal_entry_id)             REFERENCES fin_entry_seal    (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED,
    CHECK (
        (entry_kind = 'storno' AND reversal_of_id IS NOT NULL AND storno_scope IS NOT NULL
            AND ((storno_mode = 'red_negative' AND is_red_storno = 1)
              OR (storno_mode = 'counter_entry' AND is_red_storno = 0)))
        OR
        (entry_kind <> 'storno' AND reversal_of_id IS NULL AND storno_scope IS NULL AND is_red_storno = 0)
    )
) STRICT;

CREATE UNIQUE INDEX fin_entry_idempotency_uq
    ON fin_journal_entry (org_id, book_code, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE UNIQUE INDEX fin_entry_full_storno_once_uq
    ON fin_journal_entry (org_id, book_code, reversal_of_id)
    WHERE entry_kind = 'storno' AND storno_scope = 'full' AND reversal_of_id IS NOT NULL;

CREATE INDEX fin_entry_org_book_period_idx
    ON fin_journal_entry (org_id, book_code, posting_period, occurred_on, id);

CREATE INDEX fin_entry_posting_group_idx
    ON fin_journal_entry (org_id, posting_group_id);

CREATE TABLE fin_entry_seal (
    org_id                  TEXT    NOT NULL,
    entry_id                TEXT    NOT NULL,
    sealed_at               INTEGER NOT NULL,
    PRIMARY KEY (org_id, entry_id),
    FOREIGN KEY (org_id, entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
) STRICT, WITHOUT ROWID;

CREATE TABLE fin_journal_line (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT    NOT NULL,
    book_code               TEXT    NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    line_no                 INTEGER NOT NULL CHECK (line_no BETWEEN 1 AND 9000),
    side                    TEXT    NOT NULL CHECK (side IN ('debit', 'credit')),
    account_version_id      TEXT    NOT NULL,
    currency                TEXT    NOT NULL REFERENCES ref_currency (code),
    amount_minor            INTEGER NOT NULL CHECK (amount_minor BETWEEN -999999999999999 AND 999999999999999),
    base_amount_minor       INTEGER NOT NULL CHECK (base_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    nu_amount_minor         INTEGER NOT NULL DEFAULT 0 CHECK (nu_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    qty_micro               INTEGER NOT NULL DEFAULT 0 CHECK (qty_micro BETWEEN -999999999999999 AND 999999999999999),
    party_id                TEXT,
    contract_id             TEXT,
    direction_id            TEXT,
    article_id              TEXT,
    dimension_set_id        TEXT,
    open_item_id            TEXT,
    is_red_storno           INTEGER NOT NULL DEFAULT 0 CHECK (is_red_storno IN (0, 1)),
    storno_of_line_id       TEXT,
    recon_bridge_code       TEXT    NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION',
            'PRIOR_PERIOD_RESTATEMENT_84'
        )),
    pbu18_origin            TEXT    NOT NULL DEFAULT 'pnl_99'
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    tax_diff_code           TEXT
        CHECK (tax_diff_code IS NULL OR tax_diff_code IN (
            'PERM_ART270_NONDED', 'PERM_ART264_CAP_EXCESS', 'PERM_ART54_PRIOR_YEAR_RATE',
            'PERM_ART251_EXEMPT', 'PERM_ART251_INCOME_EXEMPT_NEG', 'STRUCT_VAT_EXTRACTION',
            'TEMP_CARRYING_DIFF', 'TEMP_LOSS_283', 'RATE_CHANGE_REMEASURE'
        )),
    tax_calculation_id      TEXT,
    is_sensitive_entry      INTEGER NOT NULL DEFAULT 0 CHECK (is_sensitive_entry IN (0, 1)),
    ext                     TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(ext) = 1),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    UNIQUE (org_id, entry_id, line_no),
    FOREIGN KEY (org_id, entry_id, book_code) REFERENCES fin_journal_entry   (org_id, id, book_code) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_version_id)  REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, party_id)            REFERENCES party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)         REFERENCES cat_contract        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)        REFERENCES ref_direction       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)          REFERENCES ref_article         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, dimension_set_id)    REFERENCES fin_dimension_set   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, open_item_id)        REFERENCES fin_open_item       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, storno_of_line_id)   REFERENCES fin_journal_line    (org_id, id) ON DELETE RESTRICT,
    CHECK (is_red_storno = 0 OR storno_of_line_id IS NOT NULL),
    CHECK (
        (is_red_storno = 0 AND amount_minor >= 0 AND base_amount_minor >= 0 AND nu_amount_minor >= 0 AND qty_micro >= 0
            AND (base_amount_minor > 0 OR nu_amount_minor > 0 OR amount_minor > 0 OR qty_micro > 0))
        OR
        (is_red_storno = 1 AND amount_minor <= 0 AND base_amount_minor <= 0 AND nu_amount_minor <= 0 AND qty_micro <= 0
            AND (base_amount_minor < 0 OR nu_amount_minor < 0 OR amount_minor < 0 OR qty_micro < 0))
    )
) STRICT;

CREATE INDEX fin_line_account_covering_idx
    ON fin_journal_line (org_id, book_code, account_version_id, side, base_amount_minor, nu_amount_minor, party_id, contract_id, direction_id, article_id);

CREATE INDEX fin_line_party_contract_idx
    ON fin_journal_line (org_id, book_code, party_id, contract_id)
    WHERE party_id IS NOT NULL;

CREATE INDEX fin_line_storno_target_idx
    ON fin_journal_line (org_id, storno_of_line_id)
    WHERE storno_of_line_id IS NOT NULL;

CREATE TABLE fin_journal_corr_pair (
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT    NOT NULL,
    pair_no                 INTEGER NOT NULL CHECK (pair_no BETWEEN 1 AND 9000),
    book_code               TEXT    NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    debit_line_no           INTEGER NOT NULL,
    credit_line_no          INTEGER NOT NULL,
    debit_account_ver_id    TEXT    NOT NULL,
    credit_account_ver_id   TEXT    NOT NULL,
    base_amount_minor       INTEGER NOT NULL CHECK (base_amount_minor BETWEEN -999999999999999 AND 999999999999999 AND base_amount_minor <> 0),
    nu_amount_minor         INTEGER NOT NULL DEFAULT 0 CHECK (nu_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    is_sensitive_entry      INTEGER NOT NULL DEFAULT 0 CHECK (is_sensitive_entry IN (0, 1)),
    created_at              INTEGER NOT NULL,
    PRIMARY KEY (org_id, entry_id, pair_no),
    FOREIGN KEY (org_id, entry_id, book_code)      REFERENCES fin_journal_entry   (org_id, id, book_code) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, entry_id, debit_line_no)  REFERENCES fin_journal_line    (org_id, entry_id, line_no) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, entry_id, credit_line_no) REFERENCES fin_journal_line    (org_id, entry_id, line_no) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, debit_account_ver_id)     REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, credit_account_ver_id)    REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT
) STRICT, WITHOUT ROWID;

CREATE TABLE fin_storno_ceiling (
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    orig_line_id            TEXT    NOT NULL,
    book_code               TEXT    NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    cum_amount_minor        INTEGER NOT NULL DEFAULT 0 CHECK (cum_amount_minor >= 0),
    cum_base_minor          INTEGER NOT NULL DEFAULT 0 CHECK (cum_base_minor >= 0),
    cum_nu_minor            INTEGER NOT NULL DEFAULT 0 CHECK (cum_nu_minor >= 0),
    cum_qty_micro           INTEGER NOT NULL DEFAULT 0 CHECK (cum_qty_micro >= 0),
    updated_at              INTEGER NOT NULL,
    PRIMARY KEY (org_id, orig_line_id),
    FOREIGN KEY (org_id, orig_line_id) REFERENCES fin_journal_line (org_id, id) ON DELETE RESTRICT
) STRICT, WITHOUT ROWID;

-- Read-only compatibility alias; all writes target physical table `fin_journal_line`
CREATE VIEW fin_posting_line AS SELECT * FROM fin_journal_line;

-- Tier 1 & Tier 3 SKD 2.0 Rollup Cubes (`STRICT, WITHOUT ROWID` parity, ADR-052)
CREATE TABLE rpt_rollup_account_day (
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE CASCADE,
    book_code               TEXT    NOT NULL,
    occurred_on             TEXT    NOT NULL CHECK (length(occurred_on) = 10 AND date(occurred_on, '+0 days') IS occurred_on),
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
-- 4. Open Items (`76.АВ/76.ВА`), N-ary Clearing & 6-Table 152-FZ PII Vault (`STRICT`)
-- -----------------------------------------------------------------------------
CREATE TABLE fin_open_item (
    id                          TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code                   TEXT    NOT NULL DEFAULT 'RSBU' CHECK (book_code IN ('RSBU', 'MGMT')),
    item_kind                   TEXT    NOT NULL CHECK (item_kind IN (
        'AR_INVOICE', 'AR_ADVANCE', 'AP_BILL', 'AP_ADVANCE',
        'AR_CREDIT_MEMO', 'AP_DEBIT_MEMO', 'AR_OVERPAYMENT', 'AP_OVERPAYMENT'
    )),
    party_id                    TEXT    NOT NULL,
    contract_id                 TEXT    NOT NULL,
    agency_principal_party_id   TEXT,
    source_document_id          TEXT    NOT NULL,
    source_entry_id             TEXT    NOT NULL,
    economic_date               TEXT    NOT NULL CHECK (length(economic_date) = 10 AND date(economic_date, '+0 days') IS economic_date),
    currency                    TEXT    NOT NULL REFERENCES ref_currency (code),
    fx_settlement_mode          TEXT    NOT NULL DEFAULT 'NONE'
        CHECK (fx_settlement_mode IN ('NONE', 'MONETARY_SPOT', 'ADVANCE_HISTORICAL_LOCKED', 'UE_CONTRACT_RATE')),
    orig_amount_minor           INTEGER NOT NULL CHECK (orig_amount_minor > 0),
    open_amount_minor           INTEGER NOT NULL CHECK (open_amount_minor >= 0 AND open_amount_minor <= orig_amount_minor),
    orig_bu_base_minor          INTEGER NOT NULL CHECK (orig_bu_base_minor >= 0),
    open_bu_base_minor          INTEGER NOT NULL CHECK (open_bu_base_minor >= 0 AND open_bu_base_minor <= orig_bu_base_minor),
    orig_nu_base_minor          INTEGER NOT NULL CHECK (orig_nu_base_minor >= 0),
    open_nu_base_minor          INTEGER NOT NULL CHECK (open_nu_base_minor >= 0 AND open_nu_base_minor <= orig_nu_base_minor),
    -- These two account codes instantiate the RU profile. Production resolves the
    -- advance-VAT role from the pinned CoA version for this organization and book.
    vat_rate_code               TEXT,
    vat_subaccount_code         TEXT    CHECK (vat_subaccount_code IS NULL OR vat_subaccount_code IN ('76.АВ', '76.ВА')),
    orig_vat_minor              INTEGER NOT NULL DEFAULT 0 CHECK (orig_vat_minor >= 0),
    open_vat_minor              INTEGER NOT NULL DEFAULT 0 CHECK (open_vat_minor >= 0 AND open_vat_minor <= orig_vat_minor),
    advance_vat_invoice_id      TEXT,
    status                      TEXT    NOT NULL DEFAULT 'OPEN' CHECK (status IN ('OPEN', 'CLEARED', 'WRITTEN_OFF')),
    created_at                  INTEGER NOT NULL,
    updated_at                  INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)                  REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)               REFERENCES cat_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, agency_principal_party_id) REFERENCES party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id)           REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (item_kind = 'AR_ADVANCE' AND (orig_vat_minor = 0 OR (vat_subaccount_code IS NOT NULL AND vat_subaccount_code = '76.АВ')))
        OR (item_kind = 'AP_ADVANCE' AND (orig_vat_minor = 0 OR (vat_subaccount_code IS NOT NULL AND vat_subaccount_code = '76.ВА')))
        OR (item_kind NOT IN ('AR_ADVANCE', 'AP_ADVANCE') AND vat_subaccount_code IS NULL AND orig_vat_minor = 0 AND open_vat_minor = 0)
    ),
    CHECK (
        (open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0 AND status <> 'OPEN')
        OR (open_amount_minor > 0 AND status = 'OPEN')
    )
) STRICT;

CREATE INDEX fin_open_item_active_fifo_idx
    ON fin_open_item (org_id, book_code, party_id, contract_id, item_kind, economic_date, id)
    WHERE status = 'OPEN';

CREATE TABLE fin_settlement_batch (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT    NOT NULL CHECK (book_code IN ('RSBU', 'MGMT')),
    batch_kind              TEXT    NOT NULL DEFAULT 'CLEARING'
        CHECK (batch_kind IN ('CLEARING', 'TRIPARTITE_NETTING', 'UKD_ADJUSTMENT', 'UNALLOCATION', 'WRITE_OFF')),
    allocation_mode         TEXT    NOT NULL
        CHECK (allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass', 'tripartite_410gk', 'unallocation_storno')),
    expected_legs           INTEGER NOT NULL CHECK (expected_legs BETWEEN 1 AND 1000),
    reversal_of_batch_id    TEXT,
    clearing_entry_id       TEXT    NOT NULL,
    vat_deduction_entry_id  TEXT,
    fx_realized_entry_id    TEXT,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    CHECK ((batch_kind = 'UNALLOCATION') = (reversal_of_batch_id IS NOT NULL)),
    CHECK ((batch_kind = 'UNALLOCATION') = (allocation_mode = 'unallocation_storno')),
    CHECK (reversal_of_batch_id IS NULL OR reversal_of_batch_id <> id),
    UNIQUE (org_id, reversal_of_batch_id),
    FOREIGN KEY (org_id, id, expected_legs) REFERENCES fin_settlement_leg (org_id, batch_id, leg_no) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (org_id, reversal_of_batch_id)   REFERENCES fin_settlement_batch (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, clearing_entry_id)      REFERENCES fin_journal_entry    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, vat_deduction_entry_id) REFERENCES fin_journal_entry    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, fx_realized_entry_id)   REFERENCES fin_journal_entry    (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE fin_settlement_leg (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    batch_id                TEXT    NOT NULL,
    leg_no                  INTEGER NOT NULL CHECK (leg_no BETWEEN 1 AND 1000),
    open_item_id            TEXT    NOT NULL,
    leg_role                TEXT    NOT NULL CHECK (leg_role IN ('DEBIT_OBLIGATION', 'CREDIT_SETTLEMENT')),
    delta_amount_minor      INTEGER NOT NULL CHECK (delta_amount_minor <> 0),
    delta_bu_base_minor     INTEGER NOT NULL,
    delta_nu_base_minor     INTEGER NOT NULL,
    delta_vat_minor         INTEGER NOT NULL DEFAULT 0,
    created_at              INTEGER NOT NULL,
    CHECK (delta_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_bu_base_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_nu_base_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_vat_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK ((delta_amount_minor > 0 AND delta_bu_base_minor >= 0 AND delta_nu_base_minor >= 0 AND delta_vat_minor >= 0)
        OR (delta_amount_minor < 0 AND delta_bu_base_minor <= 0 AND delta_nu_base_minor <= 0 AND delta_vat_minor <= 0)),
    UNIQUE (org_id, batch_id, leg_no),
    UNIQUE (org_id, batch_id, open_item_id),
    FOREIGN KEY (org_id, batch_id)     REFERENCES fin_settlement_batch (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, open_item_id) REFERENCES fin_open_item        (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE VIEW fin_settlement_allocation AS
SELECT
    b.id,
    b.org_id,
    b.book_code,
    inv.open_item_id             AS invoice_item_id,
    adv.open_item_id             AS advance_item_id,
    b.allocation_mode,
    ABS(inv.delta_amount_minor)  AS allocated_amount_minor,
    ABS(inv.delta_bu_base_minor) AS allocated_bu_base_minor,
    ABS(adv.delta_vat_minor)     AS allocated_vat_minor,
    b.clearing_entry_id,
    b.vat_deduction_entry_id,
    b.fx_realized_entry_id,
    b.created_at
FROM fin_settlement_batch b
JOIN fin_settlement_leg inv
  ON inv.org_id = b.org_id AND inv.batch_id = b.id AND inv.leg_role = 'DEBIT_OBLIGATION'
JOIN fin_settlement_leg adv
  ON adv.org_id = b.org_id AND adv.batch_id = b.id AND adv.leg_role = 'CREDIT_SETTLEMENT'
WHERE b.expected_legs = 2;

CREATE TABLE pii_vault_subject (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT,
    subject_category        TEXT    NOT NULL
        CHECK (subject_category IN ('EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROPRIETOR', 'B2C_CLIENT', 'CANDIDATE', 'MCHD_SIGNER')),
    vault_status            TEXT    NOT NULL DEFAULT 'ACTIVE'
        CHECK (vault_status IN ('ACTIVE', 'RESTRICTED_LEGAL_HOLD', 'CRYPTO_SHREDDED')),
    max_retention_basis     TEXT    NOT NULL
        CHECK (max_retention_basis IN (
            'CANDIDATE_30D', 'PDN_CONSENT_3Y', 'FZ402_NK_5Y', 'PRI236_INS_6Y',
            'NK_LOSS_15Y', 'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'FZ125_HR_50Y', 'FZ125_HR_75Y'
        )),
    effective_retain_until  TEXT    CHECK (effective_retain_until IS NULL OR (length(effective_retain_until) = 10 AND date(effective_retain_until, '+0 days') IS effective_retain_until)),
    active_fz402_hold       INTEGER NOT NULL DEFAULT 0 CHECK (active_fz402_hold IN (0, 1)),
    litigation_hold         INTEGER NOT NULL DEFAULT 0 CHECK (litigation_hold IN (0, 1)),
    consent_revoked_at      INTEGER,
    shredded_at             INTEGER,
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (effective_retain_until IS NOT NULL OR active_fz402_hold = 1 OR litigation_hold = 1),
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL AND effective_retain_until IS NOT NULL
            AND active_fz402_hold = 0 AND litigation_hold = 0)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
) STRICT;

CREATE TABLE pii_vault_retention_hold (
    id                          TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id                  TEXT    NOT NULL,
    hold_basis                  TEXT    NOT NULL
        CHECK (hold_basis IN (
            'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'LITIGATION_HOLD'
        )),
    hold_ref_id                 TEXT    NOT NULL,
    retain_years_after_release  INTEGER NOT NULL DEFAULT 5 CHECK (retain_years_after_release BETWEEN 0 AND 75),
    opened_at                   INTEGER NOT NULL,
    released_at                 INTEGER,
    UNIQUE (org_id, subject_id, hold_basis, hold_ref_id),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE pii_vault_key (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    FOREIGN KEY (org_id, key_id)     REFERENCES pii_vault_key     (org_id, id) ON DELETE RESTRICT,
    CHECK ((nonce_24b IS NULL) = (ciphertext_blob IS NULL))
) STRICT;

CREATE TABLE pii_vault_blind_index (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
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
    retain_act_until        TEXT    NOT NULL CHECK (length(retain_act_until) = 10 AND date(retain_act_until, '+0 days') IS retain_act_until),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, act_number),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE VIEW pii_destruction_act AS SELECT * FROM pii_vault_destruction_act;

-- -----------------------------------------------------------------------------
-- 5. SQLite Parity Triggers: Write Fence, Period Locks, Dual-Balance Seal,
--    Storno Ceiling (I3), Sentinel-Free Bitemporal, Clearing & 402-FZ PII Hold
-- -----------------------------------------------------------------------------

-- 5.0 Organization monotonic invariants & Period Lock state machine
CREATE TRIGGER trg_sqlite_core_org_invariants
BEFORE UPDATE ON core_organization
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN NEW.placement_epoch < OLD.placement_epoch
        THEN RAISE(ABORT, 'ERR_PLACEMENT_EPOCH_ROLLBACK')
        WHEN OLD.period_locked_until IS NOT NULL
         AND (NEW.period_locked_until IS NULL OR NEW.period_locked_until < OLD.period_locked_until)
        THEN RAISE(ABORT, 'ERR_PERIOD_LOCK_WATERMARK_ROLLBACK')
    END;
END;

CREATE TRIGGER trg_sqlite_fin_period_lock_transitions
BEFORE UPDATE ON fin_period_lock
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN OLD.lock_status = 'BFO_APPROVED_SEALED'
        THEN RAISE(ABORT, 'ERR_SEALED_BFO_IMMUTABLE')
        WHEN NEW.lock_epoch <> OLD.lock_epoch + 1
        THEN RAISE(ABORT, 'ERR_PERIOD_LOCK_EPOCH_ROLLBACK')
        WHEN (NEW.org_id, NEW.book_code, NEW.period_id) <> (OLD.org_id, OLD.book_code, OLD.period_id)
        THEN RAISE(ABORT, 'ERR_PERIOD_LOCK_KEY_CHANGE')
        WHEN NEW.lock_status <> OLD.lock_status AND (OLD.lock_status, NEW.lock_status) NOT IN (
            ('OPEN', 'SOFT_CLOSED'), ('SOFT_CLOSED', 'HARD_CLOSED'),
            ('HARD_CLOSED', 'SOFT_CLOSED'), ('HARD_CLOSED', 'BFO_APPROVED_SEALED')
        ) THEN RAISE(ABORT, 'ERR_PERIOD_LOCK_TRANSITION')
        WHEN OLD.lock_status = 'HARD_CLOSED' AND NEW.lock_status = 'SOFT_CLOSED'
         AND NOT EXISTS (
                SELECT 1 FROM fin_period_reopen_approval a
                WHERE a.org_id = OLD.org_id AND a.book_code = OLD.book_code AND a.period_id = OLD.period_id
                  AND a.lock_epoch = OLD.lock_epoch AND a.approval_id = NEW.dual_control_reopen_token
            )
        THEN RAISE(ABORT, 'ERR_PERIOD_REOPEN_DUAL_CONTROL_REQUIRED')
    END;
END;

CREATE TRIGGER trg_sqlite_fin_period_lock_delete BEFORE DELETE ON fin_period_lock
BEGIN
    SELECT CASE WHEN OLD.lock_status = 'BFO_APPROVED_SEALED'
        THEN RAISE(ABORT, 'ERR_SEALED_BFO_IMMUTABLE') ELSE RAISE(ABORT, 'ERR_PERIOD_LOCK_DELETE') END;
END;

CREATE TRIGGER trg_sqlite_tax_period_lock_transitions
BEFORE UPDATE ON fin_tax_period_lock
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN OLD.lock_status = 'CAMERAL_CLOSED_SEALED'
        THEN RAISE(ABORT, 'ERR_TAX_PERIOD_SEALED_IRREVERSIBLE')
        WHEN NEW.lock_epoch <> OLD.lock_epoch + 1
        THEN RAISE(ABORT, 'ERR_PERIOD_LOCK_EPOCH_ROLLBACK')
        WHEN (NEW.org_id, NEW.tax_regime, NEW.period_id) <> (OLD.org_id, OLD.tax_regime, OLD.period_id)
          OR (OLD.lock_status <> 'OPEN' AND NEW.base_snapshot_id IS NOT OLD.base_snapshot_id)
        THEN RAISE(ABORT, 'ERR_TAX_LOCK_IDENTITY_CHANGE')
        WHEN OLD.lock_status <> NEW.lock_status AND (OLD.lock_status, NEW.lock_status) NOT IN (
            ('OPEN', 'DECLARATION_FILED'), ('DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED')
        ) THEN RAISE(ABORT, 'ERR_TAX_PERIOD_LOCK_TRANSITION')
    END;
END;

CREATE TRIGGER trg_sqlite_tax_period_lock_delete BEFORE DELETE ON fin_tax_period_lock
BEGIN
    SELECT CASE WHEN OLD.lock_status = 'CAMERAL_CLOSED_SEALED'
        THEN RAISE(ABORT, 'ERR_TAX_PERIOD_SEALED_IRREVERSIBLE') ELSE RAISE(ABORT, 'ERR_PERIOD_LOCK_DELETE') END;
END;

CREATE TRIGGER trg_sqlite_fin_entry_period_lock_guard
BEFORE INSERT ON fin_journal_entry
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM core_organization o
            WHERE o.id = NEW.org_id AND o.write_fence_state <> 'ACTIVE'
        )
        THEN RAISE(ABORT, 'ERR_WRITE_FENCE_CLOSED')
    END;

    INSERT OR IGNORE INTO fin_period_lock (
        org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at
    ) VALUES (
        NEW.org_id, NEW.book_code, NEW.posting_period, 'OPEN', 1, NEW.posted_by, NEW.created_at
    );

    INSERT INTO fin_tax_period_lock (org_id, tax_regime, period_id, lock_status, lock_epoch, updated_by, updated_at)
    SELECT NEW.org_id, 'VAT', NEW.vat_period, 'OPEN', 1, NEW.posted_by, NEW.created_at
    WHERE NEW.vat_period IS NOT NULL AND COALESCE(NEW.vat_sheet_kind, 'main') = 'main'
    ON CONFLICT (org_id, tax_regime, period_id) DO NOTHING;

    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_period_lock pl
            WHERE pl.org_id = NEW.org_id
              AND pl.book_code = NEW.book_code
              AND pl.period_id = NEW.posting_period
              AND pl.lock_status IN ('HARD_CLOSED', 'BFO_APPROVED_SEALED')
        )
        THEN RAISE(ABORT, 'ERR_PERIOD_CLOSED')
        WHEN EXISTS (
            SELECT 1 FROM fin_period_lock pl
            WHERE pl.org_id = NEW.org_id
              AND pl.book_code = NEW.book_code
              AND pl.period_id = NEW.posting_period
              AND pl.lock_status = 'SOFT_CLOSED'
        ) AND NOT EXISTS (
            SELECT 1 FROM fin_soft_post_admission a
            JOIN fin_period_lock pl USING (org_id, book_code, period_id)
            WHERE a.org_id = NEW.org_id AND a.book_code = NEW.book_code AND a.period_id = NEW.posting_period
              AND a.entry_id = NEW.id AND a.actor_id = NEW.posted_by AND a.lock_epoch = pl.lock_epoch
              AND a.close_run_id IS NEW.close_run_id
        )
        THEN RAISE(ABORT, 'ERR_PERIOD_SOFT_CLOSED')
        WHEN NEW.vat_period IS NOT NULL AND COALESCE(NEW.vat_sheet_kind, 'main') = 'main'
         AND EXISTS (
            SELECT 1 FROM fin_tax_period_lock tl
            WHERE tl.org_id = NEW.org_id
              AND tl.tax_regime = 'VAT'
              AND tl.period_id = NEW.vat_period
              AND tl.lock_status IN ('DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED')
        )
        THEN RAISE(ABORT, 'ERR_TAX_PERIOD_MAIN_SHEET_LOCKED')
    END;
END;

-- 5.1 Forbid inserting additional lines / corr pairs into an already-sealed journal entry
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

CREATE TRIGGER trg_sqlite_fin_corr_pair_no_post_after_seal
BEFORE INSERT ON fin_journal_corr_pair
FOR EACH ROW
WHEN EXISTS (
    SELECT 1 FROM fin_entry_seal s
    WHERE s.org_id = NEW.org_id AND s.entry_id = NEW.entry_id
)
BEGIN
    SELECT RAISE(ABORT, 'ERR_ENTRY_ALREADY_SEALED: cannot append corr pairs after fin_entry_seal');
END;

-- 5.2 End-of-batch Dual-Balance Trigger on `fin_entry_seal` (I1a + I1b + Synthetic + Sensitivity + Full Storno)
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

    -- Invariant I1b: Off-balance accounts (001..012 via 000.OB bridge) Dr === Cr
    SELECT CASE
        WHEN COALESCE((
            SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
            FROM fin_journal_line l
            JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.account_class = 'off_balance'
        ), 0) <> 0
        THEN RAISE(ABORT, 'ERR_I1B_OFFBALANCE_MISMATCH')
    END;

    SELECT CASE WHEN EXISTS (
        SELECT 1 FROM fin_journal_entry h
            JOIN fin_journal_line o ON o.org_id = h.org_id AND o.entry_id = h.reversal_of_id
            WHERE h.org_id = NEW.org_id AND h.id = NEW.entry_id
              AND h.entry_kind = 'storno' AND h.storno_scope = 'full'
              AND NOT EXISTS (
                  SELECT 1 FROM fin_journal_line l
                  WHERE l.org_id = o.org_id AND l.entry_id = h.id AND l.storno_of_line_id = o.id
                    AND ABS(l.amount_minor) = ABS(o.amount_minor)
                    AND ABS(l.base_amount_minor) = ABS(o.base_amount_minor)
                    AND ABS(l.nu_amount_minor) = ABS(o.nu_amount_minor)
                    AND ABS(l.qty_micro) = ABS(o.qty_micro)
              )
    ) THEN RAISE(ABORT, 'ERR_FULL_STORNO_INCOMPLETE') END;

    SELECT CASE WHEN EXISTS (
        SELECT 1 FROM fin_journal_line l
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id
              AND l.base_amount_minor <> COALESCE((
                  SELECT SUM(p.base_amount_minor) FROM fin_journal_corr_pair p
                  WHERE p.org_id = l.org_id AND p.entry_id = l.entry_id
                    AND ((l.side = 'debit' AND p.debit_line_no = l.line_no)
                      OR (l.side = 'credit' AND p.credit_line_no = l.line_no))
              ), 0)
    ) THEN RAISE(ABORT, 'ERR_CORR_PAIR_SUM_MISMATCH') END;

    SELECT CASE WHEN EXISTS (
        SELECT 1 FROM fin_journal_corr_pair p
            JOIN fin_journal_line d ON d.org_id = p.org_id AND d.entry_id = p.entry_id AND d.line_no = p.debit_line_no
            JOIN fin_journal_line c ON c.org_id = p.org_id AND c.entry_id = p.entry_id AND c.line_no = p.credit_line_no
            JOIN fin_account_version dv ON dv.org_id = d.org_id AND dv.id = d.account_version_id
            JOIN fin_account_version cv ON cv.org_id = c.org_id AND cv.id = c.account_version_id
            WHERE p.org_id = NEW.org_id AND p.entry_id = NEW.entry_id
              AND (d.side <> 'debit' OR c.side <> 'credit' OR dv.account_class <> cv.account_class
                OR p.debit_account_ver_id <> d.account_version_id OR p.credit_account_ver_id <> c.account_version_id
                OR p.is_sensitive_entry <> d.is_sensitive_entry OR p.is_sensitive_entry <> c.is_sensitive_entry
                OR (p.base_amount_minor < 0) <> d.is_red_storno OR (p.base_amount_minor < 0) <> c.is_red_storno)
    ) THEN RAISE(ABORT, 'ERR_CORR_PAIR_ENDPOINT') END;

END;

-- 5.3 Account-Version Validity + Red/Counter Storno Validation & O(1) Ceiling `I3`
CREATE TRIGGER trg_sqlite_fin_line_validate_slice_and_storno
BEFORE INSERT ON fin_journal_line
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_journal_entry e WHERE e.org_id = NEW.org_id AND e.id = NEW.entry_id
              AND e.entry_kind = 'storno' AND NEW.is_red_storno <> (e.storno_mode = 'red_negative')
        ) THEN RAISE(ABORT, 'I3_STORNO_MODE_MISMATCH')
        WHEN EXISTS (
            SELECT 1 FROM fin_account_version v JOIN fin_account a ON a.id = v.account_id AND a.org_id = v.org_id
            WHERE v.org_id = NEW.org_id AND v.id = NEW.account_version_id AND a.book_scope NOT IN ('SHARED', NEW.book_code)
        ) THEN RAISE(ABORT, 'ERR_ACCOUNT_BOOK_SCOPE')
        WHEN NEW.nu_amount_minor <> 0 AND (NEW.book_code <> 'RSBU' OR EXISTS (
            SELECT 1 FROM fin_account_version v WHERE v.org_id = NEW.org_id AND v.id = NEW.account_version_id
              AND v.is_tax_tracked_nu = 0
        )) THEN RAISE(ABORT, 'ERR_NU_NOT_TRACKED_ON_ACCOUNT')
        WHEN NEW.storno_of_line_id IS NULL
         AND EXISTS (
             SELECT 1 FROM fin_journal_entry e
             WHERE e.org_id = NEW.org_id AND e.id = NEW.entry_id AND e.entry_kind = 'storno'
         )
        THEN RAISE(ABORT, 'I3_STORNO_LINE_MISSING_TARGET')
        WHEN NEW.storno_of_line_id IS NULL
         AND EXISTS (
             SELECT 1 FROM fin_journal_entry e
             JOIN fin_account_version av ON av.org_id = NEW.org_id AND av.id = NEW.account_version_id
             WHERE e.org_id = NEW.org_id AND e.id = NEW.entry_id
               AND (e.occurred_on < av.valid_from OR (av.valid_to IS NOT NULL AND e.occurred_on >= av.valid_to))
         )
        THEN RAISE(ABORT, 'ERR_ACCOUNT_VERSION_OUT_OF_RANGE')
    END;

    SELECT CASE
        WHEN NEW.storno_of_line_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id
              AND o.id = NEW.storno_of_line_id
              AND o.book_code = NEW.book_code
              AND o.is_red_storno = 0 AND o.storno_of_line_id IS NULL AND o.entry_id <> NEW.entry_id
              AND EXISTS (SELECT 1 FROM fin_entry_seal es WHERE es.org_id = o.org_id AND es.entry_id = o.entry_id)
        )
        THEN RAISE(ABORT, 'I3_INVALID_STORNO_TARGET')
        WHEN NEW.storno_of_line_id IS NOT NULL AND EXISTS (
            SELECT 1 FROM fin_journal_entry e
            JOIN fin_journal_line o ON o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
            WHERE e.org_id = NEW.org_id AND e.id = NEW.entry_id
              AND e.entry_kind = 'storno'
              AND o.entry_id <> e.reversal_of_id
        )
        THEN RAISE(ABORT, 'I3_STORNO_HEADER_LINE_MISMATCH')
        WHEN NEW.storno_of_line_id IS NOT NULL AND EXISTS (
            SELECT 1 FROM fin_journal_line o
            JOIN fin_open_item oi ON oi.org_id = o.org_id AND oi.source_entry_id = o.entry_id
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
              AND oi.open_amount_minor < oi.orig_amount_minor
        )
        THEN RAISE(ABORT, 'ERR_STORNO_REQUIRES_UNALLOCATION')
        WHEN NEW.storno_of_line_id IS NOT NULL AND EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
              AND (
                  NEW.currency <> o.currency
                  OR NEW.is_sensitive_entry <> o.is_sensitive_entry
                  OR NEW.party_id IS NOT o.party_id
                  OR NEW.contract_id IS NOT o.contract_id
                  OR NEW.direction_id IS NOT o.direction_id
                  OR NEW.article_id IS NOT o.article_id
                  OR NEW.open_item_id IS NOT o.open_item_id
                  OR NEW.pbu18_origin IS NOT o.pbu18_origin
                  OR NEW.tax_diff_code IS NOT o.tax_diff_code
                  OR NEW.dimension_set_id IS NOT o.dimension_set_id
              )
        )
        THEN RAISE(ABORT, 'I3_STORNO_ANALYTIC_MUTATION')
        WHEN NEW.storno_of_line_id IS NOT NULL AND NEW.is_red_storno = 1 AND NOT EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
              AND o.side = NEW.side AND o.account_version_id = NEW.account_version_id
        )
        THEN RAISE(ABORT, 'I3_RED_STORNO_SIDE_MUTATION')
        WHEN NEW.storno_of_line_id IS NOT NULL AND NEW.is_red_storno = 0 AND NOT EXISTS (
            SELECT 1 FROM fin_journal_entry e
            JOIN fin_journal_line o ON o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
            WHERE e.org_id = NEW.org_id AND e.id = NEW.entry_id
              AND e.entry_kind = 'storno' AND e.storno_mode = 'counter_entry'
              AND NEW.side <> o.side AND NEW.account_version_id = o.account_version_id
        )
        THEN RAISE(ABORT, 'I3_COUNTER_ENTRY_SIDE_VIOLATION')
    END;
END;

CREATE TRIGGER trg_sqlite_fin_journal_line_storno_ceiling_i3
AFTER INSERT ON fin_journal_line
FOR EACH ROW
WHEN NEW.storno_of_line_id IS NOT NULL
BEGIN
    INSERT INTO fin_storno_ceiling (
        org_id, orig_line_id, book_code,
        cum_amount_minor, cum_base_minor, cum_nu_minor, cum_qty_micro, updated_at
    ) VALUES (
        NEW.org_id, NEW.storno_of_line_id, NEW.book_code,
        ABS(NEW.amount_minor), ABS(NEW.base_amount_minor), ABS(NEW.nu_amount_minor), ABS(NEW.qty_micro), NEW.created_at
    )
    ON CONFLICT (org_id, orig_line_id) DO UPDATE SET
        cum_amount_minor = fin_storno_ceiling.cum_amount_minor + excluded.cum_amount_minor,
        cum_base_minor   = fin_storno_ceiling.cum_base_minor   + excluded.cum_base_minor,
        cum_nu_minor     = fin_storno_ceiling.cum_nu_minor     + excluded.cum_nu_minor,
        cum_qty_micro    = fin_storno_ceiling.cum_qty_micro    + excluded.cum_qty_micro,
        updated_at       = excluded.updated_at;

    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_storno_ceiling c
            JOIN fin_journal_line o ON o.org_id = c.org_id AND o.id = c.orig_line_id
            WHERE c.org_id = NEW.org_id AND c.orig_line_id = NEW.storno_of_line_id
              AND (
                  c.cum_base_minor > ABS(o.base_amount_minor)
                  OR c.cum_amount_minor > ABS(o.amount_minor)
                  OR c.cum_nu_minor > ABS(o.nu_amount_minor)
                  OR c.cum_qty_micro > ABS(o.qty_micro)
              )
        )
        THEN RAISE(ABORT, 'I3_STORNO_OVERFLOW')
    END;
END;

-- 5.4 Sentinel-Free Bitemporal Half-Open `[valid_from, valid_to)` Non-Overlap & Full-Column Supersede Guards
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
              AND (existing.valid_to IS NULL OR NEW.valid_from < existing.valid_to)
              AND (NEW.valid_to IS NULL OR existing.valid_from < NEW.valid_to)
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

CREATE TRIGGER trg_sqlite_fin_account_version_supersede_only
BEFORE UPDATE ON fin_account_version
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.superseded_at IS NULL
  OR NEW.id IS NOT OLD.id
  OR NEW.org_id IS NOT OLD.org_id
  OR NEW.account_id IS NOT OLD.account_id
  OR NEW.code IS NOT OLD.code
  OR NEW.name_i18n IS NOT OLD.name_i18n
  OR NEW.parent_path IS NOT OLD.parent_path
  OR NEW.account_class IS NOT OLD.account_class
  OR NEW.account_kind IS NOT OLD.account_kind
  OR NEW.is_postable IS NOT OLD.is_postable
  OR NEW.disallow_negative_balance IS NOT OLD.disallow_negative_balance
  OR NEW.is_tax_tracked_nu IS NOT OLD.is_tax_tracked_nu
  OR NEW.fx_reval_mode IS NOT OLD.fx_reval_mode
  OR NEW.pbu18_category IS NOT OLD.pbu18_category
  OR NEW.subkonto_schema IS NOT OLD.subkonto_schema
  OR NEW.valid_from IS NOT OLD.valid_from
  OR NEW.valid_to IS NOT OLD.valid_to
  OR NEW.recorded_at IS NOT OLD.recorded_at
  OR NEW.created_at IS NOT OLD.created_at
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
              AND (existing.valid_to IS NULL OR NEW.valid_from < existing.valid_to)
              AND (NEW.valid_to IS NULL OR existing.valid_from < NEW.valid_to)
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

CREATE TRIGGER trg_sqlite_fa_asset_revision_supersede_only
BEFORE UPDATE ON fa_asset_revision
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.superseded_at IS NULL
  OR NEW.id IS NOT OLD.id
  OR NEW.org_id IS NOT OLD.org_id
  OR NEW.asset_id IS NOT OLD.asset_id
  OR NEW.gross_cost_bu_minor IS NOT OLD.gross_cost_bu_minor
  OR NEW.salvage_value_bu_minor IS NOT OLD.salvage_value_bu_minor
  OR NEW.useful_life_months_bu IS NOT OLD.useful_life_months_bu
  OR NEW.depr_method_bu IS NOT OLD.depr_method_bu
  OR NEW.valid_from IS NOT OLD.valid_from
  OR NEW.valid_to IS NOT OLD.valid_to
  OR NEW.recorded_at IS NOT OLD.recorded_at
  OR NEW.created_at IS NOT OLD.created_at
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
              AND (existing.valid_to IS NULL OR NEW.valid_from < existing.valid_to)
              AND (NEW.valid_to IS NULL OR existing.valid_from < NEW.valid_to)
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

CREATE TRIGGER trg_sqlite_party_identifier_supersede_only
BEFORE UPDATE ON party_identifier
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.superseded_at IS NULL
  OR NEW.id IS NOT OLD.id
  OR NEW.org_id IS NOT OLD.org_id
  OR NEW.party_id IS NOT OLD.party_id
  OR NEW.scheme_id IS NOT OLD.scheme_id
  OR NEW.value IS NOT OLD.value
  OR NEW.source IS NOT OLD.source
  OR NEW.valid_from IS NOT OLD.valid_from
  OR NEW.valid_to IS NOT OLD.valid_to
  OR NEW.recorded_at IS NOT OLD.recorded_at
  OR NEW.created_at IS NOT OLD.created_at
BEGIN
    SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN');
END;

-- 5.4b N-ary Settlement Leg Delta Trigger on `fin_open_item` (OPUS-Z1-09, OPUS-Z2-07/16)
CREATE TRIGGER trg_sqlite_fin_settlement_leg_apply_delta
AFTER INSERT ON fin_settlement_leg
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_settlement_batch b
        JOIN fin_open_item oi ON oi.org_id = b.org_id AND oi.id = NEW.open_item_id
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
          AND (NEW.leg_no > b.expected_legs OR oi.book_code <> b.book_code OR
            (b.batch_kind = 'UNALLOCATION' AND NOT EXISTS (
                SELECT 1 FROM fin_settlement_batch orig
                JOIN fin_settlement_leg l ON l.org_id = orig.org_id AND l.batch_id = orig.id
                WHERE orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
                  AND orig.batch_kind <> 'UNALLOCATION' AND orig.book_code = b.book_code
                  AND orig.expected_legs = b.expected_legs AND l.open_item_id = NEW.open_item_id
                  AND l.leg_role = NEW.leg_role
                  AND l.delta_amount_minor = -NEW.delta_amount_minor
                  AND l.delta_bu_base_minor = -NEW.delta_bu_base_minor
                  AND l.delta_nu_base_minor = -NEW.delta_nu_base_minor
                  AND l.delta_vat_minor = -NEW.delta_vat_minor
            )) )
        ) THEN RAISE(ABORT, 'ERR_SETTLEMENT_LEG_MISMATCH')
        -- The deferred FK requires the final leg. It seals a complete contiguous batch.
        WHEN EXISTS (
            SELECT 1 FROM fin_settlement_batch b
            WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id AND NEW.leg_no = b.expected_legs
              AND (SELECT COUNT(*) FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id) <> b.expected_legs
        ) THEN RAISE(ABORT, 'ERR_SETTLEMENT_MIN_LEGS')
        WHEN EXISTS (
            SELECT 1 FROM fin_settlement_batch b
            JOIN fin_settlement_leg l ON l.org_id = b.org_id AND l.batch_id = b.id
            JOIN fin_open_item oi ON oi.org_id = l.org_id AND oi.id = l.open_item_id
            WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id AND NEW.leg_no = b.expected_legs
            GROUP BY b.id, b.batch_kind, b.fx_realized_entry_id
            HAVING (COUNT(DISTINCT oi.currency) > 1 AND b.fx_realized_entry_id IS NULL)
                OR (b.batch_kind <> 'WRITE_OFF' AND COUNT(DISTINCT oi.currency) = 1 AND
                    SUM(CASE l.leg_role WHEN 'DEBIT_OBLIGATION' THEN ABS(l.delta_amount_minor)
                            ELSE -ABS(l.delta_amount_minor) END) <> 0)
        ) THEN RAISE(ABORT, 'ERR_SETTLEMENT_IMBALANCE')
        WHEN EXISTS (
            SELECT 1 FROM fin_settlement_batch b
            WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
              AND ((b.batch_kind = 'UNALLOCATION' AND NEW.delta_amount_minor <= 0)
                OR (b.batch_kind <> 'UNALLOCATION' AND NEW.delta_amount_minor >= 0))
        )
        THEN RAISE(ABORT, 'ERR_SETTLEMENT_DELTA_SIGN')
        WHEN EXISTS (
            SELECT 1 FROM fin_settlement_leg l
            JOIN fin_open_item oi1 ON oi1.org_id = l.org_id AND oi1.id = l.open_item_id
            JOIN fin_open_item oi2 ON oi2.org_id = NEW.org_id AND oi2.id = NEW.open_item_id
            WHERE l.org_id = NEW.org_id AND l.batch_id = NEW.batch_id
              AND COALESCE(oi1.agency_principal_party_id, '__OWN__') <> COALESCE(oi2.agency_principal_party_id, '__OWN__')
        )
        THEN RAISE(ABORT, 'ERR_AGENCY_OWN_NETTING_FORBIDDEN')
    END;

    UPDATE fin_open_item
    SET
        open_amount_minor  = open_amount_minor  + NEW.delta_amount_minor,
        open_bu_base_minor = open_bu_base_minor + NEW.delta_bu_base_minor,
        open_nu_base_minor = open_nu_base_minor + NEW.delta_nu_base_minor,
        open_vat_minor     = open_vat_minor     + NEW.delta_vat_minor,
        status = CASE
            WHEN open_amount_minor + NEW.delta_amount_minor = 0 THEN
                CASE
                    WHEN (SELECT b.batch_kind FROM fin_settlement_batch b WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id) = 'WRITE_OFF'
                    THEN 'WRITTEN_OFF'
                    ELSE 'CLEARED'
                END
            ELSE 'OPEN'
        END,
        updated_at = NEW.created_at
    WHERE org_id = NEW.org_id AND id = NEW.open_item_id;
END;

-- 5.5 152-FZ vs 402-FZ `RESTRICTED_LEGAL_HOLD` + Completeness Guard Against Premature Shredding
CREATE TRIGGER trg_sqlite_pii_subject_legal_hold_guard
BEFORE UPDATE ON pii_vault_subject
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN OLD.vault_status = 'CRYPTO_SHREDDED'
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
        WHEN OLD.effective_retain_until IS NOT NULL
         AND NEW.effective_retain_until IS NOT NULL
         AND NEW.effective_retain_until < OLD.effective_retain_until
        THEN RAISE(ABORT, 'ERR_RETENTION_ROLLBACK_FORBIDDEN')
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_retention_hold h
            WHERE h.org_id = OLD.org_id AND h.subject_id = OLD.id AND h.released_at IS NULL
        ) AND NEW.active_fz402_hold = 0 AND NEW.litigation_hold = 0
        THEN RAISE(ABORT, 'ERR_OPEN_RETENTION_HOLD_ACTIVE')
        WHEN NEW.vault_status = 'CRYPTO_SHREDDED'
         AND (
             OLD.active_fz402_hold = 1
             OR NEW.active_fz402_hold = 1
             OR OLD.litigation_hold = 1
             OR NEW.litigation_hold = 1
             OR OLD.effective_retain_until IS NULL
             OR date('now') <= OLD.effective_retain_until
             OR EXISTS (
                 SELECT 1 FROM pii_vault_retention_hold h
                 WHERE h.org_id = OLD.org_id AND h.subject_id = OLD.id AND h.released_at IS NULL
             )
         )
        THEN RAISE(ABORT, 'ERR_LEGAL_HOLD_423')
        WHEN NEW.vault_status = 'CRYPTO_SHREDDED'
         AND (
             EXISTS (
                 SELECT 1 FROM pii_vault_key k
                 WHERE k.org_id = OLD.org_id AND k.subject_id = OLD.id AND k.key_state <> 'DESTROYED'
             )
             OR EXISTS (
                 SELECT 1 FROM pii_vault_cipher c
                 WHERE c.org_id = OLD.org_id AND c.subject_id = OLD.id
                   AND (c.ciphertext_blob IS NOT NULL OR c.nonce_24b IS NOT NULL)
             )
             OR EXISTS (
                 SELECT 1 FROM pii_vault_blind_index b
                 WHERE b.org_id = OLD.org_id AND b.subject_id = OLD.id
             )
             OR NOT EXISTS (
                 SELECT 1 FROM pii_vault_destruction_act a
                 WHERE a.org_id = OLD.org_id AND a.subject_id = OLD.id AND a.destroyed_slot = 'ALL_SUBJECT_KEYS'
             )
         )
        THEN RAISE(ABORT, 'ERR_SHREDDING_INCOMPLETE')
    END;
END;

CREATE TRIGGER trg_sqlite_pii_key_legal_hold_guard
BEFORE UPDATE ON pii_vault_key
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN OLD.key_state = 'DESTROYED'
        THEN RAISE(ABORT, 'ERR_PII_DEK_TERMINAL_DESTROYED')
        WHEN OLD.key_state = 'ACTIVE' AND NEW.key_state = 'DESTROYED' AND OLD.key_slot = 'CORE_STATUTORY_DEK'
         AND EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = OLD.org_id
              AND s.id = OLD.subject_id
              AND (
                  s.vault_status = 'RESTRICTED_LEGAL_HOLD'
                  OR s.active_fz402_hold = 1
                  OR s.litigation_hold = 1
                  OR s.effective_retain_until IS NULL
                  OR date('now') <= s.effective_retain_until
                  OR EXISTS (
                      SELECT 1 FROM pii_vault_retention_hold h
                      WHERE h.org_id = OLD.org_id AND h.subject_id = OLD.subject_id AND h.released_at IS NULL
                  )
              )
        )
        THEN RAISE(ABORT, 'ERR_PII_CORE_DEK_PROTECTED_402FZ')
    END;
END;

CREATE TRIGGER trg_sqlite_pii_key_zeroize_cipher_after_destroy
AFTER UPDATE ON pii_vault_key
FOR EACH ROW
WHEN OLD.key_state = 'ACTIVE' AND NEW.key_state = 'DESTROYED'
BEGIN
    UPDATE pii_vault_cipher
    SET ciphertext_blob = NULL, nonce_24b = NULL, updated_at = NEW.destroyed_at
    WHERE org_id = OLD.org_id AND key_id = OLD.id;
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

CREATE TRIGGER trg_sqlite_worm_upd_fin_journal_corr_pair
BEFORE UPDATE ON fin_journal_corr_pair
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_journal_corr_pair is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_journal_corr_pair
BEFORE DELETE ON fin_journal_corr_pair
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_journal_corr_pair is prohibited'); END;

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

CREATE TRIGGER trg_sqlite_worm_upd_fin_settlement_batch
BEFORE UPDATE ON fin_settlement_batch
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_settlement_batch is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_settlement_batch
BEFORE DELETE ON fin_settlement_batch
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_settlement_batch is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_upd_fin_settlement_leg
BEFORE UPDATE ON fin_settlement_leg
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_settlement_leg is prohibited'); END;

CREATE TRIGGER trg_sqlite_worm_del_fin_settlement_leg
BEFORE DELETE ON fin_settlement_leg
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_settlement_leg is prohibited'); END;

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
