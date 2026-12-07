CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_book_seq_uq ON fin_journal_entry(org_id,book_code,sequence);
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_book_request_uq ON fin_journal_entry(org_id,book_code,idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_full_storno_once_uq ON fin_journal_entry(org_id,book_code,reversal_of_id) WHERE entry_kind='storno' AND storno_scope='full';
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_group_book_uq ON fin_journal_entry(org_id,posting_group_id,book_code);
CREATE UNIQUE INDEX IF NOT EXISTS fin_line_reversal_uq ON fin_journal_line(org_id,entry_id,storno_of_line_id) WHERE storno_of_line_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS fin_journal_pair_uq ON fin_journal_corr_pair(org_id,entry_id,debit_line_no,credit_line_no);
CREATE OR REPLACE FUNCTION axioma.journal_period_epoch() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF OLD.lock_status='BFO_APPROVED_SEALED' THEN RAISE EXCEPTION 'ERR_SEALED_BFO_IMMUTABLE' USING ERRCODE='23514'; END IF;
IF TG_OP='DELETE' THEN RAISE EXCEPTION 'ERR_PERIOD_EPOCH' USING ERRCODE='23514'; END IF;
IF NEW.lock_epoch <= OLD.lock_epoch THEN RAISE EXCEPTION 'ERR_PERIOD_EPOCH' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_period_epoch() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_period_epoch() FROM PUBLIC;
DROP TRIGGER IF EXISTS journal_period_epoch ON fin_period_lock;
CREATE TRIGGER journal_period_epoch BEFORE UPDATE OR DELETE ON fin_period_lock FOR EACH ROW EXECUTE FUNCTION axioma.journal_period_epoch();
CREATE OR REPLACE FUNCTION axioma.journal_tax_lock() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF TG_OP='DELETE' THEN RAISE EXCEPTION 'ERR_TAX_LOCK_IMMUTABLE' USING ERRCODE='23514'; END IF;
IF NEW.lock_epoch<=OLD.lock_epoch OR (OLD.lock_status<>'OPEN' AND
    (OLD.lock_status<>'DECLARATION_FILED' OR NEW.lock_status<>'CAMERAL_CLOSED_SEALED'
     OR NEW.org_id IS DISTINCT FROM OLD.org_id OR NEW.tax_regime IS DISTINCT FROM OLD.tax_regime OR NEW.period_id IS DISTINCT FROM OLD.period_id OR NEW.filing_unit_id IS DISTINCT FROM OLD.filing_unit_id OR NEW.pack_sha256 IS DISTINCT FROM OLD.pack_sha256 OR NEW.rule_snapshot_hash IS DISTINCT FROM OLD.rule_snapshot_hash)) THEN RAISE EXCEPTION 'ERR_TAX_LOCK_IMMUTABLE' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_tax_lock() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_tax_lock() FROM PUBLIC;
DROP TRIGGER IF EXISTS journal_tax_lock ON fin_tax_period_lock;
CREATE TRIGGER journal_tax_lock BEFORE UPDATE OR DELETE ON fin_tax_period_lock FOR EACH ROW EXECUTE FUNCTION axioma.journal_tax_lock();
CREATE OR REPLACE FUNCTION axioma.journal_tax_evidence() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF NEW.lock_status<>'OPEN' AND (NEW.filing_unit_id IS NULL OR NEW.pack_sha256 IS NULL OR NEW.rule_snapshot_hash IS NULL) THEN RAISE EXCEPTION 'ERR_TAX_EVIDENCE' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_tax_evidence() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_tax_evidence() FROM PUBLIC;
DROP TRIGGER IF EXISTS journal_tax_evidence ON fin_tax_period_lock;
CREATE TRIGGER journal_tax_evidence BEFORE INSERT OR UPDATE ON fin_tax_period_lock FOR EACH ROW EXECUTE FUNCTION axioma.journal_tax_evidence();
CREATE OR REPLACE FUNCTION axioma.journal_entry_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF NEW.id NOT LIKE 'jrn\_%' ESCAPE '\' OR NEW.posting_group_id IS NULL OR NEW.recon_bridge_code IS NULL
 OR NEW.sequence IS NULL OR NEW.sequence<1 OR NEW.economic_date IS NULL OR NEW.doc_signed_on IS NULL OR NEW.request_hash IS NULL OR NEW.group_count IS NULL OR NEW.exact_emissions IS NULL
 OR (NEW.recon_bridge_code='VAT_EXTRACTION_BRIDGE' AND NEW.vat_period IS NULL)
 OR ((NEW.vat_period IS NULL)<>(NEW.vat_sheet_kind IS NULL))
 OR NEW.book_code NOT IN ('RSBU','MGMT','MGMT_ELIM') OR NEW.posting_period<>substr(NEW.occurred_on,1,7)
 OR NOT EXISTS(SELECT 1 FROM fin_posting_group g WHERE g.org_id=NEW.org_id AND g.id=NEW.posting_group_id AND g.recon_bridge_code=NEW.recon_bridge_code AND g.is_sensitive_entry=NEW.is_sensitive_entry AND g.direction_id IS NOT DISTINCT FROM NEW.direction_id)
 OR EXISTS(SELECT 1 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id WHERE e.org_id=NEW.org_id AND e.posting_group_id=NEW.posting_group_id) THEN RAISE EXCEPTION 'ERR_JOURNAL_HEADER' USING ERRCODE='23514'; END IF;
IF NEW.entry_kind NOT IN ('regular','storno','settlement_clearing','settlement_reclass','fx_revaluation','cost_adjustment','month_close','year_reformation','opening_balance','vgo_elimination')
 OR (NEW.entry_kind='storno')<>(NEW.reversal_of_id IS NOT NULL)
 OR (NEW.entry_kind='storno')<>(NEW.storno_scope IS NOT NULL)
 OR (NEW.entry_kind='storno')<>(NEW.storno_mode IS NOT NULL)
 OR NEW.is_red_storno<>coalesce(NEW.storno_mode='red_negative',FALSE) THEN RAISE EXCEPTION 'ERR_REVERSAL_MODE' USING ERRCODE='23514'; END IF;
-- Readers can seal concurrently once projections exist. Creators and closers are exclusive.
PERFORM CASE WHEN EXISTS (SELECT 1 FROM fin_period_lock l WHERE l.org_id=NEW.org_id
                            AND l.book_code=split_part(k,':',1) AND l.period_id=split_part(k,':',2))
               OR EXISTS (SELECT 1 FROM fin_tax_period_lock t WHERE t.org_id=NEW.org_id
                            AND t.tax_regime=split_part(k,':',1) AND t.period_id=split_part(k,':',2))
             THEN pg_advisory_xact_lock_shared(hashtextextended(NEW.org_id||':period:'||k,0))
             ELSE pg_advisory_xact_lock(hashtextextended(NEW.org_id||':period:'||k,0)) END
FROM (
    SELECT (e->>'bookCode')||':'||substr(coalesce(e->>'occurredOn', g.payload::jsonb->'posting'->>'occurredOn'),1,7) AS k
    FROM fin_posting_group g CROSS JOIN LATERAL jsonb_array_elements(g.payload::jsonb->'posting'->'entries') e
    WHERE g.org_id=NEW.org_id AND g.id=NEW.posting_group_id
    UNION SELECT 'VAT:'||NEW.vat_period WHERE NEW.vat_period IS NOT NULL
    UNION SELECT 'PROFIT_TAX:'||NEW.tax_period_nu WHERE NEW.tax_period_nu IS NOT NULL
) period_keys ORDER BY k COLLATE "C";
INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
VALUES(NEW.org_id,NEW.book_code,NEW.posting_period,'OPEN',1,NEW.posted_by,NEW.created_at) ON CONFLICT DO NOTHING;
PERFORM 1 FROM fin_period_lock WHERE org_id=NEW.org_id AND book_code=NEW.book_code AND period_id=NEW.posting_period FOR SHARE;
IF EXISTS(SELECT 1 FROM fin_period_lock WHERE org_id=NEW.org_id AND book_code=NEW.book_code AND period_id=NEW.posting_period AND (lock_status IN ('HARD_CLOSED','BFO_APPROVED_SEALED') OR (lock_status='SOFT_CLOSED' AND NOT EXISTS(SELECT 1 FROM fin_soft_post_admission a WHERE a.org_id=NEW.org_id AND a.entry_id=NEW.id AND a.actor_id=NEW.posted_by AND a.period_id=NEW.posting_period AND a.book_code=NEW.book_code AND a.lock_epoch=fin_period_lock.lock_epoch AND a.close_run_id IS NOT DISTINCT FROM NEW.close_run_id)))) THEN RAISE EXCEPTION 'ERR_PERIOD_CLOSED' USING ERRCODE='23514'; END IF;
INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch) SELECT NEW.org_id,'PROFIT_TAX',NEW.tax_period_nu,'OPEN',1 WHERE NEW.tax_period_nu IS NOT NULL ON CONFLICT DO NOTHING;
INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch) SELECT NEW.org_id,'VAT',NEW.vat_period,'OPEN',1 WHERE NEW.vat_period IS NOT NULL ON CONFLICT DO NOTHING;
PERFORM 1 FROM fin_tax_period_lock WHERE org_id=NEW.org_id AND ((tax_regime='VAT' AND period_id=NEW.vat_period) OR (tax_regime='PROFIT_TAX' AND period_id=NEW.tax_period_nu)) ORDER BY tax_regime,period_id FOR SHARE;
IF NEW.vat_sheet_kind='main' AND EXISTS(SELECT 1 FROM fin_tax_period_lock WHERE org_id=NEW.org_id AND tax_regime='VAT' AND period_id=NEW.vat_period AND lock_status<>'OPEN') THEN RAISE EXCEPTION 'ERR_TAX_PERIOD_CLOSED' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_entry_guard() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_entry_guard() FROM PUBLIC;
DROP TRIGGER IF EXISTS journal_entry_guard ON fin_journal_entry;
CREATE TRIGGER journal_entry_guard BEFORE INSERT ON fin_journal_entry FOR EACH ROW EXECUTE FUNCTION axioma.journal_entry_guard();

CREATE OR REPLACE FUNCTION axioma.journal_anchor() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
    INSERT INTO fin_group_anchor(org_id,entry_id,posting_group_id) VALUES(NEW.org_id,NEW.entry_id,NEW.id);
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_anchor() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_anchor() FROM PUBLIC;
REVOKE INSERT ON fin_group_anchor FROM axioma_app;
GRANT INSERT ON fin_group_anchor TO axioma_ledger_guard;
DROP TRIGGER IF EXISTS journal_anchor ON fin_posting_group;
CREATE TRIGGER journal_anchor AFTER INSERT ON fin_posting_group FOR EACH ROW EXECUTE FUNCTION axioma.journal_anchor();

REVOKE INSERT,UPDATE,DELETE ON fin_tax_period_lock,fin_soft_post_admission FROM axioma_app;
GRANT INSERT,UPDATE ON fin_period_lock,fin_tax_period_lock TO axioma_ledger_guard;
GRANT INSERT ON fin_soft_post_admission TO axioma_ledger_guard;

-- Register operations use their existing admission path on the shared lock relation.
DROP POLICY IF EXISTS register_period_insert ON fin_period_lock;
CREATE POLICY register_period_insert ON fin_period_lock AS RESTRICTIVE FOR INSERT TO axioma_app WITH CHECK (book_code='REGISTER');
DROP POLICY IF EXISTS register_period_update ON fin_period_lock;
CREATE POLICY register_period_update ON fin_period_lock AS RESTRICTIVE FOR UPDATE TO axioma_app USING (book_code='REGISTER') WITH CHECK (book_code='REGISTER');
