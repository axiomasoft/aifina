CREATE OR REPLACE FUNCTION axioma.journal_line_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF NOT EXISTS(SELECT 1 FROM fin_journal_entry e WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code AND e.is_red_storno=NEW.is_red_storno AND e.is_sensitive_entry=NEW.is_sensitive_entry AND e.recon_bridge_code=NEW.recon_bridge_code AND (e.reversal_of_id IS NULL)=(NEW.storno_of_line_id IS NULL)) THEN RAISE EXCEPTION 'ERR_JOURNAL_LINE_HEADER' USING ERRCODE='23514'; END IF;
IF EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id) THEN RAISE EXCEPTION 'ERR_ENTRY_ALREADY_SEALED' USING ERRCODE='23514'; END IF;
IF (NEW.amount_minor=0 AND NEW.base_amount_minor=0 AND NEW.nu_amount_minor=0 AND NEW.qty_micro=0) OR ((NEW.is_red_storno AND NEW.amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.amount_minor<0) OR (NEW.is_red_storno AND NEW.base_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.base_amount_minor<0) OR (NEW.is_red_storno AND NEW.nu_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.nu_amount_minor<0) OR (NEW.is_red_storno AND NEW.qty_micro>0) OR (NOT NEW.is_red_storno AND NEW.qty_micro<0)) THEN RAISE EXCEPTION 'ERR_JOURNAL_SIGN' USING ERRCODE='23514'; END IF;
IF NOT EXISTS(SELECT 1 FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id JOIN fin_journal_entry e ON e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
 WHERE v.org_id=NEW.org_id AND v.id=NEW.account_version_id AND v.is_postable AND a.book_scope IN ('SHARED',NEW.book_code)
 AND (NEW.storno_of_line_id IS NOT NULL OR (v.valid_from<=e.occurred_on AND (v.valid_to IS NULL OR v.valid_to>e.occurred_on) AND v.recorded_at<=e.posted_at AND (v.superseded_at IS NULL OR v.superseded_at>e.posted_at)))) THEN RAISE EXCEPTION 'ERR_ACCOUNT_VERSION_MISSING' USING ERRCODE='23514'; END IF;
IF NEW.nu_amount_minor<>0 AND (NEW.book_code<>'RSBU' OR NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.tax_period_nu IS NOT NULL) OR NOT EXISTS(SELECT 1 FROM fin_account_version WHERE org_id=NEW.org_id AND id=NEW.account_version_id AND is_tax_tracked_nu)) THEN RAISE EXCEPTION 'ERR_NU_NOT_TRACKED_ON_ACCOUNT' USING ERRCODE='23514'; END IF;
IF NOT NEW.is_sensitive_entry AND EXISTS(SELECT 1 FROM ref_article WHERE org_id=NEW.org_id AND id=NEW.article_id AND is_sensitive) THEN RAISE EXCEPTION 'ERR_SENSITIVE_ASYMMETRY' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_line_guard() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_line_guard() FROM PUBLIC;
DROP TRIGGER IF EXISTS journal_line_guard ON fin_journal_line;
CREATE TRIGGER journal_line_guard BEFORE INSERT ON fin_journal_line FOR EACH ROW EXECUTE FUNCTION axioma.journal_line_guard();
CREATE OR REPLACE FUNCTION axioma.journal_pair_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
BEGIN
IF EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id) THEN RAISE EXCEPTION 'ERR_ENTRY_ALREADY_SEALED' USING ERRCODE='23514'; END IF;
IF NOT EXISTS(SELECT 1 FROM fin_journal_line d JOIN fin_journal_line c ON c.org_id=d.org_id AND c.entry_id=d.entry_id
 JOIN fin_account_version dv ON dv.org_id=d.org_id AND dv.id=d.account_version_id JOIN fin_account_version cv ON cv.org_id=c.org_id AND cv.id=c.account_version_id
 WHERE d.org_id=NEW.org_id AND d.entry_id=NEW.entry_id AND d.book_code=NEW.book_code AND c.book_code=NEW.book_code
 AND d.line_no=NEW.debit_line_no AND c.line_no=NEW.credit_line_no AND d.side='debit' AND c.side='credit' AND d.account_version_id=NEW.debit_account_ver_id AND c.account_version_id=NEW.credit_account_ver_id
 AND d.is_sensitive_entry=NEW.is_sensitive_entry AND c.is_sensitive_entry=NEW.is_sensitive_entry AND dv.account_class=cv.account_class
 AND ((d.is_red_storno AND NEW.base_amount_minor<=0 AND NEW.nu_amount_minor<=0) OR (NOT d.is_red_storno AND NEW.base_amount_minor>=0 AND NEW.nu_amount_minor>=0))) THEN RAISE EXCEPTION 'ERR_CORR_PAIR_ENDPOINT' USING ERRCODE='23514'; END IF;
RETURN NEW;
END $$;
ALTER FUNCTION axioma.journal_pair_guard() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.journal_pair_guard() FROM PUBLIC;
DROP TRIGGER IF EXISTS journal_pair_guard ON fin_journal_corr_pair;
CREATE TRIGGER journal_pair_guard BEFORE INSERT ON fin_journal_corr_pair FOR EACH ROW EXECUTE FUNCTION axioma.journal_pair_guard();
CREATE OR REPLACE VIEW fin_posting_line WITH (security_invoker=true) AS SELECT * FROM fin_journal_line;
GRANT SELECT, INSERT ON fin_posting_line TO axioma_app;
