CREATE OR REPLACE FUNCTION axioma.guard_tax_valuation() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
    IF NEW.nu_amount_minor<>0 AND EXISTS (
        SELECT 1 FROM fin_journal_entry e JOIN fin_tax_period_lock t ON t.org_id=e.org_id
        AND t.tax_regime='PROFIT_TAX' AND t.period_id=e.tax_period_nu
        WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND t.lock_status<>'OPEN'
    ) THEN RAISE EXCEPTION 'ERR_TAX_PERIOD_CLOSED'; END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.guard_tax_valuation() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_tax_valuation() FROM PUBLIC;
DROP TRIGGER IF EXISTS period_guard_tax_valuation ON fin_journal_line;
CREATE TRIGGER period_guard_tax_valuation BEFORE INSERT ON fin_journal_line FOR EACH ROW EXECUTE FUNCTION axioma.guard_tax_valuation();
CREATE OR REPLACE FUNCTION axioma.guard_amendment_source() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
        WHERE e.org_id=NEW.org_id AND e.id=NEW.source_entry_id AND e.document_id=NEW.source_document_id
        AND e.posting_period=NEW.detected_posting_period AND e.functional_currency=NEW.currency
    ) THEN RAISE EXCEPTION 'ERR_AMENDMENT_SOURCE'; END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.guard_amendment_source() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_amendment_source() FROM PUBLIC;
DROP TRIGGER IF EXISTS period_amendment_source ON fin_tax_amended_delta;
CREATE TRIGGER period_amendment_source BEFORE INSERT ON fin_tax_amended_delta FOR EACH ROW EXECUTE FUNCTION axioma.guard_amendment_source();
