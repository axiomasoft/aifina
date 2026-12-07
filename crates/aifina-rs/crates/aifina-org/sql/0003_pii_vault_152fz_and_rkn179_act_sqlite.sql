-- =============================================================================
-- AiFina 2.0 — 6-Table 152-FZ PII Vault, Event-Driven 402-FZ/125-FZ Hold Shield
-- & WORM RKN Order No. 179 Destruction Act (SQLite 3.54+ STRICT Parity DDL)
-- =============================================================================

PRAGMA foreign_keys = ON;
PRAGMA recursive_triggers = ON;

CREATE TABLE IF NOT EXISTS sys_audit_record (
    id                  TEXT    NOT NULL PRIMARY KEY,
    created_at          INTEGER NOT NULL,
    org_id              TEXT    NOT NULL,
    actor_kind          TEXT    NOT NULL,
    actor_id            TEXT    NOT NULL,
    initiator_user_id   TEXT,
    action              TEXT    NOT NULL,
    object_type         TEXT    NOT NULL,
    object_id           TEXT    NOT NULL,
    old_json            TEXT,
    new_json            TEXT,
    reason              TEXT,
    correlation_id      TEXT    NOT NULL,
    prev_record_hash    TEXT,
    record_hash         TEXT
) STRICT;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_upd_sys_audit_record
BEFORE UPDATE ON sys_audit_record
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on sys_audit_record is prohibited'); END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_del_sys_audit_record
BEFORE DELETE ON sys_audit_record
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on sys_audit_record is prohibited'); END;

CREATE TABLE IF NOT EXISTS party_party (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    created_at              INTEGER NOT NULL,
    kind                    TEXT    NOT NULL
        CHECK (kind IN ('org', 'sole_proprietor', 'person', 'tax_authority', 'foreign_org', 'folder')),
    name                    TEXT    NOT NULL,
    name_sort_key           TEXT    NOT NULL,
    ext                     TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(ext) = 1),
    is_active               INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    is_folder               INTEGER NOT NULL DEFAULT 0 CHECK (is_folder IN (0, 1)),
    parent_id               TEXT,
    hierarchy_path          TEXT    NOT NULL DEFAULT '/',
    pii_subject_id          TEXT,
    dedup_fingerprint       TEXT,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, parent_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE IF NOT EXISTS pii_vault_org_kek (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    kek_version             INTEGER NOT NULL CHECK (kek_version >= 1),
    retention_bucket_id     TEXT    NOT NULL,
    bik_version             INTEGER NOT NULL CHECK (bik_version >= 1),
    bik_salt_hex            TEXT    NOT NULL CHECK (length(bik_salt_hex) BETWEEN 32 AND 128),
    key_state               TEXT    NOT NULL DEFAULT 'ACTIVE'
        CHECK (key_state IN ('ACTIVE', 'ROTATED', 'RETIRED')),
    created_at              INTEGER NOT NULL,
    rotated_at              INTEGER,
    UNIQUE (org_id, id),
    UNIQUE (org_id, kek_version),
    UNIQUE (org_id, bik_version)
) STRICT;

CREATE TABLE IF NOT EXISTS pii_vault_subject (
    id                          TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    party_id                    TEXT,
    subject_category            TEXT    NOT NULL
        CHECK (subject_category IN (
            'EMPLOYEE', 'GPH_CONTRACTOR', 'SOLE_PROPRIETOR',
            'B2C_CLIENT', 'CANDIDATE', 'MCHD_SIGNER'
        )),
    vault_status                TEXT    NOT NULL DEFAULT 'ACTIVE'
        CHECK (vault_status IN ('ACTIVE', 'RESTRICTED_LEGAL_HOLD', 'CRYPTO_SHREDDED')),
    max_retention_basis         TEXT    NOT NULL
        CHECK (max_retention_basis IN (
            'CANDIDATE_30D', 'PDN_CONSENT_3Y', 'FZ402_NK_5Y', 'PRI236_INS_6Y',
            'NK_LOSS_15Y', 'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'FZ125_HR_50Y', 'FZ125_HR_75Y'
        )),
    effective_retain_until      TEXT
        CHECK (effective_retain_until IS NULL
            OR (length(effective_retain_until) = 10 AND date(effective_retain_until, '+0 days') IS effective_retain_until)),
    active_fz402_hold           INTEGER NOT NULL DEFAULT 0 CHECK (active_fz402_hold IN (0, 1)),
    litigation_hold             INTEGER NOT NULL DEFAULT 0 CHECK (litigation_hold IN (0, 1)),
    pending_destruction_op_id   TEXT,
    pending_destruction_slot    TEXT
        CHECK (pending_destruction_slot IS NULL
            OR pending_destruction_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    pending_op_state_json       TEXT
        CHECK (pending_op_state_json IS NULL OR json_valid(pending_op_state_json) = 1),
    consent_revoked_at          INTEGER,
    shredded_at                 INTEGER,
    created_at                  INTEGER NOT NULL,
    UNIQUE (org_id, id),
    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,
    CHECK (effective_retain_until IS NOT NULL OR active_fz402_hold = 1 OR litigation_hold = 1),
    CHECK ((pending_destruction_op_id IS NULL) = (pending_destruction_slot IS NULL)),
    CHECK (
        (vault_status = 'CRYPTO_SHREDDED' AND shredded_at IS NOT NULL
            AND effective_retain_until IS NOT NULL
            AND active_fz402_hold = 0 AND litigation_hold = 0
            AND pending_destruction_op_id IS NULL)
        OR (vault_status <> 'CRYPTO_SHREDDED' AND shredded_at IS NULL)
    )
) STRICT;

CREATE TABLE IF NOT EXISTS pii_vault_retention_hold (
    id                          TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id                  TEXT    NOT NULL,
    hold_basis                  TEXT    NOT NULL
        CHECK (hold_basis IN (
            'NK283_LOSS_CARRYFORWARD', 'FIXED_ASSET_5Y_POST_EXIT',
            'TAX_AUDIT_ART89_93_HOLD', 'LITIGATION_HOLD'
        )),
    hold_ref_id                 TEXT    NOT NULL,
    retain_years_after_release  INTEGER NOT NULL DEFAULT 5
        CHECK (retain_years_after_release BETWEEN 0 AND 75),
    opened_at                   INTEGER NOT NULL,
    released_at                 INTEGER,
    released_by_actor_id        TEXT,
    UNIQUE (org_id, subject_id, hold_basis, hold_ref_id),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE IF NOT EXISTS pii_vault_key (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT    NOT NULL,
    key_slot                TEXT    NOT NULL
        CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    kek_version             INTEGER NOT NULL CHECK (kek_version >= 1),
    retention_bucket_id     TEXT    NOT NULL,
    wrapped_dek_blob        BLOB,
    dek_sha256_hex          TEXT    NOT NULL CHECK (length(dek_sha256_hex) = 64),
    key_state               TEXT    NOT NULL DEFAULT 'ACTIVE'
        CHECK (key_state IN ('ACTIVE', 'DESTROYED')),
    created_at              INTEGER NOT NULL,
    destroyed_at            INTEGER,
    UNIQUE (org_id, id),
    UNIQUE (org_id, subject_id, key_slot),
    UNIQUE (org_id, subject_id, id, key_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    CHECK (
        (key_state = 'ACTIVE'    AND wrapped_dek_blob IS NOT NULL AND destroyed_at IS NULL)
        OR (key_state = 'DESTROYED' AND wrapped_dek_blob IS NULL  AND destroyed_at IS NOT NULL)
    )
) STRICT;

CREATE TABLE IF NOT EXISTS pii_vault_cipher (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT    NOT NULL,
    key_id                  TEXT    NOT NULL,
    key_slot                TEXT    NOT NULL
        CHECK (key_slot IN ('CORE_STATUTORY_DEK', 'OPT_OPERATIONAL_DEK')),
    cipher_slot             TEXT    NOT NULL
        CHECK (cipher_slot IN ('CORE_PII', 'OPERATIONAL_PII')),
    schema_version          INTEGER NOT NULL DEFAULT 1 CHECK (schema_version >= 1),
    cipher_alg              TEXT    NOT NULL DEFAULT 'XChaCha20-Poly1305'
        CHECK (cipher_alg = 'XChaCha20-Poly1305'),
    nonce_24b               BLOB
        CHECK (nonce_24b IS NULL OR (length(nonce_24b) = 24
            AND nonce_24b <> X'000000000000000000000000000000000000000000000000')),
    aad_context             TEXT    NOT NULL,
    ciphertext_blob         BLOB,
    updated_at              INTEGER NOT NULL,
    UNIQUE (org_id, subject_id, cipher_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (org_id, subject_id, key_id, key_slot)
        REFERENCES pii_vault_key (org_id, subject_id, id, key_slot) ON DELETE RESTRICT,
    CHECK (
        (cipher_slot = 'CORE_PII' AND key_slot = 'CORE_STATUTORY_DEK')
        OR (cipher_slot = 'OPERATIONAL_PII' AND key_slot = 'OPT_OPERATIONAL_DEK')
    ),
    CHECK (aad_context = org_id || ':' || subject_id || ':' || key_id || ':' || CAST(schema_version AS TEXT)),
    CHECK ((nonce_24b IS NULL) = (ciphertext_blob IS NULL))
) STRICT;

CREATE TABLE IF NOT EXISTS pii_vault_blind_index (
    id                      TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                  TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    subject_id              TEXT    NOT NULL,
    field_kind              TEXT    NOT NULL
        CHECK (field_kind IN ('INN_FL_12', 'SNILS_11', 'PHONE_E164', 'EMAIL_NORM', 'PASSPORT_HASH')),
    bik_version             INTEGER NOT NULL CHECK (bik_version >= 1),
    hmac_sha256_hex         TEXT    NOT NULL CHECK (length(hmac_sha256_hex) = 64),
    created_at              INTEGER NOT NULL,
    UNIQUE (org_id, field_kind, bik_version, hmac_sha256_hex),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
) STRICT;
CREATE INDEX IF NOT EXISTS pii_vault_blind_index_subj_idx
    ON pii_vault_blind_index (org_id, subject_id, field_kind, bik_version);

CREATE TABLE IF NOT EXISTS pii_vault_destruction_act (
    id                          TEXT    NOT NULL PRIMARY KEY CHECK (length(id) BETWEEN 30 AND 31),
    org_id                      TEXT    NOT NULL REFERENCES core_organization (id) ON DELETE RESTRICT,
    operation_id                TEXT    NOT NULL,
    act_number                  TEXT    NOT NULL,
    subject_id                  TEXT    NOT NULL,
    destroyed_slot              TEXT    NOT NULL
        CHECK (destroyed_slot IN ('OPT_OPERATIONAL_DEK', 'ALL_SUBJECT_KEYS')),
    destroyed_key_sha256        TEXT    NOT NULL CHECK (length(destroyed_key_sha256) = 64),
    destruction_reason_code     TEXT    NOT NULL
        CHECK (destruction_reason_code IN ('CONSENT_REVOKED_21_5', 'PURPOSE_ACHIEVED_21_4', 'RETENTION_EXPIRED')),
    ispdn_identifier            TEXT    NOT NULL DEFAULT 'AiFina-ISPDn-v2',
    destruction_method          TEXT    NOT NULL
        DEFAULT 'Cryptographic key destruction (XChaCha20-Poly1305 DEK zeroization) + blind index purge',
    executed_by_actor_id        TEXT    NOT NULL,
    ukep_signature_id           TEXT,
    vaulter_pdfa_node_ref       TEXT,
    journal_extract_node_ref    TEXT,
    pdfa_sha256_hex             TEXT CHECK (pdfa_sha256_hex IS NULL OR length(pdfa_sha256_hex) = 64),
    signature_sha256_hex        TEXT CHECK (signature_sha256_hex IS NULL OR length(signature_sha256_hex) = 64),
    journal_audit_record_id     TEXT    NOT NULL,
    retain_act_until            TEXT    NOT NULL
        CHECK (length(retain_act_until) = 10 AND date(retain_act_until, '+0 days') IS retain_act_until),
    created_at                  INTEGER NOT NULL,
    UNIQUE (org_id, act_number),
    UNIQUE (org_id, operation_id),
    UNIQUE (org_id, subject_id, destroyed_slot),
    FOREIGN KEY (org_id, subject_id) REFERENCES pii_vault_subject (org_id, id) ON DELETE RESTRICT
) STRICT;

CREATE VIEW IF NOT EXISTS pii_destruction_act AS SELECT * FROM pii_vault_destruction_act;

-- Triggers: Subject Legal Hold, Monotonic Retention & Shredding Completeness
CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_subject_no_delete
BEFORE DELETE ON pii_vault_subject
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_PII_SUBJECT_DELETE_FORBIDDEN');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_subject_legal_hold_guard
BEFORE UPDATE ON pii_vault_subject
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN OLD.vault_status = 'CRYPTO_SHREDDED'
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
        WHEN OLD.effective_retain_until IS NOT NULL
         AND (NEW.effective_retain_until IS NULL OR NEW.effective_retain_until < OLD.effective_retain_until)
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
             NOT EXISTS (
                 SELECT 1 FROM pii_vault_key k
                 WHERE k.org_id = OLD.org_id AND k.subject_id = OLD.id
             )
             OR EXISTS (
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
                 SELECT 1
                 FROM pii_vault_destruction_act a
                 JOIN sys_audit_record r
                   ON r.org_id = a.org_id
                  AND r.id = a.journal_audit_record_id
                  AND r.object_id = a.subject_id
                  AND r.action = 'pii.subject.destroyed'
                 WHERE a.org_id = OLD.org_id
                   AND a.subject_id = OLD.id
                   AND a.destroyed_slot = 'ALL_SUBJECT_KEYS'
             )
         )
        THEN RAISE(ABORT, 'ERR_SHREDDING_INCOMPLETE')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_key_no_delete
BEFORE DELETE ON pii_vault_key
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_PII_KEY_DELETE_FORBIDDEN');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_key_no_insert_shredded
BEFORE INSERT ON pii_vault_key
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = NEW.org_id AND s.id = NEW.subject_id AND s.vault_status = 'CRYPTO_SHREDDED'
        )
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_key_legal_hold_guard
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
                  s.active_fz402_hold = 1
                  OR s.litigation_hold = 1
                  OR s.effective_retain_until IS NULL
                  OR date('now') <= s.effective_retain_until
                  OR EXISTS (
                      SELECT 1 FROM pii_vault_retention_hold h
                      WHERE h.org_id = OLD.org_id AND h.subject_id = OLD.subject_id AND h.released_at IS NULL
                  )
              )
        )
        THEN RAISE(ABORT, 'ERR_LEGAL_HOLD_423: ERR_PII_CORE_DEK_PROTECTED_402FZ')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_key_zeroize_cipher_after_destroy
AFTER UPDATE ON pii_vault_key
FOR EACH ROW
WHEN OLD.key_state = 'ACTIVE' AND NEW.key_state = 'DESTROYED'
BEGIN
    UPDATE pii_vault_cipher
    SET ciphertext_blob = NULL, nonce_24b = NULL, updated_at = NEW.destroyed_at
    WHERE org_id = OLD.org_id AND key_id = OLD.id;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_cipher_no_delete
BEFORE DELETE ON pii_vault_cipher
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_PII_CIPHER_DELETE_FORBIDDEN');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_cipher_ins_guard
BEFORE INSERT ON pii_vault_cipher
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = NEW.org_id AND s.id = NEW.subject_id AND s.vault_status = 'CRYPTO_SHREDDED'
        )
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
        WHEN (NEW.ciphertext_blob IS NOT NULL OR NEW.nonce_24b IS NOT NULL)
         AND EXISTS (
            SELECT 1 FROM pii_vault_key k
            WHERE k.org_id = NEW.org_id AND k.id = NEW.key_id AND k.key_state = 'DESTROYED'
        )
        THEN RAISE(ABORT, 'ERR_PII_DEK_TERMINAL_DESTROYED')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_cipher_upd_guard
BEFORE UPDATE ON pii_vault_cipher
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = NEW.org_id AND s.id = NEW.subject_id AND s.vault_status = 'CRYPTO_SHREDDED'
        )
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
        WHEN (NEW.ciphertext_blob IS NOT NULL OR NEW.nonce_24b IS NOT NULL)
         AND EXISTS (
            SELECT 1 FROM pii_vault_key k
            WHERE k.org_id = NEW.org_id AND k.id = NEW.key_id AND k.key_state = 'DESTROYED'
        )
        THEN RAISE(ABORT, 'ERR_PII_DEK_TERMINAL_DESTROYED')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_blind_index_ins_guard
BEFORE INSERT ON pii_vault_blind_index
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = NEW.org_id AND s.id = NEW.subject_id AND s.vault_status = 'CRYPTO_SHREDDED'
        )
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
        WHEN NEW.field_kind IN ('PHONE_E164', 'EMAIL_NORM')
         AND EXISTS (
            SELECT 1 FROM pii_vault_key k
            WHERE k.org_id = NEW.org_id AND k.subject_id = NEW.subject_id
              AND k.key_slot = 'OPT_OPERATIONAL_DEK' AND k.key_state = 'DESTROYED'
        )
        THEN RAISE(ABORT, 'ERR_PII_DEK_TERMINAL_DESTROYED')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_blind_index_upd_guard
BEFORE UPDATE ON pii_vault_blind_index
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = NEW.org_id AND s.id = NEW.subject_id AND s.vault_status = 'CRYPTO_SHREDDED'
        )
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_hold_no_delete
BEFORE DELETE ON pii_vault_retention_hold
FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_RETENTION_HOLD_DELETE_FORBIDDEN');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_hold_ins_guard
BEFORE INSERT ON pii_vault_retention_hold
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_subject s
            WHERE s.org_id = NEW.org_id
              AND s.id = NEW.subject_id
              AND (s.vault_status = 'CRYPTO_SHREDDED' OR s.pending_destruction_slot = 'ALL_SUBJECT_KEYS')
        )
        THEN RAISE(ABORT, 'ERR_PII_ALREADY_SHREDDED')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_pii_hold_no_reopen
BEFORE UPDATE ON pii_vault_retention_hold
FOR EACH ROW
WHEN OLD.released_at IS NOT NULL AND NEW.released_at IS NULL
BEGIN
    SELECT RAISE(ABORT, 'ERR_RETENTION_HOLD_REOPEN_FORBIDDEN');
END;

-- WORM Guard on `pii_vault_destruction_act` (blocks UPDATE, DELETE, AND INSERT OR REPLACE,
-- checks >= 3 years from act's own UTC destruction date, and requires paired sys_audit_record!)
CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_ins_replace_pii_vault_destruction_act
BEFORE INSERT ON pii_vault_destruction_act
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN NEW.created_at <= 0
          OR NEW.retain_act_until < date(NEW.created_at / 1000, 'unixepoch', '+3 years')
        THEN RAISE(ABORT, 'ERR_RKN179_RETENTION_TOO_SHORT')
        WHEN NOT EXISTS (
            SELECT 1 FROM sys_audit_record r
            WHERE r.org_id = NEW.org_id
              AND r.id = NEW.journal_audit_record_id
              AND r.object_id = NEW.subject_id
              AND r.action = 'pii.subject.destroyed'
        )
        THEN RAISE(ABORT, 'ERR_RKN179_JOURNAL_MISSING')
        WHEN EXISTS (
            SELECT 1 FROM pii_vault_destruction_act a
            WHERE a.id = NEW.id
               OR (a.org_id = NEW.org_id AND a.act_number = NEW.act_number)
               OR (a.org_id = NEW.org_id AND a.operation_id = NEW.operation_id)
               OR (a.org_id = NEW.org_id AND a.subject_id = NEW.subject_id AND a.destroyed_slot = NEW.destroyed_slot)
        )
        THEN RAISE(ABORT, 'ERR_WORM_IMMUTABLE: INSERT OR REPLACE on pii_vault_destruction_act is prohibited')
    END;
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_upd_pii_vault_destruction_act
BEFORE UPDATE ON pii_vault_destruction_act
BEGIN
    SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on pii_vault_destruction_act is prohibited');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_del_pii_vault_destruction_act
BEFORE DELETE ON pii_vault_destruction_act
BEGIN
    SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on pii_vault_destruction_act is prohibited');
END;
