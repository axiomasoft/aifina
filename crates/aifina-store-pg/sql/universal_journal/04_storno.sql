REVOKE INSERT,UPDATE,DELETE ON fin_storno_ceiling FROM axioma_app;
CREATE OR REPLACE FUNCTION axioma.journal_consume_ceiling() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF NEW.storno_of_line_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM fin_journal_line o JOIN fin_entry_seal s ON s.org_id=o.org_id AND s.entry_id=o.entry_id JOIN fin_journal_entry e ON e.org_id=o.org_id AND e.id=NEW.entry_id AND e.reversal_of_id=o.entry_id
 WHERE o.org_id=NEW.org_id AND o.id=NEW.storno_of_line_id AND o.storno_of_line_id IS NULL AND (o.side=NEW.side)=NEW.is_red_storno
 AND o.account_version_id IS NOT DISTINCT FROM NEW.account_version_id
 AND o.currency IS NOT DISTINCT FROM NEW.currency
 AND o.book_code IS NOT DISTINCT FROM NEW.book_code
 AND o.party_id IS NOT DISTINCT FROM NEW.party_id
 AND o.contract_id IS NOT DISTINCT FROM NEW.contract_id
 AND o.article_id IS NOT DISTINCT FROM NEW.article_id
 AND o.direction_id IS NOT DISTINCT FROM NEW.direction_id
 AND o.dimension_set_id IS NOT DISTINCT FROM NEW.dimension_set_id
 AND o.open_item_id IS NOT DISTINCT FROM NEW.open_item_id
 AND o.pbu18_origin IS NOT DISTINCT FROM NEW.pbu18_origin
 AND o.tax_diff_code IS NOT DISTINCT FROM NEW.tax_diff_code
 AND o.tax_calculation_id IS NOT DISTINCT FROM NEW.tax_calculation_id
 AND o.is_sensitive_entry IS NOT DISTINCT FROM NEW.is_sensitive_entry) THEN RAISE EXCEPTION 'ERR_STORNO_ANALYTIC_MISMATCH' USING ERRCODE='23514'; END IF;
INSERT INTO fin_storno_ceiling(org_id,orig_line_id,book_code,cum_amount_minor,cum_base_minor,cum_nu_minor,cum_qty_micro,updated_at)
 SELECT NEW.org_id,NEW.storno_of_line_id,NEW.book_code,abs(NEW.amount_minor),abs(NEW.base_amount_minor),abs(NEW.nu_amount_minor),abs(NEW.qty_micro),NEW.created_at WHERE NEW.storno_of_line_id IS NOT NULL
 ON CONFLICT(org_id,orig_line_id) DO UPDATE SET cum_amount_minor=fin_storno_ceiling.cum_amount_minor+excluded.cum_amount_minor,
 cum_base_minor=fin_storno_ceiling.cum_base_minor+excluded.cum_base_minor,
 cum_nu_minor=fin_storno_ceiling.cum_nu_minor+excluded.cum_nu_minor,
 cum_qty_micro=fin_storno_ceiling.cum_qty_micro+excluded.cum_qty_micro,updated_at=excluded.updated_at;
IF EXISTS(SELECT 1 FROM fin_storno_ceiling c JOIN fin_journal_line o ON o.org_id=c.org_id AND o.id=c.orig_line_id WHERE c.org_id=NEW.org_id AND c.orig_line_id=NEW.storno_of_line_id AND (c.cum_amount_minor>o.amount_minor OR c.cum_base_minor>o.base_amount_minor OR c.cum_nu_minor>o.nu_amount_minor OR c.cum_qty_micro>o.qty_micro)) THEN RAISE EXCEPTION 'I3_STORNO_OVERFLOW' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_consume_ceiling() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_consume_ceiling() FROM PUBLIC;
DROP TRIGGER IF EXISTS journal_consume_ceiling ON fin_journal_line;
CREATE TRIGGER journal_consume_ceiling AFTER INSERT ON fin_journal_line FOR EACH ROW EXECUTE FUNCTION axioma.journal_consume_ceiling();
