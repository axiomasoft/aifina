-- =============================================================================
-- AiFina 2.0 — 6-Table 152-FZ PII Vault, Event-Driven 402-FZ/125-FZ Hold Shield
-- & WORM RKN Order No. 179 Destruction Act (PostgreSQL 19.0 + Paired FORCE RLS)
-- Normative Sources: ADR-013, DDL 02 §1.2, 0003.sql §3-5, P2.5
-- =============================================================================

CREATE TABLE IF NOT EXISTS public.party_party (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    created_at              BIGINT           NOT NULL,
    kind                    TEXT COLLATE "C" NOT NULL
        CHECK (kind IN ('org', 'sole_proprietor', 'person', 'tax_authority', 'foreign_org', 'folder')),
    name                    TEXT             NOT NULL,
    name_sort_key           TEXT COLLATE "C" NOT NULL,
    ext                     TEXT COLLATE "C" NOT NULL DEFAULT '{}' CHECK (ext::jsonb IS NOT NULL),
    is_active               BOOLEAN          NOT NULL DEFAULT TRUE,
    is_folder               BOOLEAN          NOT NULL DEFAULT FALSE,
    parent_id               TEXT COLLATE "C",
    hierarchy_path          TEXT COLLATE "C" NOT NULL DEFAULT '/',
    pii_subject_id          TEXT COLLATE "C",
    dedup_fingerprint       TEXT COLLATE "C",
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT
);

-- Metadata: `pii_vault_org_kek` (versioned KEK/BIK metadata; 0 raw key material!)
CREATE TABLE IF NOT EXISTS public.pii_vault_org_kek (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    kek_version             INTEGER          NOT NULL CHECK (kek_version >= 1),
    retention_bucket_id     TEXT COLLATE "C" NOT NULL,
    bik_version             INTEGER          NOT NULL CHECK (bik_version >= 1),
    bik_salt_hex            TEXT COLLATE "C" NOT NULL CHECK (bik_salt_hex ~ '^[0-9a-f]{32,128}$'),
    key_state               TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (key_state IN ('ACTIVE', 'ROTATED', 'RETIRED')),
    created_at              BIGINT           NOT NULL,
    rotated_at              BIGINT,
    UNIQUE (org_id, id),
    UNIQUE (org_id, kek_version),
    UNIQUE (org_id, bik_version)
);

-- Table 1/6: `pii_vault_subject`
CREATE TABLE IF NOT EXISTS public.pii_vault_subject (
    id                          TEXT COLLATE "C" NOT NULL
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    party_id                    TEXT COLLATE "C",
    subject_category            TEXT COLLATE "C" NOT NULL
        CHECK (subject_category IN ('EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROPRIETOR', 'B2C_CLIENT', 'CANDIDATE', 'MCHD_SIGNER')),
    vault_status                TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (vault_status IN ('ACTIVE', 'RESTRICTED_LEGAL_HOLD', 'CRYPTO_SHREDDED')),
    max_retention_basis         TEXT COLLATE "C" NOT NULL
        CHECK (max_retention_basis IN ('CANDIDATE_30D', 'PDN_CONSENT_3Y', 'FZ402_NK_5Y', 'PRI236_INS_6Y', 'NK_LOSS_15Y', 'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT', 'TAX_AUDIT_ART89_93_HOLD', 'FZ125_HR_50Y', 'FZ125_HR_75Y')),
    effective_retain_until      TEXT COLLATE "C"
        CHECK (effective_retain_until IS NULL OR axioma.is_valid_iso_date(effective_retain_until)),
    active_fz402_hold           BOOLEAN          NOT NULL DEFAULT FALSE,
    litigation_hold             BOOLEAN          NOT NULL DEFAULT FALSE,
    pending_destruction_op_id   TEXT COLLATE "C",
    pending_destruction_slot    TEXT COLLATE "C"
        CHECK (pending_destruction_slot IS NULL
            OR pending_destruction_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    pending_op_state_json       TEXT COLLATE "C"
        CHECK (pending_op_state_json IS NULL OR pending_op_state_json::jsonb IS NOT NULL),
    consent_revoked_at          BIGINT,
    shredded_at                 BIGINT,
    created_at                  BIGINT           NOT NULL,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES public.party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (effective_retain_until IS NOT NULL OR active_fz402_hold OR litigation_hold),
    CHECK ((pending_destruction_op_id IS NULL) = (pending_destruction_slot IS NULL)),
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL
            AND effective_retain_until IS NOT NULL
            AND NOT active_fz402_hold AND NOT litigation_hold
            AND pending_destruction_op_id IS NULL)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
);

-- Table 2/6: `pii_vault_retention_hold`
CREATE TABLE IF NOT EXISTS public.pii_vault_retention_hold (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id                  TEXT COLLATE "C" NOT NULL,
    hold_basis                  TEXT COLLATE "C" NOT NULL
        CHECK (hold_basis IN ('NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT', 'TAX_AUDIT_ART89_93_HOLD', 'LITIGATION_HOLD')),
    hold_ref_id                 TEXT COLLATE "C" NOT NULL,
    retain_years_after_release  INTEGER          NOT NULL DEFAULT 5
        CHECK (retain_years_after_release BETWEEN 0 AND 75),
    opened_at                   BIGINT           NOT NULL,
    released_at                 BIGINT,
    released_by_actor_id        TEXT COLLATE "C",
    UNIQUE (org_id, subject_id, hold_basis, hold_ref_id),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

-- Table 3/6: `pii_vault_key`
CREATE TABLE IF NOT EXISTS public.pii_vault_key (
    id                      TEXT COLLATE "C" NOT NULL
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_slot                TEXT COLLATE "C" NOT NULL
        CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    kek_version             INTEGER          NOT NULL CHECK (kek_version >= 1),
    retention_bucket_id     TEXT COLLATE "C" NOT NULL,
    wrapped_dek_blob        BYTEA,
    dek_sha256_hex          TEXT COLLATE "C" NOT NULL CHECK (dek_sha256_hex ~ '^[0-9a-f]{64}$'),
    key_state               TEXT COLLATE "C" NOT NULL DEFAULT 'ACTIVE'
        CHECK (key_state IN ('ACTIVE', 'DESTROYED')),
    created_at              BIGINT           NOT NULL,
    destroyed_at            BIGINT,
    PRIMARY KEY (id),
    UNIQUE (org_id, id),
    UNIQUE (org_id, subject_id, key_slot),
    UNIQUE (org_id, subject_id, id, key_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (key_state = 'ACTIVE'    AND wrapped_dek_blob IS NOT NULL AND destroyed_at IS NULL)
        OR (key_state = 'DESTROYED' AND wrapped_dek_blob IS NULL  AND destroyed_at IS NOT NULL)
    )
);

-- Table 4/6: `pii_vault_cipher` (enforces slot-to-payload binding & non-zero 24B nonce)
CREATE TABLE IF NOT EXISTS public.pii_vault_cipher (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    key_id                  TEXT COLLATE "C" NOT NULL,
    key_slot                TEXT COLLATE "C" NOT NULL
        CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    cipher_slot             TEXT COLLATE "C" NOT NULL
        CHECK (cipher_slot IN ('CORE_PII', 'OPERATIONAL_PII')),
    schema_version          INTEGER          NOT NULL DEFAULT 1 CHECK (schema_version >= 1),
    cipher_alg              TEXT COLLATE "C" NOT NULL DEFAULT 'XChaCha20-Poly1305'
        CHECK (cipher_alg = 'XChaCha20-Poly1305'),
    nonce_24b               BYTEA
        CHECK (nonce_24b IS NULL OR (octet_length(nonce_24b) = 24
            AND nonce_24b <> decode('000000000000000000000000000000000000000000000000', 'hex'))),
    aad_context             TEXT COLLATE "C" NOT NULL,
    ciphertext_blob         BYTEA,
    updated_at              BIGINT           NOT NULL,
    UNIQUE (org_id, subject_id, cipher_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, subject_id, key_id, key_slot)
        REFERENCES public.pii_vault_key (org_id, subject_id, id, key_slot) ON DELETE RESTRICT,
    CHECK (
        (cipher_slot = 'CORE_PII' AND key_slot = 'CORE_STATUTORY_DEK')
        OR (cipher_slot = 'OPERATIONAL_PII' AND key_slot = 'OPT_OPERATIONAL_DEK')
    ),
    CHECK (aad_context = org_id || ':' || subject_id || ':' || key_id || ':' || schema_version::TEXT),
    CHECK ((nonce_24b IS NULL) = (ciphertext_blob IS NULL))
);

-- Table 5/6: `pii_vault_blind_index` (HMAC-SHA256 exact lookup across BIK versions)
CREATE TABLE IF NOT EXISTS public.pii_vault_blind_index (
    id                      TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                  TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT COLLATE "C" NOT NULL,
    field_kind              TEXT COLLATE "C" NOT NULL
        CHECK (field_kind IN ('INN_FL_12', 'SNILS_11', 'PHONE_E164', 'EMAIL_NORM', 'PASSPORT_HASH')),
    bik_version             INTEGER          NOT NULL CHECK (bik_version >= 1),
    hmac_sha256_hex         TEXT COLLATE "C" NOT NULL CHECK (hmac_sha256_hex ~ '^[0-9a-f]{64}$'),
    created_at              BIGINT           NOT NULL,
    UNIQUE (org_id, field_kind, bik_version, hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT
);
CREATE INDEX IF NOT EXISTS pii_vault_blind_index_subj_idx
    ON public.pii_vault_blind_index (org_id, subject_id, field_kind, bik_version);

-- Table 6/6: `pii_vault_destruction_act` (WORM RKN Order No. 179 Act, >= 3y retention)
CREATE TABLE IF NOT EXISTS public.pii_vault_destruction_act (
    id                          TEXT COLLATE "C" PRIMARY KEY
        CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    org_id                      TEXT COLLATE "C" NOT NULL
        REFERENCES public.core_organization (id) ON DELETE RESTRICT,
    operation_id                TEXT COLLATE "C" NOT NULL,
    act_number                  TEXT COLLATE "C" NOT NULL,
    subject_id                  TEXT COLLATE "C" NOT NULL,
    destroyed_slot              TEXT COLLATE "C" NOT NULL
        CHECK (destroyed_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    destroyed_key_sha256        TEXT COLLATE "C" NOT NULL CHECK (destroyed_key_sha256 ~ '^[0-9a-f]{64}$'),
    destruction_reason_code     TEXT COLLATE "C" NOT NULL
        CHECK (destruction_reason_code IN ('CONSENT_REVOKED_21_5', 'PURPOSE_ACHIEVED_21_4', 'RETENTION_EXPIRED')),
    ispdn_identifier            TEXT             NOT NULL DEFAULT 'AiFina-ISPDn-v2',
    destruction_method          TEXT             NOT NULL
        DEFAULT 'Cryptographic key destruction (XChaCha20-Poly1305 DEK zeroization) + blind index purge',
    executed_by_actor_id        TEXT COLLATE "C" NOT NULL,
    ukep_signature_id           TEXT COLLATE "C",
    vaulter_pdfa_node_ref       TEXT COLLATE "C",
    journal_extract_node_ref    TEXT COLLATE "C",
    pdfa_sha256_hex             TEXT COLLATE "C"
        CHECK (pdfa_sha256_hex IS NULL OR pdfa_sha256_hex ~ '^[0-9a-f]{64}$'),
    signature_sha256_hex        TEXT COLLATE "C"
        CHECK (signature_sha256_hex IS NULL OR signature_sha256_hex ~ '^[0-9a-f]{64}$'),
    journal_audit_record_id     TEXT COLLATE "C" NOT NULL,
    retain_act_until            TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(retain_act_until)),
    created_at                  BIGINT           NOT NULL,
    UNIQUE (org_id, act_number),
    UNIQUE (org_id, operation_id),
    UNIQUE (org_id, subject_id, destroyed_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES public.pii_vault_subject (org_id, id) ON DELETE RESTRICT
);

CREATE OR REPLACE VIEW public.pii_destruction_act
    WITH (security_invoker = true)
    AS SELECT * FROM public.pii_vault_destruction_act;
ALTER VIEW public.pii_destruction_act OWNER TO aifina_owner;
GRANT SELECT, INSERT ON public.pii_destruction_act TO axioma_app, axioma_ledger_guard;

-- Guard Function 1: Legal Hold, Monotonic Retention & Completeness (`axioma_ledger_guard`)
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
        IF TG_OP = 'DELETE' THEN
            RAISE EXCEPTION 'ERR_PII_SUBJECT_DELETE_FORBIDDEN: subject % cannot be deleted; use crypto-shredding', OLD.id
                USING ERRCODE = '55000';
        END IF;

        IF OLD.vault_status = 'CRYPTO_SHREDDED' THEN
            RAISE EXCEPTION 'ERR_PII_ALREADY_SHREDDED: subject % is terminal CRYPTO_SHREDDED', OLD.id
                USING ERRCODE = '55000';
        END IF;

        IF OLD.effective_retain_until IS NOT NULL
           AND (NEW.effective_retain_until IS NULL OR NEW.effective_retain_until < OLD.effective_retain_until) THEN
            RAISE EXCEPTION 'ERR_RETENTION_ROLLBACK_FORBIDDEN: cannot shorten effective_retain_until (% -> %) for %',
                OLD.effective_retain_until, COALESCE(NEW.effective_retain_until, 'NULL'), OLD.id
                USING ERRCODE = '55000';
        END IF;

        SELECT EXISTS (
            SELECT 1 FROM public.pii_vault_retention_hold h
            WHERE h.org_id = OLD.org_id AND h.subject_id = OLD.id AND h.released_at IS NULL
        ) INTO v_open_hold;

        IF v_open_hold AND NOT NEW.active_fz402_hold AND NOT NEW.litigation_hold THEN
            RAISE EXCEPTION 'ERR_OPEN_RETENTION_HOLD_ACTIVE: open retention hold exists for %', OLD.id
                USING ERRCODE = '55000';
        END IF;

        IF NEW.vault_status = 'CRYPTO_SHREDDED' THEN
            IF OLD.active_fz402_hold OR NEW.active_fz402_hold OR v_open_hold THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % has active 402-FZ / NK RF hold', OLD.id
                    USING ERRCODE = '55000';
            END IF;
            IF OLD.litigation_hold OR NEW.litigation_hold THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % is under litigation hold', OLD.id
                    USING ERRCODE = '55000';
            END IF;
            IF OLD.effective_retain_until IS NULL OR v_today_iso <= OLD.effective_retain_until THEN
                RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: subject % retention active until % (today %)',
                    OLD.id, COALESCE(OLD.effective_retain_until, 'OPEN_HOLD'), v_today_iso
                    USING ERRCODE = '55000';
            END IF;

            IF NOT EXISTS (
                SELECT 1 FROM public.pii_vault_key k
                WHERE k.org_id = OLD.org_id AND k.subject_id = OLD.id
            ) OR EXISTS (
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
                SELECT 1
                FROM public.pii_vault_destruction_act a
                JOIN public.sys_audit_record r
                  ON r.org_id = a.org_id
                 AND r.id = a.journal_audit_record_id
                 AND r.object_id = a.subject_id
                 AND r.action = 'pii.subject.destroyed'
                WHERE a.org_id = OLD.org_id
                  AND a.subject_id = OLD.id
                  AND a.destroyed_slot = 'ALL_SUBJECT_KEYS'
            ) THEN
                RAISE EXCEPTION 'ERR_SHREDDING_INCOMPLETE: subject % requires all DEKs DESTROYED, ciphertexts NULL, 0 blind indexes, and ALL_SUBJECT_KEYS act + matching sys_audit_record journal event',
                    OLD.id USING ERRCODE = '55000';
            END IF;
        END IF;
        RETURN NEW;
    END IF;

    IF TG_TABLE_NAME = 'pii_vault_key' THEN
        IF TG_OP = 'DELETE' THEN
            RAISE EXCEPTION 'ERR_PII_KEY_DELETE_FORBIDDEN: key % cannot be deleted', OLD.id
                USING ERRCODE = '55000';
        END IF;
        IF TG_OP = 'INSERT' THEN
            SELECT vault_status INTO v_subj
            FROM public.pii_vault_subject
            WHERE org_id = NEW.org_id AND id = NEW.subject_id;
            IF v_subj.vault_status = 'CRYPTO_SHREDDED' THEN
                RAISE EXCEPTION 'ERR_PII_ALREADY_SHREDDED: cannot create key for shredded subject %', NEW.subject_id
                    USING ERRCODE = '55000';
            END IF;
            RETURN NEW;
        END IF;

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

                IF v_subj.active_fz402_hold
                   OR v_subj.litigation_hold
                   OR v_open_hold
                   OR v_subj.effective_retain_until IS NULL
                   OR v_today_iso <= v_subj.effective_retain_until THEN
                    RAISE EXCEPTION 'ERR_LEGAL_HOLD_423: ERR_PII_CORE_DEK_PROTECTED_402FZ: cannot destroy CORE_STATUTORY_DEK for % until %',
                        OLD.subject_id, COALESCE(v_subj.effective_retain_until, 'OPEN_HOLD')
                        USING ERRCODE = '55000';
                END IF;
            END IF;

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

-- Guard Function 2: Reject repopulation of shredded subjects, cipher/hold deletes,
-- holds on subjects fenced for full destruction, missing journal rows, and <3y acts
CREATE OR REPLACE FUNCTION axioma.fn_guard_pii_vault_children()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_status       TEXT;
    v_pending_slot TEXT;
    v_key_state    TEXT;
    v_act_date     DATE;
    v_min_ret      TEXT;
BEGIN
    IF TG_TABLE_NAME = 'pii_vault_cipher' THEN
        IF TG_OP = 'DELETE' THEN
            RAISE EXCEPTION 'ERR_PII_CIPHER_DELETE_FORBIDDEN: cipher % cannot be deleted', OLD.id
                USING ERRCODE = '55000';
        END IF;
        SELECT vault_status INTO v_status FROM public.pii_vault_subject
        WHERE org_id = NEW.org_id AND id = NEW.subject_id;
        IF v_status = 'CRYPTO_SHREDDED' THEN
            RAISE EXCEPTION 'ERR_PII_ALREADY_SHREDDED: cannot write cipher for shredded subject %', NEW.subject_id
                USING ERRCODE = '55000';
        END IF;
        IF NEW.ciphertext_blob IS NOT NULL OR NEW.nonce_24b IS NOT NULL THEN
            SELECT key_state INTO v_key_state FROM public.pii_vault_key
            WHERE org_id = NEW.org_id AND id = NEW.key_id;
            IF v_key_state = 'DESTROYED' THEN
                RAISE EXCEPTION 'ERR_PII_DEK_TERMINAL_DESTROYED: cannot populate cipher under destroyed key %', NEW.key_id
                    USING ERRCODE = '55000';
            END IF;
        END IF;
        RETURN NEW;
    END IF;

    IF TG_TABLE_NAME = 'pii_vault_blind_index' THEN
        SELECT vault_status INTO v_status FROM public.pii_vault_subject
        WHERE org_id = NEW.org_id AND id = NEW.subject_id;
        IF v_status = 'CRYPTO_SHREDDED' THEN
            RAISE EXCEPTION 'ERR_PII_ALREADY_SHREDDED: cannot write blind index for shredded subject %', NEW.subject_id
                USING ERRCODE = '55000';
        END IF;
        IF NEW.field_kind IN ('PHONE_E164', 'EMAIL_NORM') AND EXISTS (
            SELECT 1 FROM public.pii_vault_key k
            WHERE k.org_id = NEW.org_id AND k.subject_id = NEW.subject_id
              AND k.key_slot = 'OPT_OPERATIONAL_DEK' AND k.key_state = 'DESTROYED'
        ) THEN
            RAISE EXCEPTION 'ERR_PII_DEK_TERMINAL_DESTROYED: operational slot destroyed for %', NEW.subject_id
                USING ERRCODE = '55000';
        END IF;
        RETURN NEW;
    END IF;

    IF TG_TABLE_NAME = 'pii_vault_retention_hold' THEN
        IF TG_OP = 'DELETE' THEN
            RAISE EXCEPTION 'ERR_RETENTION_HOLD_DELETE_FORBIDDEN: release hold via released_at instead of DELETE'
                USING ERRCODE = '55000';
        END IF;
        IF TG_OP = 'INSERT' THEN
            SELECT vault_status, pending_destruction_slot
            INTO v_status, v_pending_slot
            FROM public.pii_vault_subject
            WHERE org_id = NEW.org_id AND id = NEW.subject_id;
            IF v_status = 'CRYPTO_SHREDDED' OR v_pending_slot = 'ALL_SUBJECT_KEYS' THEN
                RAISE EXCEPTION 'ERR_PII_ALREADY_SHREDDED: cannot open hold on subject % during or after full destruction', NEW.subject_id
                    USING ERRCODE = '55000';
            END IF;
        ELSIF OLD.released_at IS NOT NULL AND NEW.released_at IS NULL THEN
            RAISE EXCEPTION 'ERR_RETENTION_HOLD_REOPEN_FORBIDDEN: released hold % cannot be reopened', OLD.id
                USING ERRCODE = '55000';
        END IF;
        RETURN NEW;
    END IF;

    IF TG_TABLE_NAME = 'pii_vault_destruction_act' THEN
        IF NEW.created_at <= 0 THEN
            RAISE EXCEPTION 'ERR_RKN179_RETENTION_TOO_SHORT: destruction act created_at must be > 0'
                USING ERRCODE = '23514';
        END IF;
        v_act_date := (to_timestamp(NEW.created_at / 1000.0) AT TIME ZONE 'UTC')::date;
        v_min_ret := to_char((v_act_date + INTERVAL '3 years')::date, 'YYYY-MM-DD');
        IF NEW.retain_act_until < v_min_ret THEN
            RAISE EXCEPTION 'ERR_RKN179_RETENTION_TOO_SHORT: retain_act_until % < minimum 3 years from act date % (%)',
                NEW.retain_act_until, v_act_date, v_min_ret USING ERRCODE = '23514';
        END IF;
        IF NOT EXISTS (
            SELECT 1 FROM public.sys_audit_record r
            WHERE r.org_id = NEW.org_id
              AND r.id = NEW.journal_audit_record_id
              AND r.object_id = NEW.subject_id
              AND r.action = 'pii.subject.destroyed'
        ) THEN
            RAISE EXCEPTION 'ERR_RKN179_JOURNAL_MISSING: act % requires matching sys_audit_record % for subject %',
                NEW.act_number, NEW.journal_audit_record_id, NEW.subject_id
                USING ERRCODE = '55000';
        END IF;
        RETURN NEW;
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_pii_vault_children() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_pii_vault_children() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_pii_subject_legal_hold_guard ON public.pii_vault_subject;
CREATE TRIGGER trg_pii_subject_legal_hold_guard BEFORE UPDATE OR DELETE ON public.pii_vault_subject FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold();
DROP TRIGGER IF EXISTS trg_pii_key_legal_hold_guard ON public.pii_vault_key;
CREATE TRIGGER trg_pii_key_legal_hold_guard BEFORE INSERT OR UPDATE OR DELETE ON public.pii_vault_key FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_shredding_under_legal_hold();
DROP TRIGGER IF EXISTS trg_pii_cipher_guard ON public.pii_vault_cipher;
CREATE TRIGGER trg_pii_cipher_guard BEFORE INSERT OR UPDATE OR DELETE ON public.pii_vault_cipher FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_vault_children();
DROP TRIGGER IF EXISTS trg_pii_blind_index_guard ON public.pii_vault_blind_index;
CREATE TRIGGER trg_pii_blind_index_guard BEFORE INSERT OR UPDATE ON public.pii_vault_blind_index FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_vault_children();
DROP TRIGGER IF EXISTS trg_pii_retention_hold_guard ON public.pii_vault_retention_hold;
CREATE TRIGGER trg_pii_retention_hold_guard BEFORE INSERT OR UPDATE OR DELETE ON public.pii_vault_retention_hold FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_vault_children();
DROP TRIGGER IF EXISTS trg_pii_destruction_act_insert_guard ON public.pii_vault_destruction_act;
CREATE TRIGGER trg_pii_destruction_act_insert_guard BEFORE INSERT ON public.pii_vault_destruction_act FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_pii_vault_children();
DROP TRIGGER IF EXISTS trg_worm_pii_vault_destruction_act ON public.pii_vault_destruction_act;
CREATE TRIGGER trg_worm_pii_vault_destruction_act BEFORE UPDATE OR DELETE ON public.pii_vault_destruction_act FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_worm_pii_vault_destruction_act_trunc ON public.pii_vault_destruction_act;
CREATE TRIGGER trg_worm_pii_vault_destruction_act_trunc BEFORE TRUNCATE ON public.pii_vault_destruction_act FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

-- Paired RESTRICTIVE + PERMISSIVE FORCE RLS on all PII Vault tables
CALL axioma.install_paired_force_rls('public', 'party_party',               'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_org_kek',         'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_subject',         'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_retention_hold',  'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_key',             'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_cipher',          'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_blind_index',     'org_id', NULL, NULL, FALSE, TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_destruction_act', 'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
