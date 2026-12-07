-- =============================================================================
-- AiFina 2.0 — Reference Migration 0003 (`aifina-store-pg`, sqlx 0.9, PG 19.0)
-- Sentinel-Free Bitemporal GiST EXCLUDE Slices, N-ary Settlement Clearing
-- (`fin_settlement_batch` + `fin_settlement_leg` / `76.АВ`) & 6-Table 152-FZ
-- PII Vault with 402-FZ / NK RF Event-Driven Retention Hold & Completeness Guard
-- Normative Sources: ADR-013, ADR-017, ADR-021, ADR-036, ADR-072 (T11), DDL 02, specs/v2/01
-- =============================================================================

BEGIN;

SET LOCAL search_path = public, axioma, ext;

-- -----------------------------------------------------------------------------
-- 1. Sentinel-Free Bitemporal GiST EXCLUDE Constraints & Supersede-Only Guard
-- -----------------------------------------------------------------------------
-- Active slice (`superseded_by_id IS NULL`) guarantees non-overlapping half-open
-- intervals `[valid_from, valid_to)` via `btree_gist` (`SQLSTATE '23P01'`).
-- Passing `NULL` directly as the upper bound of `daterange`/`int8range` creates a
-- native PostgreSQL unbounded upper range `[valid_from,)` without any `'9999-12-31'`
-- or `INT64_MAX` off-by-one sentinel bug (OPUS-Z1-12).
--
-- Canonical TemporalRepository.supersede() transaction order (zero deadlock):
--   1) UPDATE <table> SET superseded_by_id = :v2_id, superseded_at = :now_ms
--      WHERE org_id = :org_id AND id = :v1_id AND superseded_by_id IS NULL;
--      (Deferred composite FK `(org_id, superseded_by_id)` waits until COMMIT;
--       V1 leaves the partial GiST index immediately.)
--   2) INSERT INTO <table> (id, org_id, ..., superseded_at, superseded_by_id)
--      VALUES (:v2_id, :org_id, ..., NULL, NULL);
--   3) COMMIT; (Deferred FK verifies (:org_id, :v2_id) exists.)

ALTER TABLE public.fin_account_version
    ADD CONSTRAINT excl_fin_account_version_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        account_id WITH =,
        daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL);

-- Bitemporal ISO-6523 Counterparty Identifier Register (INN/KPP/OGRN/EDO BoxId)
CREATE TABLE public.party_identifier_scheme (
    id                      TEXT COLLATE "C" PRIMARY KEY,
    scheme_key              TEXT COLLATE "C" NOT NULL UNIQUE, -- 'ru.inn' | 'ru.kpp' | 'ru.ogrn' | 'edo.participant_id' | '1c.guid'
    validation              TEXT COLLATE "C" NOT NULL,
    created_at              BIGINT           NOT NULL
);
ALTER TABLE public.party_identifier_scheme OWNER TO aifina_owner;
GRANT SELECT ON public.party_identifier_scheme TO axioma_app, axioma_ledger_guard;

CREATE TABLE public.party_identifier (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    scheme_id               TEXT COLLATE "C" NOT NULL REFERENCES public.party_identifier_scheme (id),
    value                   TEXT COLLATE "C" NOT NULL,
    source                  TEXT COLLATE "C" NOT NULL,
    valid_from              BIGINT           NOT NULL,
    valid_to                BIGINT,
    recorded_at             BIGINT           NOT NULL,
    superseded_at           BIGINT,
    superseded_by_id        TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)         REFERENCES public.party_party      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES public.party_identifier (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CONSTRAINT excl_party_identifier_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        party_id WITH =,
        scheme_id WITH =,
        int8range(valid_from, valid_to, '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL)
);

-- Bitemporal Fixed Asset Revision Register (FSBU 6/2020 calendar daterange slice)
CREATE TABLE public.fa_asset_revision (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    asset_id                TEXT COLLATE "C" NOT NULL CHECK (asset_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    gross_cost_bu_minor     BIGINT           NOT NULL CHECK (gross_cost_bu_minor >= 0),
    salvage_value_bu_minor  BIGINT           NOT NULL DEFAULT 0 CHECK (salvage_value_bu_minor >= 0 AND salvage_value_bu_minor <= gross_cost_bu_minor),
    useful_life_months_bu   INTEGER          NOT NULL CHECK (useful_life_months_bu > 0),
    depr_method_bu          TEXT COLLATE "C" NOT NULL CHECK (depr_method_bu IN ('LINEAR', 'DIMINISHING', 'UNITS_OF_PRODUCTION')),
    valid_from              TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(valid_from)),
    valid_to                TEXT COLLATE "C" CHECK (valid_to IS NULL OR axioma.is_valid_iso_date(valid_to)),
    recorded_at             BIGINT           NOT NULL,
    superseded_at           BIGINT,
    superseded_by_id        TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, superseded_by_id) REFERENCES public.fa_asset_revision (org_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CONSTRAINT excl_fa_asset_revision_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        asset_id WITH =,
        daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL)
);

-- Enforce TemporalRepository.supersede()-only updates (business columns are immutable)
CREATE OR REPLACE FUNCTION axioma.fn_enforce_temporal_supersede_only()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_old_stripped JSONB := (to_jsonb(OLD) - 'superseded_by_id') - 'superseded_at';
    v_new_stripped JSONB := (to_jsonb(NEW) - 'superseded_by_id') - 'superseded_at';
BEGIN
    IF OLD.superseded_by_id IS NOT NULL
       OR NEW.superseded_by_id IS NULL
       OR NEW.superseded_at IS NULL
       OR v_old_stripped <> v_new_stripped THEN
        RAISE EXCEPTION 'ERR_TEMPORAL_UPDATE_FORBIDDEN: only superseded_by_id + superseded_at (NULL -> value) may change on %.%',
            TG_TABLE_SCHEMA, TG_TABLE_NAME
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_temporal_supersede_only() OWNER TO aifina_owner;

CREATE TRIGGER trg_temporal_supersede_fin_account_version
    BEFORE UPDATE ON public.fin_account_version
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_enforce_temporal_supersede_only();

CREATE TRIGGER trg_temporal_supersede_party_identifier
    BEFORE UPDATE ON public.party_identifier
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_enforce_temporal_supersede_only();

CREATE TRIGGER trg_temporal_supersede_fa_asset_revision
    BEFORE UPDATE ON public.fa_asset_revision
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_enforce_temporal_supersede_only();

-- -----------------------------------------------------------------------------
-- 2. Open Items & N-ary Settlement Clearing Engine (`60/62/76` + `76.АВ/76.ВА`, ADR-021)
-- -----------------------------------------------------------------------------
CREATE TABLE public.fin_open_item (
    id                          TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    book_code                   TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT')),
    item_kind                   TEXT COLLATE "C" NOT NULL
        CHECK (item_kind IN (
            'AR_INVOICE', 'AR_ADVANCE', 'AP_BILL', 'AP_ADVANCE',
            'AR_CREDIT_MEMO', 'AP_DEBIT_MEMO', 'AR_OVERPAYMENT', 'AP_OVERPAYMENT'
        )),
    party_id                    TEXT COLLATE "C" NOT NULL,
    contract_id                 TEXT COLLATE "C" NOT NULL,
    agency_principal_party_id   TEXT COLLATE "C", -- Segregates agent 76.09 items from own 60/62 (OPUS-Z2-16)
    source_document_id          TEXT COLLATE "C" NOT NULL,
    source_entry_id             TEXT COLLATE "C" NOT NULL,
    economic_date               TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(economic_date)),
    currency                    TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    fx_settlement_mode          TEXT COLLATE "C" NOT NULL DEFAULT 'NONE'
        CHECK (fx_settlement_mode IN ('NONE', 'MONETARY_SPOT', 'ADVANCE_HISTORICAL_LOCKED', 'UE_CONTRACT_RATE')),
    orig_amount_minor           BIGINT           NOT NULL CHECK (orig_amount_minor > 0),
    open_amount_minor           BIGINT           NOT NULL
        CHECK (open_amount_minor >= 0 AND open_amount_minor <= orig_amount_minor),
    orig_bu_base_minor          BIGINT           NOT NULL CHECK (orig_bu_base_minor >= 0),
    open_bu_base_minor          BIGINT           NOT NULL
        CHECK (open_bu_base_minor >= 0 AND open_bu_base_minor <= orig_bu_base_minor),
    orig_nu_base_minor          BIGINT           NOT NULL CHECK (orig_nu_base_minor >= 0),
    open_nu_base_minor          BIGINT           NOT NULL
        CHECK (open_nu_base_minor >= 0 AND open_nu_base_minor <= orig_nu_base_minor),
    -- These two account codes instantiate the RU profile. Production resolves the
    -- advance-VAT role from the pinned CoA version for this organization and book.
    vat_rate_code               TEXT COLLATE "C",
    vat_subaccount_code         TEXT COLLATE "C"
        CHECK (vat_subaccount_code IS NULL OR vat_subaccount_code IN ('76.АВ', '76.ВА')),
    orig_vat_minor              BIGINT           NOT NULL DEFAULT 0 CHECK (orig_vat_minor >= 0),
    open_vat_minor              BIGINT           NOT NULL DEFAULT 0
        CHECK (open_vat_minor >= 0 AND open_vat_minor <= orig_vat_minor),
    advance_vat_invoice_id      TEXT COLLATE "C", -- Populates UPD 5.03 line 5b & Sales Book col 11a
    status                      TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (status IN ('OPEN', 'CLEARED', 'WRITTEN_OFF')),
    created_at                  BIGINT           NOT NULL,
    updated_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)                  REFERENCES public.party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)               REFERENCES public.cat_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, agency_principal_party_id) REFERENCES public.party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id)           REFERENCES public.fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    -- Account 76.АВ / 76.ВА binding & 4-component telescopic 0-kopeck drift invariant (OPUS-Z2-04):
    CHECK (
        (item_kind = 'AR_ADVANCE' AND (orig_vat_minor = 0 OR (vat_subaccount_code IS NOT NULL AND vat_subaccount_code = '76.АВ')))
        OR (item_kind = 'AP_ADVANCE' AND (orig_vat_minor = 0 OR (vat_subaccount_code IS NOT NULL AND vat_subaccount_code = '76.ВА')))
        OR (item_kind NOT IN ('AR_ADVANCE', 'AP_ADVANCE') AND vat_subaccount_code IS NULL AND orig_vat_minor = 0 AND open_vat_minor = 0)
    ),
    CHECK (
        (open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0 AND status <> 'OPEN')
        OR (open_amount_minor > 0 AND status = 'OPEN')
    )
);

CREATE INDEX fin_open_item_active_fifo_idx
    ON public.fin_open_item (org_id, book_code, party_id, contract_id, item_kind, economic_date, id)
    WHERE status = 'OPEN';

ALTER TABLE public.fin_journal_line
    ADD CONSTRAINT fk_fin_journal_line_open_item
    FOREIGN KEY (org_id, open_item_id)
    REFERENCES public.fin_open_item (org_id, id)
    ON DELETE RESTRICT;

-- N-ary Settlement Clearing Batch + Legs (`fin_settlement_batch` + `fin_settlement_leg`, OPUS-Z2-07):
-- Supports 1-to-N, N-to-1, N-to-M, Art. 410 GK RF tripartite netting, UKD credit memos,
-- write-offs, and explicit `UNALLOCATION` prior to stornoing an allocated advance/invoice.
CREATE TABLE public.fin_settlement_batch (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT')),
    batch_kind              TEXT COLLATE "C" NOT NULL DEFAULT 'CLEARING'
        CHECK (batch_kind IN ('CLEARING', 'TRIPARTITE_NETTING', 'UKD_ADJUSTMENT', 'UNALLOCATION', 'WRITE_OFF')),
    allocation_mode         TEXT COLLATE "C" NOT NULL
        CHECK (allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass', 'tripartite_410gk', 'unallocation_storno')),
    expected_legs           INTEGER NOT NULL CHECK (expected_legs BETWEEN 1 AND 1000),
    reversal_of_batch_id    TEXT COLLATE "C",
    clearing_entry_id       TEXT COLLATE "C" NOT NULL,
    vat_deduction_entry_id  TEXT COLLATE "C",
    fx_realized_entry_id    TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    CHECK ((batch_kind = 'UNALLOCATION') = (reversal_of_batch_id IS NOT NULL)),
    CHECK ((batch_kind = 'UNALLOCATION') = (allocation_mode = 'unallocation_storno')),
    CHECK (reversal_of_batch_id IS NULL OR reversal_of_batch_id <> id),
    UNIQUE (org_id, reversal_of_batch_id),
    FOREIGN KEY (org_id, reversal_of_batch_id)   REFERENCES public.fin_settlement_batch (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, clearing_entry_id)      REFERENCES public.fin_journal_entry    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, vat_deduction_entry_id) REFERENCES public.fin_journal_entry    (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, fx_realized_entry_id)   REFERENCES public.fin_journal_entry    (org_id, id) ON DELETE RESTRICT
);

CREATE TABLE public.fin_settlement_leg (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    batch_id                TEXT COLLATE "C" NOT NULL,
    leg_no                  INTEGER          NOT NULL CHECK (leg_no BETWEEN 1 AND 1000),
    open_item_id            TEXT COLLATE "C" NOT NULL,
    leg_role                TEXT COLLATE "C" NOT NULL
        CHECK (leg_role IN ('DEBIT_OBLIGATION', 'CREDIT_SETTLEMENT')),
    -- Signed relative deltas applied atomically to `fin_open_item.open_*` (negative clears, positive unallocates)
    delta_amount_minor      BIGINT           NOT NULL CHECK (delta_amount_minor <> 0),
    delta_bu_base_minor     BIGINT           NOT NULL,
    delta_nu_base_minor     BIGINT           NOT NULL,
    delta_vat_minor         BIGINT           NOT NULL DEFAULT 0,
    created_at              BIGINT           NOT NULL,
    CHECK (delta_amount_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_bu_base_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_nu_base_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK (delta_vat_minor BETWEEN -999999999999999 AND 999999999999999),
    CHECK ((delta_amount_minor > 0 AND delta_bu_base_minor >= 0 AND delta_nu_base_minor >= 0 AND delta_vat_minor >= 0)
        OR (delta_amount_minor < 0 AND delta_bu_base_minor <= 0 AND delta_nu_base_minor <= 0 AND delta_vat_minor <= 0)),
    UNIQUE (org_id, batch_id, leg_no),
    UNIQUE (org_id, batch_id, open_item_id),
    FOREIGN KEY (org_id, batch_id)     REFERENCES public.fin_settlement_batch (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, open_item_id) REFERENCES public.fin_open_item        (org_id, id) ON DELETE RESTRICT
);
ALTER TABLE public.fin_settlement_batch ADD CONSTRAINT fk_batch_requires_last_leg
    FOREIGN KEY (org_id, id, expected_legs) REFERENCES public.fin_settlement_leg (org_id, batch_id, leg_no)
    DEFERRABLE INITIALLY DEFERRED;


-- Compatibility read view `fin_settlement_allocation` over 2-leg batches
CREATE OR REPLACE VIEW public.fin_settlement_allocation
    WITH (security_invoker = true)
AS
SELECT
    b.id,
    b.org_id,
    b.book_code,
    inv.open_item_id            AS invoice_item_id,
    adv.open_item_id            AS advance_item_id,
    b.allocation_mode,
    ABS(inv.delta_amount_minor) AS allocated_amount_minor,
    ABS(inv.delta_bu_base_minor) AS allocated_bu_base_minor,
    ABS(adv.delta_vat_minor)    AS allocated_vat_minor,
    b.clearing_entry_id,
    b.vat_deduction_entry_id,
    b.fx_realized_entry_id,
    b.created_at
FROM public.fin_settlement_batch b
JOIN public.fin_settlement_leg inv
  ON inv.org_id = b.org_id AND inv.batch_id = b.id AND inv.leg_role = 'DEBIT_OBLIGATION'
JOIN public.fin_settlement_leg adv
  ON adv.org_id = b.org_id AND adv.batch_id = b.id AND adv.leg_role = 'CREDIT_SETTLEMENT'
WHERE b.expected_legs = 2;
ALTER VIEW public.fin_settlement_allocation OWNER TO aifina_owner;
GRANT SELECT ON public.fin_settlement_allocation TO axioma_app, axioma_ledger_guard;

-- Relative delta updater on `fin_open_item` (eliminates lost-update races, OPUS-Z1-09)
CREATE OR REPLACE FUNCTION axioma.fn_apply_settlement_leg_delta()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_batch_kind    TEXT;
    v_new_open_amt  BIGINT;
BEGIN
    SELECT batch_kind INTO v_batch_kind
    FROM public.fin_settlement_batch
    WHERE org_id = NEW.org_id AND id = NEW.batch_id;

    IF EXISTS (
        SELECT 1 FROM public.fin_settlement_batch b
        JOIN public.fin_open_item oi ON oi.org_id = b.org_id AND oi.id = NEW.open_item_id
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
          AND (NEW.leg_no > b.expected_legs OR oi.book_code <> b.book_code OR
            (b.batch_kind = 'UNALLOCATION' AND NOT EXISTS (
                SELECT 1 FROM public.fin_settlement_batch orig
                JOIN public.fin_settlement_leg l ON l.org_id = orig.org_id AND l.batch_id = orig.id
                WHERE orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
                  AND orig.batch_kind <> 'UNALLOCATION' AND orig.book_code = b.book_code
                  AND orig.expected_legs = b.expected_legs AND l.open_item_id = NEW.open_item_id
                  AND l.leg_role = NEW.leg_role
                  AND l.delta_amount_minor = -NEW.delta_amount_minor
                  AND l.delta_bu_base_minor = -NEW.delta_bu_base_minor
                  AND l.delta_nu_base_minor = -NEW.delta_nu_base_minor
                  AND l.delta_vat_minor = -NEW.delta_vat_minor
            )) )
    ) THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_LEG_MISMATCH' USING ERRCODE = '23514';
    END IF;

    IF v_batch_kind = 'UNALLOCATION' AND NEW.delta_amount_minor <= 0 THEN
        RAISE EXCEPTION 'ERR_UNALLOCATION_SIGN: UNALLOCATION leg % must have positive delta_amount_minor', NEW.id
            USING ERRCODE = '23514';
    ELSIF v_batch_kind <> 'UNALLOCATION' AND NEW.delta_amount_minor >= 0 THEN
        RAISE EXCEPTION 'ERR_CLEARING_SIGN: clearing leg % must have negative delta_amount_minor', NEW.id
            USING ERRCODE = '23514';
    END IF;

    UPDATE public.fin_open_item
    SET
        open_amount_minor  = open_amount_minor  + NEW.delta_amount_minor,
        open_bu_base_minor = open_bu_base_minor + NEW.delta_bu_base_minor,
        open_nu_base_minor = open_nu_base_minor + NEW.delta_nu_base_minor,
        open_vat_minor     = open_vat_minor     + NEW.delta_vat_minor,
        status = CASE
            WHEN open_amount_minor + NEW.delta_amount_minor = 0 THEN
                CASE WHEN v_batch_kind = 'WRITE_OFF' THEN 'WRITTEN_OFF' ELSE 'CLEARED' END
            ELSE 'OPEN'
        END,
        updated_at = NEW.created_at
    WHERE org_id = NEW.org_id AND id = NEW.open_item_id
    RETURNING open_amount_minor INTO v_new_open_amt;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_OPEN_ITEM_NOT_FOUND: open_item % not found in org %', NEW.open_item_id, NEW.org_id
            USING ERRCODE = '23503';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_apply_settlement_leg_delta() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_apply_settlement_leg_delta() FROM PUBLIC;

CREATE TRIGGER trg_fin_settlement_leg_apply_delta
    AFTER INSERT ON public.fin_settlement_leg
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_apply_settlement_leg_delta();

-- Deferred batch conservation & agency-principal isolation guard (OPUS-Z2-07, OPUS-Z2-16)
CREATE OR REPLACE FUNCTION axioma.fn_verify_settlement_batch_conservation()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_leg_count         BIGINT;
    v_ccy_count         BIGINT;
    v_agency_mismatch   BIGINT;
    v_dr_amt            NUMERIC;
    v_cr_amt            NUMERIC;
BEGIN
    SELECT
        COUNT(*),
        COUNT(DISTINCT oi.currency),
        COUNT(DISTINCT COALESCE(oi.agency_principal_party_id, '__OWN__')),
        COALESCE(SUM(ABS(l.delta_amount_minor)) FILTER (WHERE l.leg_role = 'DEBIT_OBLIGATION'),  0),
        COALESCE(SUM(ABS(l.delta_amount_minor)) FILTER (WHERE l.leg_role = 'CREDIT_SETTLEMENT'), 0)
    INTO v_leg_count, v_ccy_count, v_agency_mismatch, v_dr_amt, v_cr_amt
    FROM public.fin_settlement_leg l
    JOIN public.fin_open_item oi
      ON oi.org_id = l.org_id AND oi.id = l.open_item_id
    WHERE l.org_id = NEW.org_id AND l.batch_id = NEW.id;

    IF v_leg_count <> NEW.expected_legs OR (NEW.batch_kind = 'WRITE_OFF' AND v_leg_count < 1)
       OR (NEW.batch_kind <> 'WRITE_OFF' AND v_leg_count < 2) THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_MIN_LEGS: batch % (%) has % legs', NEW.id, NEW.batch_kind, v_leg_count
            USING ERRCODE = '23514';
    END IF;

    IF v_agency_mismatch > 1 THEN
        RAISE EXCEPTION 'ERR_AGENCY_OWN_NETTING_FORBIDDEN: batch % mixes agent principal and own open items', NEW.id
            USING ERRCODE = '23514';
    END IF;

    IF v_ccy_count > 1 AND NEW.fx_realized_entry_id IS NULL THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_FX_BASIS_REQUIRED' USING ERRCODE = '23514';
    END IF;

    IF NEW.batch_kind <> 'WRITE_OFF' AND v_ccy_count = 1 AND v_dr_amt <> v_cr_amt THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_IMBALANCE: batch % debit legs % <> credit legs %', NEW.id, v_dr_amt, v_cr_amt
            USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_verify_settlement_batch_conservation() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_verify_settlement_batch_conservation() FROM PUBLIC;

CREATE CONSTRAINT TRIGGER trg_fin_settlement_batch_conservation
    AFTER INSERT ON public.fin_settlement_batch
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_verify_settlement_batch_conservation();

-- Require explicit `UNALLOCATION` before stornoing a source entry with allocated open items (OPUS-Z2-07)
CREATE OR REPLACE FUNCTION axioma.fn_guard_storno_allocated_open_item()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_orig_entry_id TEXT;
BEGIN
    IF NEW.storno_of_line_id IS NULL THEN
        RETURN NEW;
    END IF;

    SELECT entry_id INTO v_orig_entry_id
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND id = NEW.storno_of_line_id;

    IF EXISTS (
        SELECT 1 FROM public.fin_open_item oi
        WHERE oi.org_id = NEW.org_id
          AND oi.source_entry_id = v_orig_entry_id
          AND oi.open_amount_minor < oi.orig_amount_minor
    ) THEN
        RAISE EXCEPTION 'ERR_STORNO_REQUIRES_UNALLOCATION: source entry % has allocated fin_open_item; post UNALLOCATION batch first',
            v_orig_entry_id
            USING ERRCODE = '55000';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_storno_allocated_open_item() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_storno_allocated_open_item() FROM PUBLIC;

CREATE TRIGGER trg_fin_line_02_storno_unalloc_guard
    BEFORE INSERT ON public.fin_journal_line
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_storno_allocated_open_item();

CREATE TRIGGER trg_worm_fin_settlement_batch
    BEFORE UPDATE OR DELETE ON public.fin_settlement_batch
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_settlement_batch_trunc
    BEFORE TRUNCATE ON public.fin_settlement_batch
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_settlement_leg
    BEFORE UPDATE OR DELETE ON public.fin_settlement_leg
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_settlement_leg_trunc
    BEFORE TRUNCATE ON public.fin_settlement_leg
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

-- -----------------------------------------------------------------------------
-- 3. 6-Table 152-FZ PII Vault & Event-Driven 402-FZ / NK RF Hold Shield (ADR-013)
-- -----------------------------------------------------------------------------

-- Table 1/6: `pii_vault_subject` (Subject Lifecycle & Statutory Retention Machine)
CREATE TABLE public.pii_vault_subject (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C",
    subject_category        TEXT COLLATE "C" NOT NULL
        CHECK (subject_category IN (
            'EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROPRIETOR', 'B2C_CLIENT', 'CANDIDATE', 'MCHD_SIGNER'
        )),
    vault_status            TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (vault_status IN ('ACTIVE', 'RESTRICTED_LEGAL_HOLD', 'CRYPTO_SHREDDED')),
    max_retention_basis     TEXT COLLATE "C" NOT NULL
        CHECK (max_retention_basis IN (
            'CANDIDATE_30D', 'PDN_CONSENT_3Y', 'FZ402_NK_5Y', 'PRI236_INS_6Y',
            'NK_LOSS_15Y', 'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'FZ125_HR_50Y', 'FZ125_HR_75Y'
        )),
    -- Nullable while an open-ended statutory event hold (Art. 283 loss / active FA / Art. 89 audit) is active
    effective_retain_until  TEXT COLLATE "C" CHECK (effective_retain_until IS NULL OR axioma.is_valid_iso_date(effective_retain_until)),
    active_fz402_hold       BOOLEAN          NOT NULL DEFAULT FALSE,
    litigation_hold         BOOLEAN          NOT NULL DEFAULT FALSE,
    consent_revoked_at      BIGINT,
    shredded_at             BIGINT,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (effective_retain_until IS NOT NULL OR active_fz402_hold OR litigation_hold),
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL AND effective_retain_until IS NOT NULL
            AND NOT active_fz402_hold AND NOT litigation_hold)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
);

-- Table 2/6: `pii_vault_retention_hold` (Event-Driven Statutory Holds: Art. 283, FA exit, Art. 89/93, OPUS-Z7-11)
CREATE TABLE public.pii_vault_retention_hold (
    id                          TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id                  TEXT COLLATE "C" NOT NULL,
    hold_basis                  TEXT COLLATE "C" NOT NULL
        CHECK (hold_basis IN (
            'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'LITIGATION_HOLD'
        )),
    hold_ref_id                 TEXT COLLATE "C" NOT NULL,
    retain_years_after_release  INTEGER          NOT NULL DEFAULT 5 CHECK (retain_years_after_release BETWEEN 0 AND 75),
    opened_at                   BIGINT           NOT NULL,
    released_at                 BIGINT,
    UNIQUE (org_id, subject_id, hold_basis, hold_ref_id),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

-- Table 3/6: `pii_vault_key` (Per-Subject Envelope XChaCha20-Poly1305 256-bit DEKs)
CREATE TABLE public.pii_vault_key (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_slot                TEXT COLLATE "C" NOT NULL
        CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    kek_version             INTEGER          NOT NULL CHECK (kek_version >= 1),
    wrapped_dek_blob        BYTEA,
    dek_sha256_hex          TEXT COLLATE "C" NOT NULL CHECK (dek_sha256_hex ~ '^[0-9a-f]{64}$'),
    key_state               TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (key_state IN ('ACTIVE', 'DESTROYED')),
    created_at              BIGINT           NOT NULL,
    destroyed_at            BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, subject_id, key_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (key_state = 'ACTIVE'    AND wrapped_dek_blob IS NOT NULL AND destroyed_at IS NULL)
        OR (key_state = 'DESTROYED' AND wrapped_dek_blob IS NULL  AND destroyed_at IS NOT NULL)
    )
);

-- Table 4/6: `pii_vault_cipher` (XChaCha20-Poly1305 AEAD Payloads, 0 Raw PII in GL)
CREATE TABLE public.pii_vault_cipher (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_id                  TEXT COLLATE "C" NOT NULL,
    cipher_slot             TEXT COLLATE "C" NOT NULL
        CHECK (cipher_slot IN ('CORE_PII', 'OPERATIONAL_PII')),
    cipher_alg              TEXT COLLATE "C" NOT NULL DEFAULT 'XChaCha20-Poly1305',
    nonce_24b               BYTEA            CHECK (nonce_24b IS NULL OR octet_length(nonce_24b) = 24),
    aad_context             TEXT COLLATE "C" NOT NULL,
    ciphertext_blob         BYTEA,
    updated_at              BIGINT           NOT NULL,
    UNIQUE (org_id, subject_id, cipher_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, key_id)     REFERENCES public.pii_vault_key     (org_id, id) ON DELETE RESTRICT,
    CHECK ((nonce_24b IS NULL) = (ciphertext_blob IS NULL))
);

-- Table 5/6: `pii_vault_blind_index` (HMAC-SHA256 Exact Lookup; Purged on Shredding)
CREATE TABLE public.pii_vault_blind_index (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    field_kind              TEXT COLLATE "C" NOT NULL
        CHECK (field_kind IN ('INN_FL_12', 'SNILS_11', 'PHONE_E164', 'EMAIL_NORM', 'PASSPORT_HASH')),
    bik_version             INTEGER          NOT NULL CHECK (bik_version >= 1),
    hmac_sha256_hex         TEXT COLLATE "C" NOT NULL CHECK (hmac_sha256_hex ~ '^[0-9a-f]{64}$'),
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, field_kind, hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE CASCADE
);

-- Table 6/6: `pii_vault_destruction_act` (WORM RKN Order No. 179 Act, >= 3y Retention)
CREATE TABLE public.pii_vault_destruction_act (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    act_number              TEXT COLLATE "C" NOT NULL,
    subject_id              TEXT COLLATE "C" NOT NULL,
    destroyed_slot          TEXT COLLATE "C" NOT NULL
        CHECK (destroyed_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    destroyed_key_sha256    TEXT COLLATE "C" NOT NULL CHECK (destroyed_key_sha256 ~ '^[0-9a-f]{64}$'),
    destruction_reason_code TEXT COLLATE "C" NOT NULL
        CHECK (destruction_reason_code IN ('CONSENT_REVOKED_21_5', 'PURPOSE_ACHIEVED_21_4', 'RETENTION_EXPIRED')),
    ispdn_identifier        TEXT             NOT NULL DEFAULT 'AiFina-ISPDn-v2',
    destruction_method      TEXT             NOT NULL DEFAULT 'Cryptographic key destruction (XChaCha20-Poly1305 DEK zeroization) + blind index purge',
    executed_by_actor_id    TEXT COLLATE "C" NOT NULL,
    ukep_signature_id       TEXT COLLATE "C",
    vaulter_pdfa_node_ref   TEXT COLLATE "C",
    retain_act_until        TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(retain_act_until)),
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, act_number),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

-- Alias view `pii_destruction_act` for DDL 02 §1.2 compatibility
CREATE OR REPLACE VIEW public.pii_destruction_act
    WITH (security_invoker = true)
    AS SELECT * FROM public.pii_vault_destruction_act;
ALTER VIEW public.pii_destruction_act OWNER TO aifina_owner;
GRANT SELECT, INSERT ON public.pii_destruction_act TO axioma_app;

CREATE TRIGGER trg_worm_pii_vault_destruction_act
    BEFORE UPDATE OR DELETE ON public.pii_vault_destruction_act
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_pii_vault_destruction_act_trunc
    BEFORE TRUNCATE ON public.pii_vault_destruction_act
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

-- -----------------------------------------------------------------------------
-- 4. Statutory 402-FZ / 125-FZ Legal Hold + Completeness Shield (`axioma_ledger_guard`)
-- -----------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_subj      RECORD;
    v_today_iso TEXT := to_char((now() AT TIME ZONE 'UTC')::date, 'YYYY-MM-DD');
    v_open_hold BOOLEAN;
BEGIN
    IF TG_TABLE_NAME = 'pii_vault_subject' THEN
        IF OLD.vault_status = 'CRYPTO_SHREDDED' THEN
            RAISE EXCEPTION 'ERR_PII_ALREADY_SHREDDED: subject % is terminal CRYPTO_SHREDDED', OLD.id
                USING ERRCODE = '55000';
        END IF;

        -- Monotonic retention floor: cannot shorten an already established statutory retention date (OPUS-Z1-16)
        IF OLD.effective_retain_until IS NOT NULL
           AND NEW.effective_retain_until IS NOT NULL
           AND NEW.effective_retain_until < OLD.effective_retain_until THEN
            RAISE EXCEPTION 'ERR_RETENTION_ROLLBACK_FORBIDDEN: cannot shorten effective_retain_until (% -> %) for subject %',
                OLD.effective_retain_until, NEW.effective_retain_until, OLD.id
                USING ERRCODE = '55000';
        END IF;

        SELECT EXISTS (
            SELECT 1 FROM public.pii_vault_retention_hold h
            WHERE h.org_id = OLD.org_id AND h.subject_id = OLD.id AND h.released_at IS NULL
        ) INTO v_open_hold;

        IF v_open_hold AND NOT NEW.active_fz402_hold AND NOT NEW.litigation_hold THEN
            RAISE EXCEPTION 'ERR_OPEN_RETENTION_HOLD_ACTIVE: cannot clear hold flags while open pii_vault_retention_hold exists for %',
                OLD.id
                USING ERRCODE = '55000';
        END IF;

        IF NEW.vault_status = 'CRYPTO_SHREDDED' THEN
            IF NEW.active_fz402_hold OR OLD.active_fz402_hold OR v_open_hold THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % has active 402-FZ / NK RF retention hold', OLD.id
                    USING ERRCODE = '55000';
            END IF;
            IF OLD.litigation_hold OR NEW.litigation_hold THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % is under litigation hold', OLD.id
                    USING ERRCODE = '55000';
            END IF;
            IF OLD.effective_retain_until IS NULL OR v_today_iso <= OLD.effective_retain_until THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % statutory retention runs until %',
                    OLD.id, COALESCE(OLD.effective_retain_until, 'OPEN_EVENT_HOLD')
                    USING ERRCODE = '55000';
            END IF;

            -- Cryptographic shredding completeness verification (OPUS-Z1-16):
            -- All DEKs must be DESTROYED, ciphertexts zeroed, blind indexes purged, and RKN Order 179 act recorded.
            IF EXISTS (
                SELECT 1 FROM public.pii_vault_key k
                WHERE k.org_id = OLD.org_id AND k.subject_id = OLD.id AND k.key_state <> 'DESTROYED'
            ) OR EXISTS (
                SELECT 1 FROM public.pii_vault_cipher c
                WHERE c.org_id = OLD.org_id AND c.subject_id = OLD.id
                  AND (c.ciphertext_blob IS NOT NULL OR c.nonce_24b IS NOT NULL)
            ) OR EXISTS (
                SELECT 1 FROM public.pii_vault_blind_index b
                WHERE b.org_id = OLD.org_id AND b.subject_id = OLD.id
            ) OR NOT EXISTS (
                SELECT 1 FROM public.pii_vault_destruction_act a
                WHERE a.org_id = OLD.org_id AND a.subject_id = OLD.id AND a.destroyed_slot = 'ALL_SUBJECT_KEYS'
            ) THEN
                RAISE EXCEPTION 'ERR_SHREDDING_INCOMPLETE: subject % requires all DEKs DESTROYED, ciphertexts NULL, blind indexes purged, and ALL_SUBJECT_KEYS act recorded',
                    OLD.id
                    USING ERRCODE = '55000';
            END IF;
        END IF;
        RETURN NEW;
    END IF;

    IF TG_TABLE_NAME = 'pii_vault_key' THEN
        IF OLD.key_state = 'DESTROYED' THEN
            RAISE EXCEPTION 'ERR_PII_DEK_TERMINAL_DESTROYED: destroyed key % cannot be modified or reactivated', OLD.id
                USING ERRCODE = '55000';
        END IF;

        IF OLD.key_state = 'ACTIVE' AND NEW.key_state = 'DESTROYED' THEN
            IF OLD.key_slot = 'CORE_STATUTORY_DEK' THEN
                SELECT vault_status, active_fz402_hold, litigation_hold, effective_retain_until
                INTO v_subj
                FROM public.pii_vault_subject
                WHERE org_id = OLD.org_id AND id = OLD.subject_id;

                SELECT EXISTS (
                    SELECT 1 FROM public.pii_vault_retention_hold h
                    WHERE h.org_id = OLD.org_id AND h.subject_id = OLD.subject_id AND h.released_at IS NULL
                ) INTO v_open_hold;

                IF v_subj.vault_status = 'RESTRICTED_LEGAL_HOLD'
                   OR v_subj.active_fz402_hold
                   OR v_subj.litigation_hold
                   OR v_open_hold
                   OR v_subj.effective_retain_until IS NULL
                   OR v_today_iso <= v_subj.effective_retain_until THEN
                    RAISE EXCEPTION 'ERR_PII_CORE_DEK_PROTECTED_402FZ: cannot destroy CORE_STATUTORY_DEK for subject % under RESTRICTED_LEGAL_HOLD (until %)',
                        OLD.subject_id, COALESCE(v_subj.effective_retain_until, 'OPEN_EVENT_HOLD')
                        USING ERRCODE = '55000';
                END IF;
            END IF;

            -- Zeroize any AEAD ciphertexts encrypted under the destroyed DEK
            UPDATE public.pii_vault_cipher
            SET ciphertext_blob = NULL, nonce_24b = NULL, updated_at = NEW.destroyed_at
            WHERE org_id = OLD.org_id AND key_id = OLD.id;
        END IF;
        RETURN NEW;
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold() FROM PUBLIC;

CREATE TRIGGER trg_pii_subject_legal_hold_guard
    BEFORE UPDATE ON public.pii_vault_subject
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold();

CREATE TRIGGER trg_pii_key_legal_hold_guard
    BEFORE UPDATE ON public.pii_vault_key
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold();

-- -----------------------------------------------------------------------------
-- 5. Install Paired RESTRICTIVE + PERMISSIVE FORCE RLS on All Tenant Tables
-- -----------------------------------------------------------------------------
CALL axioma.install_paired_force_rls('public', 'party_identifier',          'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fa_asset_revision',         'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_open_item',             'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_settlement_batch',      'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_settlement_leg',        'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_subject',         'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_retention_hold',  'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_key',             'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_cipher',          'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_blind_index',     'org_id', NULL, NULL, FALSE, TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_destruction_act', 'org_id', NULL, NULL, TRUE,  FALSE, FALSE);

-- Lock down direct client updates to `fin_open_item` balance columns (deltas flow strictly via `fin_settlement_leg`)
REVOKE UPDATE, DELETE ON TABLE public.fin_open_item FROM axioma_app;
GRANT UPDATE (advance_vat_invoice_id, updated_at) ON TABLE public.fin_open_item TO axioma_app;

COMMIT;
