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
