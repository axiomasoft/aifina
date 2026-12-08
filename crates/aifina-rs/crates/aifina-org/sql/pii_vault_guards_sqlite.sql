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
