-- =============================================================================
-- AiFina 2.0 — Reference Migration 0003 (PostgreSQL 19.0)
-- Bitemporal GiST EXCLUDE Slices, Advance Settlement Clearing (fin_open_item /
-- 76.АВ) & 5-Table 152-FZ PII Vault with 402-FZ RESTRICTED_LEGAL_HOLD Guard
-- Normative Sources: ADR-013, ADR-017, ADR-021, ADR-036, ADR-072 (T11), DDL 02
-- =============================================================================

BEGIN;

SET LOCAL search_path = public, axioma, ext;

-- -----------------------------------------------------------------------------
-- 1. Bitemporal GiST EXCLUDE Constraints & Supersede-Only Guard (ADR-017, T11)
-- -----------------------------------------------------------------------------
-- Active slice (`superseded_by_id IS NULL`) guarantees non-overlapping half-open
-- intervals `[valid_from, valid_to)` via PG 19 `btree_gist` (`SQLSTATE '23P01'`).

-- Canonical TemporalRepository.supersede() transaction order (zero deadlock):
--   1) UPDATE <table> SET superseded_by_id = :v2_id WHERE id = :v1_id AND superseded_by_id IS NULL;
--      (Deferred FK on superseded_by_id waits until COMMIT; V1 leaves partial GiST index immediately.)
--   2) INSERT INTO <table> (id, ..., superseded_by_id) VALUES (:v2_id, ..., NULL);
--   3) COMMIT; (Deferred FK verifies :v2_id exists.)

ALTER TABLE public.fin_account_version
    ADD CONSTRAINT excl_fin_account_version_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        account_id WITH =,
        daterange(valid_from::date, COALESCE(valid_to::date, 'infinity'::date), '[)') WITH &&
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
GRANT SELECT ON public.party_identifier_scheme TO axioma_app;

CREATE TABLE public.party_identifier (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    party_id                TEXT COLLATE "C" NOT NULL,
    scheme_id               TEXT COLLATE "C" NOT NULL REFERENCES public.party_identifier_scheme (id),
    value                   TEXT COLLATE "C" NOT NULL,
    source                  TEXT COLLATE "C" NOT NULL,
    valid_from              BIGINT           NOT NULL,
    valid_to                BIGINT,
    recorded_at             BIGINT           NOT NULL,
    superseded_by_id        TEXT COLLATE "C" REFERENCES public.party_identifier (id) DEFERRABLE INITIALLY DEFERRED,
    created_at              BIGINT           NOT NULL,
    FOREIGN KEY (org_id, party_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CONSTRAINT excl_party_identifier_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        party_id WITH =,
        scheme_id WITH =,
        int8range(valid_from, COALESCE(valid_to, 9223372036854775807), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL)
);

-- Bitemporal Fixed Asset Revision Register (FSBU 6/2020 calendar daterange slice)
CREATE TABLE public.fa_asset_revision (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    asset_id                TEXT COLLATE "C" NOT NULL CHECK (asset_id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    gross_cost_bu_minor     BIGINT           NOT NULL CHECK (gross_cost_bu_minor >= 0),
    salvage_value_bu_minor  BIGINT           NOT NULL DEFAULT 0 CHECK (salvage_value_bu_minor >= 0 AND salvage_value_bu_minor <= gross_cost_bu_minor),
    useful_life_months_bu   INTEGER          NOT NULL CHECK (useful_life_months_bu > 0),
    depr_method_bu          TEXT COLLATE "C" NOT NULL CHECK (depr_method_bu IN ('LINEAR', 'DIMINISHING', 'UNITS_OF_PRODUCTION')),
    valid_from              TEXT COLLATE "C" NOT NULL CHECK (length(valid_from) = 10),
    valid_to                TEXT COLLATE "C" CHECK (valid_to IS NULL OR length(valid_to) = 10),
    recorded_at             BIGINT           NOT NULL,
    superseded_by_id        TEXT COLLATE "C" REFERENCES public.fa_asset_revision (id) DEFERRABLE INITIALLY DEFERRED,
    created_at              BIGINT           NOT NULL,
    CHECK (valid_to IS NULL OR valid_to > valid_from),
    CONSTRAINT excl_fa_asset_revision_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        asset_id WITH =,
        daterange(valid_from::date, COALESCE(valid_to::date, 'infinity'::date), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL)
);

-- Enforce TemporalRepository.supersede()-only updates (business columns are immutable)
CREATE OR REPLACE FUNCTION axioma.fn_enforce_temporal_supersede_only()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_old_stripped JSONB := to_jsonb(OLD) - 'superseded_by_id';
    v_new_stripped JSONB := to_jsonb(NEW) - 'superseded_by_id';
BEGIN
    IF OLD.superseded_by_id IS NOT NULL OR NEW.superseded_by_id IS NULL OR v_old_stripped <> v_new_stripped THEN
        RAISE EXCEPTION 'ERR_TEMPORAL_UPDATE_FORBIDDEN: only superseded_by_id (NULL -> ULID) may change on %.%',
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
-- 2. Open Items & Settlement Allocation Engine (`60/62` + `76.АВ/76.ВА`, ADR-021)
-- -----------------------------------------------------------------------------
CREATE TABLE public.fin_open_item (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
        CHECK (book_code IN ('RSBU', 'MGMT')),
    item_kind               TEXT COLLATE "C" NOT NULL
        CHECK (item_kind IN ('AR_INVOICE', 'AR_ADVANCE', 'AP_BILL', 'AP_ADVANCE')),
    party_id                TEXT COLLATE "C" NOT NULL,
    contract_id             TEXT COLLATE "C" NOT NULL,
    source_document_id      TEXT COLLATE "C" NOT NULL,
    source_entry_id         TEXT COLLATE "C" NOT NULL,
    economic_date           TEXT COLLATE "C" NOT NULL CHECK (length(economic_date) = 10),
    currency                TEXT COLLATE "C" NOT NULL REFERENCES public.ref_currency (code),
    orig_amount_minor       BIGINT           NOT NULL CHECK (orig_amount_minor > 0),
    open_amount_minor       BIGINT           NOT NULL
        CHECK (open_amount_minor >= 0 AND open_amount_minor <= orig_amount_minor),
    open_bu_base_minor      BIGINT           NOT NULL CHECK (open_bu_base_minor >= 0),
    open_nu_base_minor      BIGINT           NOT NULL CHECK (open_nu_base_minor >= 0),
    vat_subaccount_code     TEXT COLLATE "C"
        CHECK (vat_subaccount_code IS NULL OR vat_subaccount_code IN ('76.АВ', '76.ВА')),
    orig_vat_minor          BIGINT           NOT NULL DEFAULT 0 CHECK (orig_vat_minor >= 0),
    open_vat_minor          BIGINT           NOT NULL DEFAULT 0
        CHECK (open_vat_minor >= 0 AND open_vat_minor <= orig_vat_minor),
    advance_vat_invoice_id  TEXT COLLATE "C", -- Populates UPD 5.03 line 5b & Sales Book col 11a
    status                  TEXT COLLATE "C" NOT NULL DEFAULT 'OPEN'
        CHECK (status IN ('OPEN', 'CLEARED', 'WRITTEN_OFF')),
    created_at              BIGINT           NOT NULL,
    updated_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id)        REFERENCES public.party_party       (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, contract_id)     REFERENCES public.cat_contract      (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, source_entry_id) REFERENCES public.fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    -- Account 76.АВ / 76.ВА binding & telescopic 0-kopeck drift invariant:
    CHECK (
        (item_kind = 'AR_ADVANCE' AND (orig_vat_minor = 0 OR vat_subaccount_code = '76.АВ'))
        OR (item_kind = 'AP_ADVANCE' AND (orig_vat_minor = 0 OR vat_subaccount_code = '76.ВА'))
        OR (item_kind IN ('AR_INVOICE', 'AP_BILL') AND vat_subaccount_code IS NULL AND open_vat_minor = 0)
    ),
    CHECK (
        (open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND status <> 'OPEN')
        OR (open_amount_minor > 0 AND status = 'OPEN')
    )
);

CREATE INDEX fin_open_item_active_fifo_idx
    ON public.fin_open_item (org_id, book_code, party_id, contract_id, item_kind, economic_date, id)
    WHERE status = 'OPEN';

CREATE TABLE public.fin_settlement_allocation (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    book_code               TEXT COLLATE "C" NOT NULL CHECK (book_code IN ('RSBU', 'MGMT')),
    invoice_item_id         TEXT COLLATE "C" NOT NULL,
    advance_item_id         TEXT COLLATE "C" NOT NULL,
    allocation_mode         TEXT COLLATE "C" NOT NULL
        CHECK (allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass')),
    allocated_amount_minor  BIGINT           NOT NULL CHECK (allocated_amount_minor > 0),
    allocated_bu_base_minor BIGINT           NOT NULL CHECK (allocated_bu_base_minor >= 0),
    allocated_vat_minor     BIGINT           NOT NULL DEFAULT 0 CHECK (allocated_vat_minor >= 0),
    clearing_entry_id       TEXT COLLATE "C" NOT NULL,
    vat_deduction_entry_id  TEXT COLLATE "C",
    fx_realized_entry_id    TEXT COLLATE "C",
    created_at              BIGINT           NOT NULL,
    CHECK (invoice_item_id <> advance_item_id),
    FOREIGN KEY (org_id, invoice_item_id)        REFERENCES public.fin_open_item     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, advance_item_id)        REFERENCES public.fin_open_item     (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, clearing_entry_id)      REFERENCES public.fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, vat_deduction_entry_id) REFERENCES public.fin_journal_entry (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, fx_realized_entry_id)   REFERENCES public.fin_journal_entry (org_id, id) ON DELETE RESTRICT
);

CREATE TRIGGER trg_worm_fin_settlement_allocation
    BEFORE UPDATE OR DELETE ON public.fin_settlement_allocation
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

-- -----------------------------------------------------------------------------
-- 3. 5-Table 152-FZ PII Vault & 402-FZ `RESTRICTED_LEGAL_HOLD` Guard (ADR-013)
-- -----------------------------------------------------------------------------

-- Table 1/5: `pii_vault_subject` (Subject Lifecycle & Statutory Retention Machine)
CREATE TABLE public.pii_vault_subject (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
            'NK_LOSS_15Y', 'FZ125_HR_50Y', 'FZ125_HR_75Y'
        )),
    effective_retain_until  TEXT COLLATE "C" NOT NULL CHECK (length(effective_retain_until) = 10), -- YYYY-MM-DD
    active_fz402_hold       BOOLEAN          NOT NULL DEFAULT FALSE,
    litigation_hold         BOOLEAN          NOT NULL DEFAULT FALSE,
    consent_revoked_at      BIGINT,
    shredded_at             BIGINT,
    created_at              BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL AND NOT active_fz402_hold AND NOT litigation_hold)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
);

-- Table 2/5: `pii_vault_key` (Per-Subject Envelope XChaCha20-Poly1305 256-bit DEKs)
CREATE TABLE public.pii_vault_key (
    id                      TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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

-- Table 3/5: `pii_vault_cipher` (XChaCha20-Poly1305 AEAD Payloads, 0 Raw PII in GL)
CREATE TABLE public.pii_vault_cipher (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
    FOREIGN KEY (org_id, key_id)     REFERENCES public.pii_vault_key     (org_id, id) ON DELETE RESTRICT
);

-- Table 4/5: `pii_vault_blind_index` (HMAC-SHA256 Exact Lookup; Purged on Shredding)
CREATE TABLE public.pii_vault_blind_index (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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

-- Table 5/5: `pii_vault_destruction_act` (WORM RKN Order No. 179 Act, >= 3y Retention)
CREATE TABLE public.pii_vault_destruction_act (
    id                      TEXT COLLATE "C" PRIMARY KEY CHECK (id ~ '^[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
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
    retain_act_until        TEXT COLLATE "C" NOT NULL CHECK (length(retain_act_until) = 10),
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

-- -----------------------------------------------------------------------------
-- 4. Statutory 402-FZ / 125-FZ Legal Hold Shield Against Premature PII Shredding
-- -----------------------------------------------------------------------------
-- When a subject revokes 152-FZ consent while bound by active 402-FZ / NK RF /
-- 125-FZ statutory retention (`RESTRICTED_LEGAL_HOLD`, `active_fz402_hold = TRUE`,
-- `litigation_hold = TRUE`, or `current_date <= effective_retain_until`),
-- `OPT_OPERATIONAL_DEK` (marketing/contact extras) MAY be shredded immediately,
-- but `CORE_STATUTORY_DEK` and full `CRYPTO_SHREDDED` transition are BLOCKED!

CREATE OR REPLACE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
    v_subj      RECORD;
    v_today_iso TEXT := to_char((now() AT TIME ZONE 'UTC')::date, 'YYYY-MM-DD');
BEGIN
    IF TG_TABLE_NAME = 'pii_vault_subject' THEN
        IF OLD.vault_status = 'CRYPTO_SHREDDED' THEN
            RAISE EXCEPTION 'ERR_PII_ALREADY_SHREDDED: subject % is terminal CRYPTO_SHREDDED', OLD.id
                USING ERRCODE = '55000';
        END IF;

        IF NEW.vault_status = 'CRYPTO_SHREDDED' THEN
            IF NEW.active_fz402_hold OR OLD.active_fz402_hold THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % has active 402-FZ retention hold', OLD.id
                    USING ERRCODE = '55000';
            END IF;
            IF OLD.litigation_hold OR NEW.litigation_hold THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % is under litigation hold', OLD.id
                    USING ERRCODE = '55000';
            END IF;
            IF v_today_iso <= OLD.effective_retain_until THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % statutory retention runs until %',
                    OLD.id, OLD.effective_retain_until
                    USING ERRCODE = '55000';
            END IF;
        END IF;
        RETURN NEW;
    END IF;

    IF TG_TABLE_NAME = 'pii_vault_key' THEN
        IF OLD.key_state = 'ACTIVE' AND NEW.key_state = 'DESTROYED' AND OLD.key_slot = 'CORE_STATUTORY_DEK' THEN
            SELECT vault_status, active_fz402_hold, litigation_hold, effective_retain_until
            INTO v_subj
            FROM public.pii_vault_subject
            WHERE org_id = OLD.org_id AND id = OLD.subject_id;

            IF v_subj.vault_status = 'RESTRICTED_LEGAL_HOLD'
               OR v_subj.active_fz402_hold
               OR v_subj.litigation_hold
               OR v_today_iso <= v_subj.effective_retain_until THEN
                RAISE EXCEPTION 'ERR_PII_CORE_DEK_PROTECTED_402FZ: cannot destroy CORE_STATUTORY_DEK for subject % under RESTRICTED_LEGAL_HOLD (until %)',
                    OLD.subject_id, v_subj.effective_retain_until
                    USING ERRCODE = '55000';
            END IF;
        END IF;
        RETURN NEW;
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold() OWNER TO aifina_owner;

CREATE TRIGGER trg_pii_subject_legal_hold_guard
    BEFORE UPDATE ON public.pii_vault_subject
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold();

CREATE TRIGGER trg_pii_key_legal_hold_guard
    BEFORE UPDATE ON public.pii_vault_key
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold();

-- -----------------------------------------------------------------------------
-- 5. Install Paired RESTRICTIVE + PERMISSIVE FORCE RLS on All Tenant Tables
-- -----------------------------------------------------------------------------
CALL axioma.install_paired_force_rls('public', 'party_identifier',          'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fa_asset_revision',         'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_open_item',             'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'fin_settlement_allocation', 'org_id', NULL, NULL, TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_subject',         'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_key',             'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_cipher',          'org_id', NULL, NULL, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_blind_index',     'org_id', NULL, NULL, FALSE, TRUE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_destruction_act', 'org_id', NULL, NULL, TRUE,  FALSE);

COMMIT;
