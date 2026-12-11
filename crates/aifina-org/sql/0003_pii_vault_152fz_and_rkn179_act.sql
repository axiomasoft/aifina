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

-- Paired RESTRICTIVE + PERMISSIVE FORCE RLS on all PII Vault tables
CALL axioma.install_paired_force_rls('public', 'party_party',               'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_org_kek',         'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_subject',         'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_retention_hold',  'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_key',             'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_cipher',          'org_id', NULL, NULL, FALSE, FALSE, FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_blind_index',     'org_id', NULL, NULL, FALSE, TRUE,  FALSE);
CALL axioma.install_paired_force_rls('public', 'pii_vault_destruction_act', 'org_id', NULL, NULL, TRUE,  FALSE, FALSE);
