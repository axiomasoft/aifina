-- =============================================================================
-- AiFina 2.0 — Reference Migration 0002 (PostgreSQL 19.0)
-- Multi-Book Universal Journal, BLAKE3 Subkonto Dimensions, Dual Balance
-- (I1a + I1b via 000.OB), Red Storno Ceiling (I3) & WORM Append-Only Guards
-- Normative Sources: ADR-004, ADR-018, ADR-019, ADR-020, DDL 00 (§5), DDL 02 (§2)
-- =============================================================================

BEGIN;

-- -----------------------------------------------------------------------------
-- 1. Supporting Analytical Catalogs & Audit Trail (4 Hot Subkonto Slots + WORM)
-- -----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.ref_direction (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL,
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    kpp                     TEXT COLLATE "C",
    oktmo                   TEXT COLLATE "C",
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES public.ref_direction (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE IF NOT EXISTS public.ref_article (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    parent_path             TEXT COLLATE "C" NOT NULL,
    article_kind            TEXT COLLATE "C" NOT NULL DEFAULT 'PNL_EXP'
        CHECK (article_kind IN ('PNL_REV', 'PNL_EXP', 'CF_OP', 'CF_INV', 'CF_FIN', 'BALANCE_OTHER')),
    nu_deductible_mode      TEXT COLLATE "C" NOT NULL DEFAULT 'DEDUCTIBLE_100'
        CHECK (nu_deductible_mode IN ('DEDUCTIBLE_100', 'NORMATIVE_4PCT_FOT', 'NORMATIVE_1PCT_REV', 'NON_DEDUCTIBLE_270')),
    is_sensitive            BOOLEAN          NOT NULL DEFAULT FALSE,
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id)
);

CREATE TABLE IF NOT EXISTS public.party_party (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    kind                    TEXT COLLATE "C" NOT NULL
        CHECK (kind IN ('org', 'sole_proprietor', 'person', 'tax_authority', 'foreign_org', 'folder')),
    is_folder               BOOLEAN          NOT NULL DEFAULT FALSE,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL DEFAULT '/',
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    pii_subject_id          TEXT COLLATE "C",
    dedup_fingerprint       TEXT COLLATE "C",
    ext                     TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (ext::jsonb IS NOT NULL),
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE IF NOT EXISTS public.cat_contract (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    contract_kind           TEXT COLLATE "C" NOT NULL
        CHECK (contract_kind IN (
            'BUYER', 'SUPPLIER', 'COMMISSION_PRINCIPAL', 'COMMISSION_AGENT',
            'LOAN_ISSUED', 'LOAN_RECEIVED', 'LEASE_FSBU25', 'CONSTRUCTION_PBU2', 'GOV_IGK_44_223'
        )),
    number                  TEXT             NOT NULL,
    signed_on               TEXT COLLATE "C" NOT NULL CHECK (length(signed_on) = 10),
    valid_to                TEXT COLLATE "C" CHECK (valid_to IS NULL OR length(valid_to) = 10),
    contract_currency       TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    settlement_currency     TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    fx_clause_mode          TEXT COLLATE "C" NOT NULL DEFAULT 'NONE'
        CHECK (fx_clause_mode IN ('NONE', 'CBR_SPOT', 'CBR_PLUS_PCT', 'FIXED_RATE', 'CORRIDOR')),
    fx_spread_bps           BIGINT           NOT NULL DEFAULT 0,
    igk_code                TEXT COLLATE "C",
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE IF NOT EXISTS public.sys_audit_record (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    created_at              BIGINT           NOT NULL,
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    actor_kind              TEXT COLLATE "C" NOT NULL,
    actor_id                TEXT COLLATE "C" NOT NULL,
    initiator_user_id       TEXT COLLATE "C",
    action                  TEXT COLLATE "C" NOT NULL,
    object_type             TEXT COLLATE "C" NOT NULL,
    object_id               TEXT COLLATE "C" NOT NULL,
    old_json                TEXT COLLATE "C" CHECK (old_json IS NULL OR old_json::jsonb IS NOT NULL),
    new_json                TEXT COLLATE "C" CHECK (new_json IS NULL OR new_json::jsonb IS NOT NULL),
    reason                  TEXT,
    correlation_id          TEXT COLLATE "C" NOT NULL,
    prev_record_hash        TEXT COLLATE "C",
    record_hash             TEXT COLLATE "C" NOT NULL
);
CREATE INDEX IF NOT EXISTS sys_audit_org_created_idx ON public.sys_audit_record (org_id, created_at, id);

-- -----------------------------------------------------------------------------
-- 2. Chart of Accounts Identity & Bitemporal Version Slice (94n + 001..011 + 000.OB)
-- -----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.fin_account (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    code                    TEXT COLLATE "C" NOT NULL, -- '01.01'..'99.09', '001'..'011', '000.OB', '000.BAL', '000.UNM'
    book_scope              TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED')),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, book_scope, code)
);

CREATE TABLE IF NOT EXISTS public.fin_account_version (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    account_id                  TEXT COLLATE "C" NOT NULL,
    code                        TEXT COLLATE "C" NOT NULL,
    name_i18n                   TEXT COLLATE "C" NOT NULL CHECK (name_i18n::jsonb IS NOT NULL),
    parent_path                 TEXT COLLATE "C" NOT NULL,
    account_class               TEXT COLLATE "C" NOT NULL
        CHECK (account_class IN ('balance', 'off_balance')),
    account_kind                TEXT COLLATE "C" NOT NULL
        CHECK (account_kind IN ('active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge')),
    is_postable                 BOOLEAN          NOT NULL, -- FALSE on synthetic groups 60, 62, 76, 90, 91, 99
    disallow_negative_balance   BOOLEAN          NOT NULL DEFAULT FALSE,
    is_tax_tracked_nu           BOOLEAN          NOT NULL DEFAULT FALSE,
    fx_reval_mode               TEXT COLLATE "C" NOT NULL DEFAULT 'none'
        CHECK (fx_reval_mode IN (
            'none', 'monetary_spot', 'monetary_deferred_nu',
            'net_foreign_investment', 'non_monetary_historical'
        )),
    pbu18_category              TEXT COLLATE "C" NOT NULL DEFAULT 'excluded',
    subkonto_schema             TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (subkonto_schema::jsonb IS NOT NULL),
    valid_from                  TEXT COLLATE "C" NOT NULL CHECK (length(valid_from) = 10),
    valid_to                    TEXT COLLATE "C" CHECK (valid_to IS NULL OR length(valid_to) = 10),
    recorded_at                 BIGINT           NOT NULL,
    superseded_by_id            TEXT COLLATE "C" REFERENCES public.fin_account_version (id) DEFERRABLE INITIALLY DEFERRED,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, account_id) REFERENCES public.fin_account (org_id, id) ON DELETE RESTRICT,
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CHECK (
        (account_kind = 'off_balance_bridge' AND code = '000.OB' AND account_class = 'off_balance' AND is_postable = TRUE)
        OR (account_kind <> 'off_balance_bridge' AND code <> '000.OB')
    )
);

-- -----------------------------------------------------------------------------
-- 3. BLAKE3 Deduplicated Subkonto Tuple `fin_dimension_set` (0 ANYREF, ADR-019)
-- -----------------------------------------------------------------------------
CREATE TABLE public.fin_dimension_set (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    canonical_blake3_hex    TEXT COLLATE "C" NOT NULL CHECK (canonical_blake3_hex ~ '^[0-9a-f]{64}$'),
    dims_jcs                TEXT COLLATE "C" NOT NULL CHECK (dims_jcs::jsonb IS NOT NULL),
    dim_count               INTEGER          NOT NULL CHECK (dim_count BETWEEN 1 AND 16),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, canonical_blake3_hex)
);

CREATE TABLE public.fin_dimension_set_entry (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    dimension_set_id        TEXT COLLATE "C" NOT NULL,
    dim_type_code           TEXT COLLATE "C" NOT NULL,
    target_ulid             TEXT COLLATE "C" NOT NULL CHECK (target_ulid ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES public.fin_dimension_set (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX fin_dim_entry_reverse_lookup_idx
    ON public.fin_dimension_set_entry (org_id, dim_type_code, target_ulid, dimension_set_id);

-- -----------------------------------------------------------------------------
-- 4. Multi-Book Universal Journal Header `fin_journal_entry` & Lines `fin_journal_line`
-- -----------------------------------------------------------------------------
CREATE TABLE public.fin_journal_entry (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    seal_entry_id           TEXT COLLATE "C" NOT NULL CHECK (seal_entry_id = id),
    book_code               TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_group_id        TEXT COLLATE "C" NOT NULL CHECK (posting_group_id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION'
        )),
    entry_kind              TEXT COLLATE "C" NOT NULL DEFAULT 'regular'
        CHECK (entry_kind IN (
            'regular', 'storno', 'settlement_clearing', 'settlement_reclass',
            'fx_revaluation', 'cost_adjustment', 'month_close', 'year_reformation',
            'opening_balance', 'vgo_elimination'
        )),
    storno_mode             TEXT COLLATE "C" NOT NULL DEFAULT 'red_negative'
        CHECK (storno_mode IN ('red_negative', 'counter_entry')),
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    reversal_of_id          TEXT COLLATE "C",
    document_id             TEXT COLLATE "C",
    close_run_id            TEXT COLLATE "C",
    -- 5-dimensional BusinessDate vector (ADR-022, T09: strict 'YYYY-MM-DD' without UTC drift)
    economic_date           TEXT COLLATE "C" NOT NULL CHECK (length(economic_date) = 10),
    doc_signed_on           TEXT COLLATE "C" CHECK (doc_signed_on IS NULL OR length(doc_signed_on) = 10),
    occurred_on             TEXT COLLATE "C" NOT NULL CHECK (length(occurred_on) = 10),
    posting_period          TEXT COLLATE "C" NOT NULL CHECK (posting_period ~ '^[0-9]{4}-[0-9]{2}$'),
    tax_period_nu           TEXT COLLATE "C",
    vat_period              TEXT COLLATE "C",
    vat_sheet_kind          TEXT COLLATE "C"
        CHECK (vat_sheet_kind IS NULL OR vat_sheet_kind IN ('main', 'additional_sheet')),
    -- Mandatory FinanceTablePolicy.entry columns (erp-sdk compatibility)
    posted_at               BIGINT           NOT NULL,
    posted_by               TEXT COLLATE "C" NOT NULL,
    origin                  TEXT COLLATE "C" NOT NULL,
    description             TEXT             NOT NULL, -- Sanitized (INV-PII-ZERO-LEDGER)
    idempotency_key         TEXT COLLATE "C",
    sequence                BIGINT           NOT NULL CHECK (sequence >= 1),
    group_count             BIGINT           NOT NULL DEFAULT 1 CHECK (group_count >= 1),
    request_hash            TEXT COLLATE "C" NOT NULL,
    functional_currency     TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    classification_version  BIGINT           NOT NULL DEFAULT 1,
    exact_emissions         TEXT COLLATE "C" NOT NULL DEFAULT '[]' CHECK (exact_emissions::jsonb IS NOT NULL),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, book_code, sequence),
    FOREIGN KEY (org_id, reversal_of_id) REFERENCES public.fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

CREATE UNIQUE INDEX fin_entry_idempotency_uq
    ON public.fin_journal_entry (org_id, book_code, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

CREATE UNIQUE INDEX fin_entry_full_storno_once_uq
    ON public.fin_journal_entry (org_id, book_code, reversal_of_id)
    WHERE entry_kind = 'storno' AND reversal_of_id IS NOT NULL;

CREATE INDEX fin_entry_org_book_period_idx
    ON public.fin_journal_entry (org_id, book_code, posting_period, occurred_on, id);

CREATE INDEX fin_entry_posting_group_idx
    ON public.fin_journal_entry (org_id, posting_group_id);

CREATE TABLE public.fin_entry_seal (
    org_id                  TEXT COLLATE "C" NOT NULL,
    entry_id                TEXT COLLATE "C" NOT NULL,
    sealed_at               BIGINT           NOT NULL,
    PRIMARY KEY (org_id, entry_id),
    FOREIGN KEY (org_id, entry_id) REFERENCES public.fin_journal_entry (org_id, id) ON DELETE RESTRICT
);
ALTER TABLE public.fin_entry_seal OWNER TO aifina_owner;
GRANT SELECT, INSERT ON public.fin_entry_seal TO axioma_app;

ALTER TABLE public.fin_journal_entry
    ADD CONSTRAINT fk_fin_entry_requires_seal
    FOREIGN KEY (org_id, seal_entry_id)
    REFERENCES public.fin_entry_seal (org_id, entry_id)
    DEFERRABLE INITIALLY DEFERRED;

CREATE TABLE public.fin_journal_line (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT COLLATE "C" NOT NULL,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    line_no                 BIGINT           NOT NULL CHECK (line_no >= 1),
    side                    TEXT COLLATE "C" NOT NULL CHECK (side IN ('debit', 'credit')),
    account_version_id      TEXT COLLATE "C" NOT NULL,
    -- Zero-Float signed int64 minor units (kopecks) & micro-quantities (10^6)
    currency                TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    amount_minor            BIGINT           NOT NULL,
    base_amount_minor       BIGINT           NOT NULL,
    nu_amount_minor         BIGINT           NOT NULL DEFAULT 0,
    pr_amount_minor         BIGINT           NOT NULL DEFAULT 0,
    vr_amount_minor         BIGINT           NOT NULL DEFAULT 0,
    qty_micro               BIGINT           NOT NULL DEFAULT 0,
    -- 4 Hot Typed Subkonto Slots (>95% OSV without JOIN) + BLAKE3 Dimension Set
    party_id                TEXT COLLATE "C",
    contract_id             TEXT COLLATE "C",
    direction_id            TEXT COLLATE "C",
    article_id              TEXT COLLATE "C",
    dimension_set_id        TEXT COLLATE "C",
    -- Native Red Storno, P&L Recon Bridge, 3-Channel PBU 18/02 (Order 121n) & Sensitivity
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    storno_of_line_id       TEXT COLLATE "C",
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION'
        )),
    pbu18_origin            TEXT COLLATE "C" NOT NULL DEFAULT 'pnl_99'
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    tax_calculation_id      TEXT COLLATE "C",
    is_sensitive_entry      BOOLEAN          NOT NULL DEFAULT FALSE,
    ext                     TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (ext::jsonb IS NOT NULL),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, entry_id, line_no),
    FOREIGN KEY (org_id, entry_id)           REFERENCES public.fin_journal_entry   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_version_id) REFERENCES public.fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, party_id)           REFERENCES public.party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)        REFERENCES public.cat_contract        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)       REFERENCES public.ref_direction       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)         REFERENCES public.ref_article         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, dimension_set_id)   REFERENCES public.fin_dimension_set   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, storno_of_line_id)  REFERENCES public.fin_journal_line    (org_id, id) ON DELETE RESTRICT,
    -- Signed Red Storno Polarity Invariant (ADR-020):
    CHECK (
        (NOT is_red_storno AND amount_minor >= 0 AND base_amount_minor >= 0 AND nu_amount_minor >= 0
            AND (base_amount_minor > 0 OR nu_amount_minor > 0 OR amount_minor > 0 OR qty_micro > 0))
        OR
        (is_red_storno AND amount_minor <= 0 AND base_amount_minor <= 0 AND nu_amount_minor <= 0
            AND (base_amount_minor < 0 OR nu_amount_minor < 0 OR amount_minor < 0 OR qty_micro < 0))
    )
);

CREATE INDEX fin_line_account_covering_idx
    ON public.fin_journal_line (org_id, book_code, account_version_id, side)
    INCLUDE (base_amount_minor, nu_amount_minor, party_id, contract_id, direction_id, article_id);

CREATE INDEX fin_line_party_contract_idx
    ON public.fin_journal_line (org_id, book_code, party_id, contract_id)
    WHERE party_id IS NOT NULL;

CREATE INDEX fin_line_storno_target_idx
    ON public.fin_journal_line (org_id, storno_of_line_id)
    WHERE storno_of_line_id IS NOT NULL;

-- Updatable security-invoker view alias `fin_posting_line` (DDL 02 §2.2 compatibility)
CREATE OR REPLACE VIEW public.fin_posting_line
    WITH (security_invoker = true)
    AS SELECT * FROM public.fin_journal_line;
ALTER VIEW public.fin_posting_line OWNER TO aifina_owner;
GRANT SELECT, INSERT ON public.fin_posting_line TO axioma_app;

-- -----------------------------------------------------------------------------
-- 5. Deferred Dual-Balance Invariant Trigger (I1a Balance + I1b Off-Balance 000.OB)
-- -----------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION axioma.fn_enforce_journal_entry_dual_balance()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_org_id            TEXT := COALESCE(NEW.org_id, OLD.org_id);
    v_entry_id          TEXT := CASE WHEN TG_TABLE_NAME = 'fin_journal_entry' THEN NEW.id ELSE NEW.entry_id END;
    v_entry_book        TEXT;
    v_line_count        BIGINT;
    v_book_mismatch     BIGINT;
    v_synthetic_count   BIGINT;
    v_sens_true_count   BIGINT;
    v_sens_false_count  BIGINT;
    v_bal_dr            NUMERIC;
    v_bal_cr            NUMERIC;
    v_off_dr            NUMERIC;
    v_off_cr            NUMERIC;
BEGIN
    SELECT book_code INTO v_entry_book
    FROM public.fin_journal_entry
    WHERE org_id = v_org_id AND id = v_entry_id;

    SELECT
        COUNT(*),
        COUNT(*) FILTER (WHERE l.book_code <> v_entry_book),
        COUNT(*) FILTER (WHERE NOT av.is_postable),
        COUNT(*) FILTER (WHERE l.is_sensitive_entry),
        COUNT(*) FILTER (WHERE NOT l.is_sensitive_entry),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'credit'), 0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'credit'), 0)
    INTO
        v_line_count, v_book_mismatch, v_synthetic_count,
        v_sens_true_count, v_sens_false_count,
        v_bal_dr, v_bal_cr, v_off_dr, v_off_cr
    FROM public.fin_journal_line l
    JOIN public.fin_account_version av
      ON av.org_id = l.org_id AND av.id = l.account_version_id
    WHERE l.org_id = v_org_id
      AND l.entry_id = v_entry_id;

    IF v_line_count < 2 THEN
        RAISE EXCEPTION 'ERR_LEDGER_MIN_LINES: entry % has % lines (minimum 2 required)', v_entry_id, v_line_count
            USING ERRCODE = '23514';
    END IF;

    IF v_book_mismatch > 0 THEN
        RAISE EXCEPTION 'ERR_LEDGER_BOOK_MISMATCH: entry % contains lines from another book_code', v_entry_id
            USING ERRCODE = '23514';
    END IF;

    IF v_synthetic_count > 0 THEN
        RAISE EXCEPTION 'SYNTHETIC_ACCOUNT_POSTING: entry % posts to non-postable group account (60/62/76/90/91/99)', v_entry_id
            USING ERRCODE = '23514';
    END IF;

    -- Whole-entry sensitivity symmetry (blocks subtraction attacks on account 70 payroll)
    IF v_sens_true_count > 0 AND v_sens_false_count > 0 THEN
        RAISE EXCEPTION 'ERR_SENSITIVE_ASYMMETRY: entry % mixes sensitive and non-sensitive legs', v_entry_id
            USING ERRCODE = '23514';
    END IF;

    -- Invariant I1a: Closed double-entry balance for balance-sheet accounts (01..99, 000.BAL, 000.UNM)
    IF v_bal_dr <> v_bal_cr THEN
        RAISE EXCEPTION 'ERR_I1A_BALANCE_MISMATCH: entry % balance Dr=% <> Cr=%', v_entry_id, v_bal_dr, v_bal_cr
            USING ERRCODE = '23514';
    END IF;

    -- Invariant I1b: Closed double-entry balance for off-balance accounts (001..011 via bridge 000.OB)
    IF v_off_dr <> v_off_cr THEN
        RAISE EXCEPTION 'ERR_I1B_OFFBALANCE_MISMATCH: entry % off_balance Dr=% <> Cr=% (use 000.OB bridge)', v_entry_id, v_off_dr, v_off_cr
            USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_journal_entry_dual_balance() OWNER TO aifina_owner;

CREATE OR REPLACE FUNCTION axioma.fn_forbid_line_append_after_seal()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM public.fin_entry_seal s
        WHERE s.org_id = NEW.org_id AND s.entry_id = NEW.entry_id
    ) THEN
        RAISE EXCEPTION 'ERR_ENTRY_ALREADY_SEALED: cannot append lines to sealed entry %', NEW.entry_id
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_forbid_line_append_after_seal() OWNER TO aifina_owner;

CREATE TRIGGER trg_fin_line_no_post_after_seal
    BEFORE INSERT ON public.fin_journal_line
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_forbid_line_append_after_seal();

-- O(N) once-per-entry validation at fin_entry_seal / COMMIT (no O(N^2) per-line scan)
CREATE CONSTRAINT TRIGGER trg_fin_journal_entry_balance_i1
    AFTER INSERT ON public.fin_entry_seal
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_enforce_journal_entry_dual_balance();

-- -----------------------------------------------------------------------------
-- 6. Partial & Full Red Storno Ceiling Trigger `I3` (ADR-020)
-- -----------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION axioma.fn_enforce_red_storno_ceiling_i3()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_orig      RECORD;
    v_cum_base  NUMERIC;
    v_cum_amt   NUMERIC;
    v_cum_nu    NUMERIC;
    v_cum_pr    NUMERIC;
    v_cum_vr    NUMERIC;
    v_cum_qty   NUMERIC;
BEGIN
    IF NEW.storno_of_line_id IS NULL THEN
        RETURN NULL;
    END IF;

    -- Serialize concurrent partial storno attempts targeting the same original line
    PERFORM pg_advisory_xact_lock(hashtextextended(NEW.org_id || ':storno:' || NEW.storno_of_line_id, 0));

    SELECT id, book_code, side, account_version_id, is_red_storno,
           amount_minor, base_amount_minor, nu_amount_minor, pr_amount_minor, vr_amount_minor, qty_micro
    INTO v_orig
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND id = NEW.storno_of_line_id;

    IF NOT FOUND OR v_orig.is_red_storno THEN
        RAISE EXCEPTION 'I3_INVALID_STORNO_TARGET: line % cannot reference missing or red-storno line %',
            NEW.id, NEW.storno_of_line_id
            USING ERRCODE = '23514';
    END IF;

    IF NEW.book_code <> v_orig.book_code THEN
        RAISE EXCEPTION 'I3_STORNO_BOOK_MISMATCH: storno line % book % <> original book %',
            NEW.id, NEW.book_code, v_orig.book_code
            USING ERRCODE = '23514';
    END IF;

    IF NEW.is_red_storno AND (NEW.side <> v_orig.side OR NEW.account_version_id <> v_orig.account_version_id) THEN
        RAISE EXCEPTION 'I3_RED_STORNO_SIDE_MUTATION: red storno % must preserve original side (%) and account (%)',
            NEW.id, v_orig.side, v_orig.account_version_id
            USING ERRCODE = '23514';
    END IF;

    IF NEW.is_red_storno AND (
        (v_orig.base_amount_minor >= 0 AND NEW.base_amount_minor > 0)
        OR (v_orig.amount_minor >= 0 AND NEW.amount_minor > 0)
        OR (v_orig.nu_amount_minor >= 0 AND NEW.nu_amount_minor > 0)
        OR (v_orig.pr_amount_minor >= 0 AND NEW.pr_amount_minor > 0)
        OR (v_orig.vr_amount_minor >= 0 AND NEW.vr_amount_minor > 0)
        OR (v_orig.qty_micro >= 0 AND NEW.qty_micro > 0)
    ) THEN
        RAISE EXCEPTION 'I3_RED_STORNO_SIGN_VIOLATION: red storno % must have non-positive deltas against non-negative original %',
            NEW.id, v_orig.id
            USING ERRCODE = '23514';
    END IF;

    SELECT
        COALESCE(SUM(ABS(base_amount_minor)), 0),
        COALESCE(SUM(ABS(amount_minor)), 0),
        COALESCE(SUM(ABS(nu_amount_minor)), 0),
        COALESCE(SUM(ABS(pr_amount_minor)), 0),
        COALESCE(SUM(ABS(vr_amount_minor)), 0),
        COALESCE(SUM(ABS(qty_micro)), 0)
    INTO v_cum_base, v_cum_amt, v_cum_nu, v_cum_pr, v_cum_vr, v_cum_qty
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id
      AND storno_of_line_id = v_orig.id;

    IF v_cum_base > ABS(v_orig.base_amount_minor)
       OR v_cum_amt > ABS(v_orig.amount_minor)
       OR v_cum_nu > ABS(v_orig.nu_amount_minor)
       OR v_cum_pr > ABS(v_orig.pr_amount_minor)
       OR v_cum_vr > ABS(v_orig.vr_amount_minor)
       OR v_cum_qty > ABS(v_orig.qty_micro)
    THEN
        RAISE EXCEPTION 'I3_STORNO_OVERFLOW: cumulative storno (base=%, amt=%, nu=%, pr=%, vr=%, qty=%) exceeds original line %',
            v_cum_base, v_cum_amt, v_cum_nu, v_cum_pr, v_cum_vr, v_cum_qty, v_orig.id
            USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() OWNER TO aifina_owner;

CREATE CONSTRAINT TRIGGER trg_fin_journal_line_storno_i3
    AFTER INSERT ON public.fin_journal_line
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_enforce_red_storno_ceiling_i3();

-- -----------------------------------------------------------------------------
-- 7. WORM Append-Only Guard (INV-FIN-01, 402-FZ Statutory Immutability)
-- -----------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION axioma.fn_worm_append_only_guard()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: % on append-only table %.% is strictly prohibited (402-FZ / INV-FIN-01)',
        TG_OP, TG_TABLE_SCHEMA, TG_TABLE_NAME
        USING ERRCODE = '55000';
END;
$$;
ALTER FUNCTION axioma.fn_worm_append_only_guard() OWNER TO aifina_owner;

CREATE TRIGGER trg_worm_fin_journal_entry
    BEFORE UPDATE OR DELETE ON public.fin_journal_entry
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_journal_entry_trunc
    BEFORE TRUNCATE ON public.fin_journal_entry
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_journal_line
    BEFORE UPDATE OR DELETE ON public.fin_journal_line
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_journal_line_trunc
    BEFORE TRUNCATE ON public.fin_journal_line
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_entry_seal
    BEFORE UPDATE OR DELETE ON public.fin_entry_seal
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_dimension_set
    BEFORE UPDATE OR DELETE ON public.fin_dimension_set
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_entry_seal
    BEFORE UPDATE OR DELETE ON public.fin_entry_seal
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_dimension_set_entry
    BEFORE UPDATE OR DELETE ON public.fin_dimension_set_entry
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_sys_audit_record
    BEFORE UPDATE OR DELETE ON public.sys_audit_record
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_sys_audit_record_trunc
    BEFORE TRUNCATE ON public.sys_audit_record
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

-- -----------------------------------------------------------------------------
-- 8. Install Paired RESTRICTIVE + PERMISSIVE FORCE RLS on All Tenant Tables
-- -----------------------------------------------------------------------------
CALL axioma.install_paired_force_rls('public', 'ref_direction',           'org_id', 'id',           NULL,                 FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'ref_article',             'org_id', NULL,           'is_sensitive',       FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'party_party',             'org_id', NULL,           NULL,                 FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'cat_contract',            'org_id', NULL,           NULL,                 FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_account',             'org_id', NULL,           NULL,                 FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_account_version',     'org_id', NULL,           NULL,                 FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_dimension_set',       'org_id', NULL,           NULL,                 TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_dimension_set_entry', 'org_id', NULL,           NULL,                 TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_journal_entry',       'org_id', NULL,           NULL,                 TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_entry_seal',          'org_id', NULL,           NULL,                 TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_journal_line',        'org_id', 'direction_id', 'is_sensitive_entry', TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'sys_audit_record',        'org_id', NULL,           NULL,                 TRUE,  FALSE);

COMMIT;
