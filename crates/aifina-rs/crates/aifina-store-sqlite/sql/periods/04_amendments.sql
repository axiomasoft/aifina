CREATE TRIGGER IF NOT EXISTS period_guard_tax_valuation BEFORE INSERT ON fin_journal_line
WHEN NEW.nu_amount_minor<>0 AND EXISTS (
    SELECT 1 FROM fin_journal_entry e JOIN fin_tax_period_lock t ON t.org_id=e.org_id
    AND t.tax_regime='PROFIT_TAX' AND t.period_id=e.tax_period_nu
    WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND t.lock_status<>'OPEN'
) BEGIN SELECT RAISE(ABORT,'ERR_TAX_PERIOD_CLOSED'); END;
CREATE TRIGGER IF NOT EXISTS period_amendment_source BEFORE INSERT ON fin_tax_amended_delta
WHEN NOT EXISTS (
    SELECT 1 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
    WHERE e.org_id=NEW.org_id AND e.id=NEW.source_entry_id AND e.document_id=NEW.source_document_id
    AND e.posting_period=NEW.detected_posting_period AND e.functional_currency=NEW.currency
) BEGIN SELECT RAISE(ABORT,'ERR_AMENDMENT_SOURCE'); END;
