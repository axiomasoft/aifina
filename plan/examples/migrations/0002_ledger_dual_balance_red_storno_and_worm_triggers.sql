-- =============================================================================
-- AiFina 2.0 — Reference Migration 0002 (`aifina-store-pg`, sqlx 0.9, PG 19.0)
-- Multi-Book Universal Journal, Period Locks, BLAKE3 Subkonto Dimensions,
-- Correspondence Pairs, Dual Balance (I1a + I1b via 000.OB), O(1) Red Storno
-- Ceiling (`fin_storno_ceiling`, I3) & WORM Append-Only Guards
-- Normative Sources: ADR-004, ADR-018..024, DDL 00 (§5), DDL 02 (§2), specs/v2/01
-- =============================================================================

BEGIN;

-- -----------------------------------------------------------------------------
-- 1. Supporting Analytical Catalogs & Audit Trail (4 Hot Subkonto Slots + WORM)
-- -----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.ref_direction (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    contract_kind           TEXT COLLATE "C" NOT NULL
        CHECK (contract_kind IN (
            'BUYER', 'SUPPLIER', 'COMMISSION_PRINCIPAL', 'COMMISSION_AGENT',
            'LOAN_ISSUED', 'LOAN_RECEIVED', 'LEASE_FSBU25', 'CONSTRUCTION_PBU2', 'GOV_IGK_44_223'
        )),
    number                  TEXT             NOT NULL,
    signed_on               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(signed_on)),
    valid_to                TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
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
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
-- 1.5 Multidimensional Period Lock Tables (`fin_period_lock` & `fin_tax_period_lock`)
--     (ADR-022: 4-state GL lock + independent statutory declaration main-sheet lock)
-- -----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.fin_period_lock (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    book_code                   TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    period_id                   TEXT COLLATE "C" NOT NULL CHECK (period_id ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    lock_status                 TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (lock_status IN ('OPEN', 'SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')),
    lock_epoch                  BIGINT           NOT NULL DEFAULT 1 CHECK (lock_epoch >= 1),
    dual_control_reopen_token   TEXT COLLATE "C",
    updated_by                  TEXT COLLATE "C" NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code, period_id)
);

-- GL projection. The universal tax_period_lock is versioned by filing unit (v2/02).
CREATE TABLE IF NOT EXISTS public.fin_tax_period_lock (
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    tax_regime                  TEXT COLLATE "C" NOT NULL
        CHECK (tax_regime IN ('VAT', 'PROFIT_TAX', 'USN', 'NDFL_RSV', 'PROPERTY_LAND_TRANSPORT')),
    period_id                   TEXT COLLATE "C" NOT NULL
        CHECK (period_id ~ '^[0-9]{4}-(0[1-9]|1[0-2]|Q[1-4]|Y)$'),
    lock_status                 TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (lock_status IN ('OPEN', 'DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED')),
    base_snapshot_id            TEXT COLLATE "C",
    lock_epoch                  BIGINT           NOT NULL DEFAULT 1 CHECK (lock_epoch >= 1),
    updated_by                  TEXT COLLATE "C" NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    CHECK (lock_status = 'OPEN' OR (base_snapshot_id IS NOT NULL AND length(trim(base_snapshot_id)) > 0)),
    PRIMARY KEY (org_id, tax_regime, period_id)
);

-- One durable permission per approved reopen at the current epoch. The protected
-- handler records a completed authz decision and verifies the two actors' scopes.
CREATE TABLE public.fin_period_reopen_approval (
    org_id TEXT NOT NULL,
    book_code TEXT NOT NULL,
    period_id TEXT NOT NULL,
    lock_epoch BIGINT NOT NULL CHECK (lock_epoch >= 1),
    approval_id TEXT NOT NULL,
    requester_id TEXT NOT NULL,
    approver_id TEXT NOT NULL CHECK (approver_id <> requester_id),
    PRIMARY KEY (org_id, approval_id),
    UNIQUE (org_id, book_code, period_id, lock_epoch),
    FOREIGN KEY (org_id, book_code, period_id)
        REFERENCES public.fin_period_lock (org_id, book_code, period_id)
);

-- Issued inside the posting TX by the trusted period handler after PDP / run admission.
-- SQLite restricts writes to this table to that handler on the private writer connection.
CREATE TABLE public.fin_soft_post_admission (
    org_id TEXT NOT NULL,
    book_code TEXT NOT NULL,
    period_id TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    lock_epoch BIGINT NOT NULL CHECK (lock_epoch >= 1),
    close_run_id TEXT,
    override_reason TEXT,
    PRIMARY KEY (org_id, entry_id),
    FOREIGN KEY (org_id, book_code, period_id)
        REFERENCES public.fin_period_lock (org_id, book_code, period_id),
    CHECK ((close_run_id IS NOT NULL AND override_reason IS NULL) OR
           (close_run_id IS NULL AND override_reason IS NOT NULL AND length(trim(override_reason)) > 0))
);

CREATE OR REPLACE FUNCTION axioma.fn_guard_period_lock_transitions()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_TABLE_NAME = 'fin_period_lock' AND OLD.lock_status = 'BFO_APPROVED_SEALED' THEN
        RAISE EXCEPTION 'ERR_SEALED_BFO_IMMUTABLE' USING ERRCODE = '55000';
    END IF;
    IF TG_TABLE_NAME = 'fin_tax_period_lock' AND OLD.lock_status = 'CAMERAL_CLOSED_SEALED' THEN
        RAISE EXCEPTION 'ERR_TAX_PERIOD_SEALED_IRREVERSIBLE' USING ERRCODE = '55000';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_PERIOD_LOCK_DELETE' USING ERRCODE = '55000';
    END IF;
    IF NEW.lock_epoch <> OLD.lock_epoch + 1 THEN
        RAISE EXCEPTION 'ERR_PERIOD_LOCK_EPOCH_ROLLBACK' USING ERRCODE = '55000';
    END IF;

    IF TG_TABLE_NAME = 'fin_period_lock' THEN
        IF (NEW.org_id, NEW.book_code, NEW.period_id) <> (OLD.org_id, OLD.book_code, OLD.period_id) THEN
            RAISE EXCEPTION 'ERR_PERIOD_LOCK_KEY_CHANGE' USING ERRCODE = '55000';
        END IF;
        IF NEW.lock_status <> OLD.lock_status AND (OLD.lock_status, NEW.lock_status) NOT IN (
            ('OPEN', 'SOFT_CLOSED'), ('SOFT_CLOSED', 'HARD_CLOSED'),
            ('HARD_CLOSED', 'SOFT_CLOSED'), ('HARD_CLOSED', 'BFO_APPROVED_SEALED')
        ) THEN
            RAISE EXCEPTION 'ERR_PERIOD_LOCK_TRANSITION' USING ERRCODE = '55000';
        END IF;
        IF OLD.lock_status = 'HARD_CLOSED' AND NEW.lock_status = 'SOFT_CLOSED'
           AND NOT EXISTS (
                SELECT 1 FROM public.fin_period_reopen_approval a
                WHERE a.org_id = OLD.org_id AND a.book_code = OLD.book_code AND a.period_id = OLD.period_id
                  AND a.lock_epoch = OLD.lock_epoch AND a.approval_id = NEW.dual_control_reopen_token
            ) THEN
            RAISE EXCEPTION 'ERR_PERIOD_REOPEN_DUAL_CONTROL_REQUIRED' USING ERRCODE = '55000';
        END IF;
    ELSIF (NEW.org_id, NEW.tax_regime, NEW.period_id) <> (OLD.org_id, OLD.tax_regime, OLD.period_id)
       OR (OLD.lock_status <> 'OPEN' AND NEW.base_snapshot_id IS DISTINCT FROM OLD.base_snapshot_id) THEN
        RAISE EXCEPTION 'ERR_TAX_LOCK_IDENTITY_CHANGE' USING ERRCODE = '55000';
    ELSIF OLD.lock_status <> NEW.lock_status AND (OLD.lock_status, NEW.lock_status) NOT IN (
        ('OPEN', 'DECLARATION_FILED'), ('DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED')
    ) THEN
        RAISE EXCEPTION 'ERR_TAX_PERIOD_LOCK_TRANSITION' USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_period_lock_transitions() OWNER TO aifina_owner;

CREATE TRIGGER trg_fin_period_lock_transitions
    BEFORE UPDATE OR DELETE ON public.fin_period_lock
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_period_lock_transitions();

CREATE TRIGGER trg_tax_period_lock_transitions
    BEFORE UPDATE OR DELETE ON public.fin_tax_period_lock
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_period_lock_transitions();

-- -----------------------------------------------------------------------------
-- 2. Chart of Accounts Identity & Bitemporal Version Slice (94n + 001..012 + 000.OB)
-- -----------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.fin_account (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
            'none', 'monetary_spot', 'monetary_deferred_nu', 'contract_driven',
            'net_foreign_investment', 'non_monetary_historical'
        )),
    pbu18_category              TEXT COLLATE "C" NOT NULL DEFAULT 'excluded',
    subkonto_schema             TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (subkonto_schema::jsonb IS NOT NULL),
    valid_from                  TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to                    TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
    recorded_at                 BIGINT           NOT NULL,
    superseded_at               BIGINT,
    superseded_by_id            TEXT COLLATE "C",
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, account_id)       REFERENCES public.fin_account         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES public.fin_account_version (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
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
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
    target_ulid             TEXT COLLATE "C" NOT NULL CHECK (target_ulid ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    PRIMARY KEY (org_id, dimension_set_id, dim_type_code),
    FOREIGN KEY (org_id, dimension_set_id) REFERENCES public.fin_dimension_set (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX fin_dim_entry_reverse_lookup_idx
    ON public.fin_dimension_set_entry (org_id, dim_type_code, target_ulid, dimension_set_id);

-- -----------------------------------------------------------------------------
-- 4. Multi-Book Universal Journal Header `fin_journal_entry`, Lines `fin_journal_line`,
--    Correspondence Pairs `fin_journal_corr_pair` & O(1) `fin_storno_ceiling`
-- -----------------------------------------------------------------------------
CREATE TABLE public.fin_journal_entry (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    seal_entry_id           TEXT COLLATE "C" NOT NULL CHECK (seal_entry_id = id),
    book_code               TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    posting_group_id        TEXT COLLATE "C" NOT NULL CHECK (posting_group_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION',
            'PRIOR_PERIOD_RESTATEMENT_84'
        )),
    entry_kind              TEXT COLLATE "C" NOT NULL DEFAULT 'regular'
        CHECK (entry_kind IN (
            'regular', 'storno', 'settlement_clearing', 'settlement_reclass',
            'fx_revaluation', 'cost_adjustment', 'month_close', 'year_reformation',
            'opening_balance', 'vgo_elimination'
        )),
    storno_mode             TEXT COLLATE "C" NOT NULL DEFAULT 'red_negative'
        CHECK (storno_mode IN ('red_negative', 'counter_entry')),
    storno_scope            TEXT COLLATE "C"
        CHECK (storno_scope IS NULL OR storno_scope IN ('full', 'partial')),
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    reversal_of_id          TEXT COLLATE "C",
    document_id             TEXT COLLATE "C",
    close_run_id            TEXT COLLATE "C",
    -- 5-dimensional BusinessDate vector (ADR-022, T09: strict ISO calendar dates without UTC drift)
    economic_date           TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(economic_date)),
    edo_received_on         TEXT COLLATE "C" CHECK (edo_received_on IS NULL OR axioma.is_valid_iso_date(edo_received_on)),
    doc_signed_on           TEXT COLLATE "C" CHECK (doc_signed_on IS NULL OR axioma.is_valid_iso_date(doc_signed_on)),
    occurred_on             TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(occurred_on)),
    posting_period          TEXT COLLATE "C" NOT NULL
        CHECK (posting_period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$' AND posting_period = substring(occurred_on, 1, 7)),
    tax_period_nu           TEXT COLLATE "C",
    vat_period              TEXT COLLATE "C",
    vat_sheet_kind          TEXT COLLATE "C"
        CHECK (vat_sheet_kind IS NULL OR vat_sheet_kind IN ('main', 'additional_sheet')),
    -- Mandatory ledger journal audit & provenance columns (`crates/aifina-ledger`)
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
    UNIQUE (org_id, id, book_code),
    UNIQUE (org_id, book_code, sequence),
    FOREIGN KEY (org_id, reversal_of_id, book_code) REFERENCES public.fin_journal_entry (org_id, id, book_code) ON DELETE RESTRICT,
    CHECK (
        (entry_kind = 'storno' AND reversal_of_id IS NOT NULL AND storno_scope IS NOT NULL
            AND ((storno_mode = 'red_negative' AND is_red_storno = TRUE)
              OR (storno_mode = 'counter_entry' AND is_red_storno = FALSE)))
        OR
        (entry_kind <> 'storno' AND reversal_of_id IS NULL AND storno_scope IS NULL AND is_red_storno = FALSE)
    )
);

CREATE UNIQUE INDEX fin_entry_idempotency_uq
    ON public.fin_journal_entry (org_id, book_code, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

-- Full storno is at-most-once per original entry; partial stornos are bounded by `fin_storno_ceiling` (I3)
CREATE UNIQUE INDEX fin_entry_full_storno_once_uq
    ON public.fin_journal_entry (org_id, book_code, reversal_of_id)
    WHERE entry_kind = 'storno' AND storno_scope = 'full' AND reversal_of_id IS NOT NULL;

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

ALTER TABLE public.fin_journal_entry
    ADD CONSTRAINT fk_fin_entry_requires_seal
    FOREIGN KEY (org_id, seal_entry_id)
    REFERENCES public.fin_entry_seal (org_id, entry_id)
    DEFERRABLE INITIALLY DEFERRED;

CREATE TABLE public.fin_journal_line (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT COLLATE "C" NOT NULL,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    line_no                 BIGINT           NOT NULL CHECK (line_no BETWEEN 1 AND 9000),
    side                    TEXT COLLATE "C" NOT NULL CHECK (side IN ('debit', 'credit')),
    account_version_id      TEXT COLLATE "C" NOT NULL,
    -- Zero-Float signed int64 minor units (kopecks) & micro-quantities (10^6), bounded to +-(10^15 - 1)
    -- ADR-018 & ADR-024: 0 physical PBU 18 diff-amount columns on journal lines; balance-sheet PBU 18/02 (Order 121n)
    currency                TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    amount_minor            BIGINT           NOT NULL CHECK (amount_minor BETWEEN -999999999999999 AND 999999999999999),
    base_amount_minor       BIGINT           NOT NULL CHECK (base_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    nu_amount_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (nu_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    qty_micro               BIGINT           NOT NULL DEFAULT 0 CHECK (qty_micro BETWEEN -999999999999999 AND 999999999999999),
    -- 4 Hot Typed Subkonto Slots (>95% OSV without JOIN) + BLAKE3 Dimension Set + Open-Item Trace
    party_id                TEXT COLLATE "C",
    contract_id             TEXT COLLATE "C",
    direction_id            TEXT COLLATE "C",
    article_id              TEXT COLLATE "C",
    dimension_set_id        TEXT COLLATE "C",
    open_item_id            TEXT COLLATE "C",
    -- Native Red Storno, P&L Recon Bridge, 3-Channel PBU 18/02 (Order 121n) & Sensitivity
    is_red_storno           BOOLEAN          NOT NULL DEFAULT FALSE,
    storno_of_line_id       TEXT COLLATE "C",
    recon_bridge_code       TEXT COLLATE "C" NOT NULL DEFAULT 'IDENTICAL'
        CHECK (recon_bridge_code IN (
            'IDENTICAL', 'VAT_EXTRACTION_BRIDGE', 'TIMING_ACCRUAL_DIFF',
            'VALUATION_POLICY_DIFF', 'SCOPE_MGMT_ONLY', 'TAX_NON_DEDUCTIBLE_PERM',
            'CURRENT_PROFIT_TAX', 'TAX_TEMPORARY_DIFF', 'INTERCOMPANY_ELIMINATION',
            'PRIOR_PERIOD_RESTATEMENT_84'
        )),
    pbu18_origin            TEXT COLLATE "C" NOT NULL DEFAULT 'pnl_99'
        CHECK (pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')),
    tax_diff_code           TEXT COLLATE "C"
        CHECK (tax_diff_code IS NULL OR tax_diff_code IN (
            'PERM_ART270_NONDED', 'PERM_ART264_CAP_EXCESS', 'PERM_ART54_PRIOR_YEAR_RATE',
            'PERM_ART251_EXEMPT', 'PERM_ART251_INCOME_EXEMPT_NEG', 'STRUCT_VAT_EXTRACTION',
            'TEMP_CARRYING_DIFF', 'TEMP_LOSS_283', 'RATE_CHANGE_REMEASURE'
        )),
    tax_calculation_id      TEXT COLLATE "C",
    is_sensitive_entry      BOOLEAN          NOT NULL DEFAULT FALSE,
    ext                     TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (ext::jsonb IS NOT NULL),
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, entry_id, line_no),
    FOREIGN KEY (org_id, entry_id, book_code) REFERENCES public.fin_journal_entry   (org_id, id, book_code) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, account_version_id)  REFERENCES public.fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, party_id)            REFERENCES public.party_party         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)         REFERENCES public.cat_contract        (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, direction_id)        REFERENCES public.ref_direction       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, article_id)          REFERENCES public.ref_article         (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, dimension_set_id)    REFERENCES public.fin_dimension_set   (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, storno_of_line_id)   REFERENCES public.fin_journal_line    (org_id, id) ON DELETE RESTRICT,
    -- Red-storno lines (including negative legs inside 4-leg `settlement_reclass`) MUST point to their target line
    CHECK (NOT is_red_storno OR storno_of_line_id IS NOT NULL),
    -- Signed Red Storno Polarity Invariant across all 4 measures (ADR-020):
    CHECK (
        (NOT is_red_storno AND amount_minor >= 0 AND base_amount_minor >= 0 AND nu_amount_minor >= 0 AND qty_micro >= 0
            AND (base_amount_minor > 0 OR nu_amount_minor > 0 OR amount_minor > 0 OR qty_micro > 0))
        OR
        (is_red_storno AND amount_minor <= 0 AND base_amount_minor <= 0 AND nu_amount_minor <= 0 AND qty_micro <= 0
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

-- Explicit Dr<->Cr Correspondence Pair Artifact (`fin_journal_corr_pair`, OPUS-Z8-17/18):
-- Eliminates N-to-M heuristic ambiguity for Tier 1 `rpt_rollup_corr_month` and Order 62n Section 3.
CREATE TABLE public.fin_journal_corr_pair (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    entry_id                TEXT COLLATE "C" NOT NULL,
    pair_no                 INTEGER          NOT NULL CHECK (pair_no BETWEEN 1 AND 9000),
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    debit_line_no           BIGINT           NOT NULL,
    credit_line_no          BIGINT           NOT NULL,
    debit_account_ver_id    TEXT COLLATE "C" NOT NULL,
    credit_account_ver_id   TEXT COLLATE "C" NOT NULL,
    base_amount_minor       BIGINT           NOT NULL CHECK (base_amount_minor BETWEEN -999999999999999 AND 999999999999999 AND base_amount_minor <> 0),
    nu_amount_minor         BIGINT           NOT NULL DEFAULT 0 CHECK (nu_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    is_sensitive_entry      BOOLEAN          NOT NULL DEFAULT FALSE,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, entry_id, pair_no),
    FOREIGN KEY (org_id, entry_id, book_code)      REFERENCES public.fin_journal_entry   (org_id, id, book_code) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, entry_id, debit_line_no)  REFERENCES public.fin_journal_line    (org_id, entry_id, line_no) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, entry_id, credit_line_no) REFERENCES public.fin_journal_line    (org_id, entry_id, line_no) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, debit_account_ver_id)     REFERENCES public.fin_account_version (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, credit_account_ver_id)    REFERENCES public.fin_account_version (org_id, id) ON DELETE RESTRICT
);

-- O(1) Row-Locked Cumulative Storno Ceiling (`fin_storno_ceiling`, OPUS-Z1-07/17):
-- Mutated exclusively by `axioma_ledger_guard` inside `fn_enforce_red_storno_ceiling_i3`.
CREATE TABLE public.fin_storno_ceiling (
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    orig_line_id            TEXT COLLATE "C" NOT NULL,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')),
    cum_amount_minor        BIGINT           NOT NULL DEFAULT 0 CHECK (cum_amount_minor >= 0),
    cum_base_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (cum_base_minor >= 0),
    cum_nu_minor            BIGINT           NOT NULL DEFAULT 0 CHECK (cum_nu_minor >= 0),
    cum_qty_micro           BIGINT           NOT NULL DEFAULT 0 CHECK (cum_qty_micro >= 0),
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (org_id, orig_line_id),
    FOREIGN KEY (org_id, orig_line_id) REFERENCES public.fin_journal_line (org_id, id) ON DELETE RESTRICT
);

-- Updatable security-invoker view alias `fin_posting_line` (DDL 02 §2.2 compatibility)
CREATE OR REPLACE VIEW public.fin_posting_line
    WITH (security_invoker = true)
    AS SELECT * FROM public.fin_journal_line;
ALTER VIEW public.fin_posting_line OWNER TO aifina_owner;
GRANT SELECT, INSERT ON public.fin_posting_line TO axioma_app;

-- -----------------------------------------------------------------------------
-- 5. Period-Lock & Write-Admission Guard on `fin_journal_entry` (`axioma_ledger_guard`)
-- -----------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION axioma.fn_enforce_entry_period_lock()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_lock_status   TEXT;
    v_lock_epoch    BIGINT;
    v_vat_status    TEXT;
BEGIN
    PERFORM axioma.assert_write_admission(NEW.org_id);

    -- Ensure lock row exists (prevents FOR SHARE lock-nothing race on first posting of a period)
    INSERT INTO public.fin_period_lock (
        org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at
    ) VALUES (
        NEW.org_id, NEW.book_code, NEW.posting_period, 'OPEN', 1, NEW.posted_by, NEW.created_at
    )
    ON CONFLICT (org_id, book_code, period_id) DO NOTHING;

    SELECT lock_status, lock_epoch INTO v_lock_status, v_lock_epoch
    FROM public.fin_period_lock
    WHERE org_id = NEW.org_id
      AND book_code = NEW.book_code
      AND period_id = NEW.posting_period
    FOR SHARE;

    IF v_lock_status IN ('HARD_CLOSED', 'BFO_APPROVED_SEALED') THEN
        RAISE EXCEPTION 'ERR_PERIOD_CLOSED: book % period % is %',
            NEW.book_code, NEW.posting_period, v_lock_status
            USING ERRCODE = '55000';
    END IF;

    IF v_lock_status = 'SOFT_CLOSED'
       AND NOT EXISTS (
           SELECT 1 FROM public.fin_soft_post_admission a
           WHERE (a.org_id, a.book_code, a.period_id, a.entry_id, a.actor_id, a.lock_epoch)
               = (NEW.org_id, NEW.book_code, NEW.posting_period, NEW.id, NEW.posted_by, v_lock_epoch)
             AND a.close_run_id IS NOT DISTINCT FROM NEW.close_run_id
       ) THEN
        RAISE EXCEPTION 'ERR_PERIOD_SOFT_CLOSED: posting into % (%) requires verified admission',
            NEW.posting_period, NEW.book_code
            USING ERRCODE = '55000';
    END IF;

    -- Statutory VAT main-sheet lock (Art. 81 NK RF: filed quarter requires `additional_sheet`)
    IF NEW.vat_period IS NOT NULL AND COALESCE(NEW.vat_sheet_kind, 'main') = 'main' THEN
        INSERT INTO public.fin_tax_period_lock (
            org_id, tax_regime, period_id, lock_status, lock_epoch, updated_by, updated_at
        ) VALUES (NEW.org_id, 'VAT', NEW.vat_period, 'OPEN', 1, NEW.posted_by, NEW.created_at)
        ON CONFLICT (org_id, tax_regime, period_id) DO NOTHING;
        SELECT lock_status INTO v_vat_status
        FROM public.fin_tax_period_lock
        WHERE org_id = NEW.org_id
          AND tax_regime = 'VAT'
          AND period_id = NEW.vat_period
        FOR SHARE;

        IF v_vat_status IN ('DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED') THEN
            RAISE EXCEPTION 'ERR_TAX_PERIOD_MAIN_SHEET_LOCKED: VAT period % is %; post via additional_sheet',
                NEW.vat_period, v_vat_status
                USING ERRCODE = '55000';
        END IF;
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_entry_period_lock() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_enforce_entry_period_lock() FROM PUBLIC;

CREATE TRIGGER trg_fin_entry_period_lock_guard
    BEFORE INSERT ON public.fin_journal_entry
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_enforce_entry_period_lock();

-- -----------------------------------------------------------------------------
-- 6. Deferred Dual-Balance Invariant Trigger (`axioma_ledger_guard`, I1a + I1b)
-- -----------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION axioma.fn_enforce_journal_entry_dual_balance()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_org_id            TEXT := COALESCE(NEW.org_id, OLD.org_id);
    v_entry_id          TEXT := NEW.entry_id;
    v_entry             RECORD;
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
    SELECT id, book_code, entry_kind, storno_scope, reversal_of_id
    INTO v_entry
    FROM public.fin_journal_entry
    WHERE org_id = v_org_id AND id = v_entry_id;

    SELECT
        COUNT(*),
        COUNT(*) FILTER (WHERE l.book_code <> v_entry.book_code),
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

    -- Invariant I1b: Closed double-entry balance for off-balance accounts (001..012 via bridge 000.OB)
    IF v_off_dr <> v_off_cr THEN
        RAISE EXCEPTION 'ERR_I1B_OFFBALANCE_MISMATCH: entry % off_balance Dr=% <> Cr=% (use 000.OB bridge)', v_entry_id, v_off_dr, v_off_cr
            USING ERRCODE = '23514';
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.fin_journal_entry h
            JOIN public.fin_journal_line o ON o.org_id = h.org_id AND o.entry_id = h.reversal_of_id
            WHERE h.org_id = v_org_id AND h.id = v_entry_id
              AND h.entry_kind = 'storno' AND h.storno_scope = 'full'
              AND NOT EXISTS (
                  SELECT 1 FROM public.fin_journal_line l
                  WHERE l.org_id = o.org_id AND l.entry_id = h.id AND l.storno_of_line_id = o.id
                    AND ABS(l.amount_minor) = ABS(o.amount_minor)
                    AND ABS(l.base_amount_minor) = ABS(o.base_amount_minor)
                    AND ABS(l.nu_amount_minor) = ABS(o.nu_amount_minor)
                    AND ABS(l.qty_micro) = ABS(o.qty_micro)
              )
    ) THEN
        RAISE EXCEPTION 'ERR_FULL_STORNO_INCOMPLETE' USING ERRCODE = '23514';
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.fin_journal_line l
            WHERE l.org_id = v_org_id AND l.entry_id = v_entry_id
              AND l.base_amount_minor <> COALESCE((
                  SELECT SUM(p.base_amount_minor) FROM public.fin_journal_corr_pair p
                  WHERE p.org_id = l.org_id AND p.entry_id = l.entry_id
                    AND ((l.side = 'debit' AND p.debit_line_no = l.line_no)
                      OR (l.side = 'credit' AND p.credit_line_no = l.line_no))
              ), 0)
    ) THEN
        RAISE EXCEPTION 'ERR_CORR_PAIR_SUM_MISMATCH' USING ERRCODE = '23514';
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.fin_journal_corr_pair p
            JOIN public.fin_journal_line d ON d.org_id = p.org_id AND d.entry_id = p.entry_id AND d.line_no = p.debit_line_no
            JOIN public.fin_journal_line c ON c.org_id = p.org_id AND c.entry_id = p.entry_id AND c.line_no = p.credit_line_no
            JOIN public.fin_account_version dv ON dv.org_id = d.org_id AND dv.id = d.account_version_id
            JOIN public.fin_account_version cv ON cv.org_id = c.org_id AND cv.id = c.account_version_id
            WHERE p.org_id = v_org_id AND p.entry_id = v_entry_id
              AND (d.side <> 'debit' OR c.side <> 'credit' OR dv.account_class <> cv.account_class
                OR p.debit_account_ver_id <> d.account_version_id OR p.credit_account_ver_id <> c.account_version_id
                OR p.is_sensitive_entry <> d.is_sensitive_entry OR p.is_sensitive_entry <> c.is_sensitive_entry
                OR (p.base_amount_minor < 0) <> d.is_red_storno OR (p.base_amount_minor < 0) <> c.is_red_storno)
    ) THEN
        RAISE EXCEPTION 'ERR_CORR_PAIR_ENDPOINT' USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_journal_entry_dual_balance() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_enforce_journal_entry_dual_balance() FROM PUBLIC;

CREATE OR REPLACE FUNCTION axioma.fn_forbid_line_append_after_seal()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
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
ALTER FUNCTION axioma.fn_forbid_line_append_after_seal() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_forbid_line_append_after_seal() FROM PUBLIC;

CREATE TRIGGER trg_fin_line_01_no_post_after_seal
    BEFORE INSERT ON public.fin_journal_line
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_forbid_line_append_after_seal();

CREATE TRIGGER trg_fin_corr_pair_no_post_after_seal
    BEFORE INSERT ON public.fin_journal_corr_pair
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_forbid_line_append_after_seal();

-- O(N) once-per-entry validation at fin_entry_seal / COMMIT (no O(N^2) per-line scan)
CREATE CONSTRAINT TRIGGER trg_fin_journal_entry_balance_i1
    AFTER INSERT ON public.fin_entry_seal
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_enforce_journal_entry_dual_balance();

-- -----------------------------------------------------------------------------
-- 7. Immediate O(1) Red & Counter Storno Ceiling + Account Slice Trigger `I3`
-- -----------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION axioma.fn_enforce_red_storno_ceiling_i3()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_entry     RECORD;
    v_av        RECORD;
    v_orig      RECORD;
    v_cum_amt   BIGINT;
    v_cum_base  BIGINT;
    v_cum_nu    BIGINT;
    v_cum_qty   BIGINT;
BEGIN
    SELECT id, entry_kind, storno_mode, reversal_of_id, occurred_on
    INTO v_entry
    FROM public.fin_journal_entry
    WHERE org_id = NEW.org_id AND id = NEW.entry_id;

    SELECT id, valid_from, valid_to
    INTO v_av
    FROM public.fin_account_version
    WHERE org_id = NEW.org_id AND id = NEW.account_version_id;

    IF v_entry.entry_kind = 'storno' AND NEW.is_red_storno <> (v_entry.storno_mode = 'red_negative') THEN
        RAISE EXCEPTION 'I3_STORNO_MODE_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (
        SELECT 1 FROM public.fin_account_version v
        JOIN public.fin_account a ON a.org_id = v.org_id AND a.id = v.account_id
        WHERE v.org_id = NEW.org_id AND v.id = NEW.account_version_id
          AND a.book_scope NOT IN ('SHARED', NEW.book_code)
    ) THEN
        RAISE EXCEPTION 'ERR_ACCOUNT_BOOK_SCOPE' USING ERRCODE = '23514';
    END IF;
    IF NEW.nu_amount_minor <> 0 AND (NEW.book_code <> 'RSBU' OR EXISTS (
        SELECT 1 FROM public.fin_account_version v
        WHERE v.org_id = NEW.org_id AND v.id = NEW.account_version_id AND NOT v.is_tax_tracked_nu
    )) THEN
        RAISE EXCEPTION 'ERR_NU_NOT_TRACKED_ON_ACCOUNT' USING ERRCODE = '23514';
    END IF;

    -- Regular lines must post into an account version active at `entry.occurred_on` (OPUS-Z1-18);
    -- storno lines are permitted to reverse an archived historical version (ADR-020).
    IF NEW.storno_of_line_id IS NULL THEN
        IF v_entry.entry_kind = 'storno' THEN
            RAISE EXCEPTION 'I3_STORNO_LINE_MISSING_TARGET: line % in storno entry % must set storno_of_line_id',
                NEW.id, NEW.entry_id
                USING ERRCODE = '23514';
        END IF;

        IF v_entry.occurred_on < v_av.valid_from
           OR (v_av.valid_to IS NOT NULL AND v_entry.occurred_on >= v_av.valid_to) THEN
            RAISE EXCEPTION 'ERR_ACCOUNT_VERSION_OUT_OF_RANGE: occurred_on % outside [% , %) for account_version %',
                v_entry.occurred_on, v_av.valid_from, COALESCE(v_av.valid_to, 'infinity'), NEW.account_version_id
                USING ERRCODE = '23514';
        END IF;

        RETURN NEW;
    END IF;

    SELECT id, entry_id, book_code, side, account_version_id, currency,
           party_id, contract_id, direction_id, article_id, dimension_set_id,
           is_sensitive_entry, is_red_storno, storno_of_line_id, open_item_id, pbu18_origin, tax_diff_code,
           amount_minor, base_amount_minor, nu_amount_minor, qty_micro
    INTO v_orig
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND id = NEW.storno_of_line_id;

    IF NOT FOUND OR v_orig.is_red_storno OR v_orig.storno_of_line_id IS NOT NULL OR v_orig.entry_id = NEW.entry_id
       OR NOT EXISTS (SELECT 1 FROM public.fin_entry_seal WHERE org_id = NEW.org_id AND entry_id = v_orig.entry_id) THEN
        RAISE EXCEPTION 'I3_INVALID_STORNO_TARGET: line % cannot reference missing or red-storno line %',
            NEW.id, NEW.storno_of_line_id
            USING ERRCODE = '23514';
    END IF;

    IF v_entry.entry_kind = 'storno' AND v_orig.entry_id <> v_entry.reversal_of_id THEN
        RAISE EXCEPTION 'I3_STORNO_HEADER_LINE_MISMATCH: storno line % targets entry % <> header reversal_of_id %',
            NEW.id, v_orig.entry_id, v_entry.reversal_of_id
            USING ERRCODE = '23514';
    END IF;

    IF NEW.book_code <> v_orig.book_code THEN
        RAISE EXCEPTION 'I3_STORNO_BOOK_MISMATCH: storno line % book % <> original book %',
            NEW.id, NEW.book_code, v_orig.book_code
            USING ERRCODE = '23514';
    END IF;

    -- Analytic, currency & sensitivity identity (OPUS-Z1-05: blocks subkonto / direction / FLS laundering)
    IF NEW.currency <> v_orig.currency
       OR NEW.is_sensitive_entry <> v_orig.is_sensitive_entry
       OR NEW.party_id IS DISTINCT FROM v_orig.party_id
       OR NEW.contract_id IS DISTINCT FROM v_orig.contract_id
       OR NEW.direction_id IS DISTINCT FROM v_orig.direction_id
       OR NEW.article_id IS DISTINCT FROM v_orig.article_id
       OR NEW.open_item_id IS DISTINCT FROM v_orig.open_item_id
       OR NEW.pbu18_origin IS DISTINCT FROM v_orig.pbu18_origin
       OR NEW.tax_diff_code IS DISTINCT FROM v_orig.tax_diff_code
       OR NEW.dimension_set_id IS DISTINCT FROM v_orig.dimension_set_id THEN
        RAISE EXCEPTION 'I3_STORNO_ANALYTIC_MUTATION: storno line % must preserve currency, sensitivity and subkonto analytics of %',
            NEW.id, v_orig.id
            USING ERRCODE = '23514';
    END IF;

    IF NEW.is_red_storno THEN
        IF NEW.side <> v_orig.side OR NEW.account_version_id <> v_orig.account_version_id THEN
            RAISE EXCEPTION 'I3_RED_STORNO_SIDE_MUTATION: red storno % must preserve original side (%) and account (%)',
                NEW.id, v_orig.side, v_orig.account_version_id
                USING ERRCODE = '23514';
        END IF;
    ELSE
        -- Black `counter_entry` storno must post positive reversal on the opposite side of the SAME account (OPUS-Z1-06)
        IF v_entry.entry_kind <> 'storno'
           OR v_entry.storno_mode <> 'counter_entry'
           OR NEW.side = v_orig.side
           OR NEW.account_version_id <> v_orig.account_version_id THEN
            RAISE EXCEPTION 'I3_COUNTER_ENTRY_SIDE_VIOLATION: counter_entry storno % must use opposite side on original account %',
                NEW.id, v_orig.account_version_id
                USING ERRCODE = '23514';
        END IF;
    END IF;

    -- Row-locked O(1) ceiling increment (OPUS-Z1-07/17: zero hash-lock collisions, zero O(K) rescan)
    INSERT INTO public.fin_storno_ceiling (
        org_id, orig_line_id, book_code,
        cum_amount_minor, cum_base_minor, cum_nu_minor, cum_qty_micro, updated_at
    ) VALUES (
        NEW.org_id, v_orig.id, NEW.book_code,
        ABS(NEW.amount_minor), ABS(NEW.base_amount_minor), ABS(NEW.nu_amount_minor), ABS(NEW.qty_micro), NEW.created_at
    )
    ON CONFLICT (org_id, orig_line_id) DO UPDATE SET
        cum_amount_minor = public.fin_storno_ceiling.cum_amount_minor + EXCLUDED.cum_amount_minor,
        cum_base_minor   = public.fin_storno_ceiling.cum_base_minor   + EXCLUDED.cum_base_minor,
        cum_nu_minor     = public.fin_storno_ceiling.cum_nu_minor     + EXCLUDED.cum_nu_minor,
        cum_qty_micro    = public.fin_storno_ceiling.cum_qty_micro    + EXCLUDED.cum_qty_micro,
        updated_at       = EXCLUDED.updated_at
    RETURNING cum_amount_minor, cum_base_minor, cum_nu_minor, cum_qty_micro
    INTO v_cum_amt, v_cum_base, v_cum_nu, v_cum_qty;

    IF v_cum_base > ABS(v_orig.base_amount_minor)
       OR v_cum_amt > ABS(v_orig.amount_minor)
       OR v_cum_nu > ABS(v_orig.nu_amount_minor)
       OR v_cum_qty > ABS(v_orig.qty_micro)
    THEN
        RAISE EXCEPTION 'I3_STORNO_OVERFLOW: cumulative storno (base=%, amt=%, nu=%, qty=%) exceeds original line %',
            v_cum_base, v_cum_amt, v_cum_nu, v_cum_qty, v_orig.id
            USING ERRCODE = '23514';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() FROM PUBLIC;

-- Note trigger fires AFTER INSERT so `fin_storno_ceiling.orig_line_id` FK is satisfied even if
-- a batch references an earlier line; PostgreSQL still aborts the statement immediately on overflow.
CREATE TRIGGER trg_fin_journal_line_storno_i3
    AFTER INSERT ON public.fin_journal_line
    FOR EACH ROW
    EXECUTE FUNCTION axioma.fn_enforce_red_storno_ceiling_i3();

-- -----------------------------------------------------------------------------
-- 8. WORM Append-Only Guard (INV-FIN-01, 402-FZ Statutory Immutability)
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

CREATE TRIGGER trg_worm_fin_journal_corr_pair
    BEFORE UPDATE OR DELETE ON public.fin_journal_corr_pair
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_journal_corr_pair_trunc
    BEFORE TRUNCATE ON public.fin_journal_corr_pair
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_entry_seal
    BEFORE UPDATE OR DELETE ON public.fin_entry_seal
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_entry_seal_trunc
    BEFORE TRUNCATE ON public.fin_entry_seal
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_dimension_set
    BEFORE UPDATE OR DELETE ON public.fin_dimension_set
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_dimension_set_trunc
    BEFORE TRUNCATE ON public.fin_dimension_set
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_dimension_set_entry
    BEFORE UPDATE OR DELETE ON public.fin_dimension_set_entry
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_dimension_set_entry_trunc
    BEFORE TRUNCATE ON public.fin_dimension_set_entry
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_sys_audit_record
    BEFORE UPDATE OR DELETE ON public.sys_audit_record
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_sys_audit_record_trunc
    BEFORE TRUNCATE ON public.sys_audit_record
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

-- -----------------------------------------------------------------------------
-- 9. Install Paired RESTRICTIVE + PERMISSIVE FORCE RLS on All Tenant Tables
-- -----------------------------------------------------------------------------
CALL axioma.install_paired_force_rls('public', 'ref_direction',           'org_id', 'id',           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'ref_article',             'org_id', NULL,           'is_sensitive',       FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'party_party',             'org_id', NULL,           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'cat_contract',            'org_id', NULL,           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_period_lock',         'org_id', NULL,           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_tax_period_lock',         'org_id', NULL,           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_account',             'org_id', NULL,           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_account_version',     'org_id', NULL,           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_dimension_set',       'org_id', NULL,           NULL,                 TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_dimension_set_entry', 'org_id', NULL,           NULL,                 TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_journal_entry',       'org_id', NULL,           NULL,                 TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_entry_seal',          'org_id', NULL,           NULL,                 TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_journal_line',        'org_id', 'direction_id', 'is_sensitive_entry', TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_journal_corr_pair',   'org_id', NULL,           'is_sensitive_entry', TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_storno_ceiling',      'org_id', NULL,           NULL,                 FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'sys_audit_record',        'org_id', NULL,           NULL,                 TRUE,  FALSE, FALSE);

CALL axioma.install_paired_force_rls('public', 'fin_period_reopen_approval', 'org_id', NULL, NULL, TRUE, FALSE, FALSE);
REVOKE INSERT ON public.fin_period_reopen_approval FROM axioma_app;
GRANT INSERT ON public.fin_period_reopen_approval TO axioma_ledger_guard;
CALL axioma.install_paired_force_rls('public', 'fin_soft_post_admission', 'org_id', NULL, NULL, TRUE, FALSE, FALSE);
REVOKE INSERT ON public.fin_soft_post_admission FROM axioma_app;
GRANT INSERT ON public.fin_soft_post_admission TO axioma_ledger_guard;

-- P3.5 transition commands validate and consume approval evidence under the period lock.
REVOKE INSERT, UPDATE, DELETE, TRUNCATE ON public.fin_period_lock, public.fin_tax_period_lock FROM axioma_app;

-- Lock down direct client writes to `fin_storno_ceiling` (read-only to `axioma_app`, writable to `axioma_ledger_guard`)
REVOKE INSERT, UPDATE, DELETE ON TABLE public.fin_storno_ceiling FROM axioma_app;

COMMIT;
