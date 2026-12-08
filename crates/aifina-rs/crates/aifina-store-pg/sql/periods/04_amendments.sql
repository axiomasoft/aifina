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
CREATE OR REPLACE FUNCTION axioma.record_tax_amended_delta(
    delta_id text,doc_id text,entry_id text,err_year bigint,detected_period text,tax_code_arg text,
    curr text,base_minor bigint,r_num bigint,r_den bigint,r_bps bigint,tax_minor bigint,
    restatement_year bigint,pack_hash text,rule_hash text,now_ms bigint,source_line bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE org text := current_setting('axioma.org_id');
BEGIN
    IF current_setting('axioma.visible_direction_ids')<>'*' THEN RAISE EXCEPTION 'ERR_PERIOD_AUTHORITY'; END IF;
    INSERT INTO public.fin_tax_amended_delta(
        org_id,id,source_document_id,source_entry_id,err_fiscal_year,detected_posting_period,tax_code,
        currency,base_delta_minor,err_year_rate_num,err_year_rate_den,err_year_tax_rate_bps,
        tax_delta_minor,amended_status,retro_bfo_restatement_year,pack_sha256,rule_snapshot_hash,created_at_ms,source_line_no)
    VALUES(org,delta_id,doc_id,entry_id,err_year,detected_period,tax_code_arg,curr,base_minor,
        r_num,r_den,r_bps,tax_minor,'PENDING_AMENDED_RETURN',restatement_year,pack_hash,rule_hash,now_ms,source_line);
END $$;
ALTER FUNCTION axioma.record_tax_amended_delta(text,text,text,bigint,text,text,text,bigint,bigint,bigint,bigint,bigint,bigint,text,text,bigint,bigint) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.record_tax_amended_delta(text,text,text,bigint,text,text,text,bigint,bigint,bigint,bigint,bigint,bigint,text,text,bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.record_tax_amended_delta(text,text,text,bigint,text,text,text,bigint,bigint,bigint,bigint,bigint,bigint,text,text,bigint,bigint) TO axioma_app;
CREATE OR REPLACE FUNCTION axioma.link_tax_amended_snapshot(
    link_id text,delta_id text,filing_unit text,pack_hash text,rule_hash text,now_ms bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
DECLARE org text := current_setting('axioma.org_id');
BEGIN
    IF current_setting('axioma.visible_direction_ids')<>'*' THEN RAISE EXCEPTION 'ERR_PERIOD_AUTHORITY'; END IF;
    INSERT INTO public.fin_tax_amended_snapshot_link(
        org_id,id,amended_delta_id,filing_unit_id,pack_sha256,rule_snapshot_hash,linked_at_ms)
    VALUES(org,link_id,delta_id,filing_unit,pack_hash,rule_hash,now_ms);
END $$;
ALTER FUNCTION axioma.link_tax_amended_snapshot(text,text,text,text,text,bigint) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.link_tax_amended_snapshot(text,text,text,text,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.link_tax_amended_snapshot(text,text,text,text,text,bigint) TO axioma_app;
CREATE OR REPLACE FUNCTION axioma.guard_vat_register() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
    IF NEW.vat_sheet_kind='main' AND EXISTS (
        SELECT 1 FROM fin_tax_period_lock t WHERE t.org_id=NEW.org_id AND t.tax_regime='VAT'
        AND t.period_id=NEW.vat_period AND t.lock_status<>'OPEN'
    ) THEN RAISE EXCEPTION 'ERR_VAT_MAIN_PERIOD_FILED' USING ERRCODE='23514'; END IF;
    IF NEW.vat_sheet_kind='additional_sheet' AND EXISTS (
        SELECT 1 FROM fin_tax_period_lock t WHERE t.org_id=NEW.org_id AND t.tax_regime='VAT'
        AND t.period_id=NEW.vat_period AND t.lock_status<>'OPEN'
        AND t.filing_unit_id IS DISTINCT FROM NEW.snapshot_filing_unit_id
    ) THEN RAISE EXCEPTION 'ERR_VAT_SNAPSHOT_MISMATCH' USING ERRCODE='23514'; END IF;
    IF NEW.adjustment_kind='agreed_change_ukd' AND NOT EXISTS (
        SELECT 1 FROM fin_vat_buyer_consent c WHERE c.org_id=NEW.org_id
        AND c.id=NEW.buyer_consent_id AND c.adjustment_document_id=NEW.source_document_id
    ) THEN RAISE EXCEPTION 'ERR_VAT_CONSENT_REQUIRED' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END $$;
ALTER FUNCTION axioma.guard_vat_register() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.guard_vat_register() FROM PUBLIC;
DROP TRIGGER IF EXISTS period_guard_vat_register ON fin_vat_register_entry;
CREATE TRIGGER period_guard_vat_register BEFORE INSERT ON fin_vat_register_entry FOR EACH ROW EXECUTE FUNCTION axioma.guard_vat_register();
