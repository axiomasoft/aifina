CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_book_seq_uq ON fin_journal_entry(org_id,book_code,sequence);
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_book_request_uq ON fin_journal_entry(org_id,book_code,idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_full_storno_once_uq ON fin_journal_entry(org_id,book_code,reversal_of_id) WHERE entry_kind='storno' AND storno_scope='full';
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_group_book_uq ON fin_journal_entry(org_id,posting_group_id,book_code);
CREATE UNIQUE INDEX IF NOT EXISTS fin_line_reversal_uq ON fin_journal_line(org_id,entry_id,storno_of_line_id) WHERE storno_of_line_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS fin_journal_pair_uq ON fin_journal_corr_pair(org_id,entry_id,debit_line_no,credit_line_no);
DROP TRIGGER IF EXISTS journal_period_epoch;
CREATE TRIGGER journal_period_epoch BEFORE UPDATE ON fin_period_lock FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_SEALED_BFO_IMMUTABLE') WHERE OLD.lock_status='BFO_APPROVED_SEALED';
SELECT RAISE(ABORT,'ERR_PERIOD_EPOCH') WHERE NEW.lock_epoch <= OLD.lock_epoch;
END;
DROP TRIGGER IF EXISTS journal_tax_lock;
CREATE TRIGGER journal_tax_lock BEFORE UPDATE ON fin_tax_period_lock FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_TAX_LOCK_IMMUTABLE') WHERE NEW.lock_epoch<=OLD.lock_epoch OR (OLD.lock_status<>'OPEN' AND
    (OLD.lock_status<>'DECLARATION_FILED' OR NEW.lock_status<>'CAMERAL_CLOSED_SEALED'
     OR NEW.org_id IS NOT OLD.org_id OR NEW.tax_regime IS NOT OLD.tax_regime OR NEW.period_id IS NOT OLD.period_id OR NEW.filing_unit_id IS NOT OLD.filing_unit_id OR NEW.pack_sha256 IS NOT OLD.pack_sha256 OR NEW.rule_snapshot_hash IS NOT OLD.rule_snapshot_hash));
END;
DROP TRIGGER IF EXISTS journal_tax_evidence;
CREATE TRIGGER journal_tax_evidence BEFORE INSERT ON fin_tax_period_lock FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_TAX_EVIDENCE') WHERE NEW.lock_status<>'OPEN' AND (NEW.filing_unit_id IS NULL OR NEW.pack_sha256 IS NULL OR NEW.rule_snapshot_hash IS NULL);
END;
DROP TRIGGER IF EXISTS journal_tax_evidence_update;
CREATE TRIGGER journal_tax_evidence_update BEFORE UPDATE ON fin_tax_period_lock FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_TAX_EVIDENCE') WHERE NEW.lock_status<>'OPEN' AND (NEW.filing_unit_id IS NULL OR NEW.pack_sha256 IS NULL OR NEW.rule_snapshot_hash IS NULL);
END;
DROP TRIGGER IF EXISTS journal_entry_guard;
CREATE TRIGGER journal_entry_guard BEFORE INSERT ON fin_journal_entry FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_JOURNAL_HEADER') WHERE NEW.id NOT LIKE 'jrn\_%' ESCAPE '\' OR NEW.posting_group_id IS NULL OR NEW.recon_bridge_code IS NULL
 OR NEW.sequence IS NULL OR NEW.sequence<1 OR NEW.economic_date IS NULL OR NEW.doc_signed_on IS NULL OR NEW.request_hash IS NULL OR NEW.group_count IS NULL OR NEW.exact_emissions IS NULL
 OR (NEW.recon_bridge_code='VAT_EXTRACTION_BRIDGE' AND NEW.vat_period IS NULL)
 OR ((NEW.vat_period IS NULL)<>(NEW.vat_sheet_kind IS NULL))
 OR NEW.book_code NOT IN ('RSBU','MGMT','MGMT_ELIM') OR NEW.posting_period<>substr(NEW.occurred_on,1,7)
 OR NOT EXISTS(SELECT 1 FROM fin_posting_group g WHERE g.org_id=NEW.org_id AND g.id=NEW.posting_group_id AND g.recon_bridge_code=NEW.recon_bridge_code AND g.is_sensitive_entry=NEW.is_sensitive_entry AND g.direction_id IS NEW.direction_id)
 OR EXISTS(SELECT 1 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id WHERE e.org_id=NEW.org_id AND e.posting_group_id=NEW.posting_group_id);
SELECT RAISE(ABORT,'ERR_REVERSAL_MODE') WHERE NEW.entry_kind NOT IN ('regular','storno','settlement_clearing','settlement_reclass','fx_revaluation','cost_adjustment','month_close','year_reformation','opening_balance','vgo_elimination')
 OR (NEW.entry_kind='storno')<>(NEW.reversal_of_id IS NOT NULL)
 OR (NEW.entry_kind='storno')<>(NEW.storno_scope IS NOT NULL)
 OR (NEW.entry_kind='storno')<>(NEW.storno_mode IS NOT NULL)
 OR NEW.is_red_storno<>coalesce(NEW.storno_mode='red_negative',FALSE);
INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
VALUES(NEW.org_id,NEW.book_code,NEW.posting_period,'OPEN',1,NEW.posted_by,NEW.created_at) ON CONFLICT DO NOTHING;

SELECT RAISE(ABORT,'ERR_PERIOD_CLOSED') WHERE EXISTS(SELECT 1 FROM fin_period_lock WHERE org_id=NEW.org_id AND book_code=NEW.book_code AND period_id=NEW.posting_period AND (lock_status IN ('HARD_CLOSED','BFO_APPROVED_SEALED') OR (lock_status='SOFT_CLOSED' AND NOT EXISTS(SELECT 1 FROM fin_soft_post_admission a WHERE a.org_id=NEW.org_id AND a.entry_id=NEW.id AND a.actor_id=NEW.posted_by AND a.period_id=NEW.posting_period AND a.book_code=NEW.book_code AND a.lock_epoch=fin_period_lock.lock_epoch AND a.close_run_id IS NEW.close_run_id))));
INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch) SELECT NEW.org_id,'PROFIT_TAX',NEW.tax_period_nu,'OPEN',1 WHERE NEW.tax_period_nu IS NOT NULL ON CONFLICT DO NOTHING;
INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch) SELECT NEW.org_id,'VAT',NEW.vat_period,'OPEN',1 WHERE NEW.vat_period IS NOT NULL ON CONFLICT DO NOTHING;

SELECT RAISE(ABORT,'ERR_TAX_PERIOD_CLOSED') WHERE NEW.vat_sheet_kind='main' AND EXISTS(SELECT 1 FROM fin_tax_period_lock WHERE org_id=NEW.org_id AND tax_regime='VAT' AND period_id=NEW.vat_period AND lock_status<>'OPEN');
END;

CREATE TRIGGER IF NOT EXISTS journal_anchor AFTER INSERT ON fin_posting_group BEGIN
    INSERT INTO fin_group_anchor(org_id,entry_id,posting_group_id) VALUES(NEW.org_id,NEW.entry_id,NEW.id);
END;

CREATE TRIGGER IF NOT EXISTS journal_tax_lock_delete BEFORE DELETE ON fin_tax_period_lock BEGIN SELECT RAISE(ABORT,'ERR_TAX_LOCK_IMMUTABLE'); END;
DROP TRIGGER IF EXISTS journal_period_lock_delete;
CREATE TRIGGER journal_period_lock_delete BEFORE DELETE ON fin_period_lock BEGIN
SELECT RAISE(ABORT,'ERR_SEALED_BFO_IMMUTABLE') WHERE OLD.lock_status='BFO_APPROVED_SEALED';
SELECT RAISE(ABORT,'ERR_PERIOD_EPOCH'); END;
