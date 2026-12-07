CREATE TRIGGER IF NOT EXISTS journal_line_guard BEFORE INSERT ON fin_journal_line FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_JOURNAL_LINE_HEADER') WHERE NOT EXISTS(SELECT 1 FROM fin_journal_entry e WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code AND e.is_red_storno=NEW.is_red_storno AND e.is_sensitive_entry=NEW.is_sensitive_entry AND e.recon_bridge_code=NEW.recon_bridge_code AND (e.reversal_of_id IS NULL)=(NEW.storno_of_line_id IS NULL));
SELECT RAISE(ABORT,'ERR_ENTRY_ALREADY_SEALED') WHERE EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id);
SELECT RAISE(ABORT,'ERR_JOURNAL_SIGN') WHERE (NEW.amount_minor=0 AND NEW.base_amount_minor=0 AND NEW.nu_amount_minor=0 AND NEW.qty_micro=0) OR ((NEW.is_red_storno AND NEW.amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.amount_minor<0) OR (NEW.is_red_storno AND NEW.base_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.base_amount_minor<0) OR (NEW.is_red_storno AND NEW.nu_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.nu_amount_minor<0) OR (NEW.is_red_storno AND NEW.qty_micro>0) OR (NOT NEW.is_red_storno AND NEW.qty_micro<0));
SELECT RAISE(ABORT,'ERR_ACCOUNT_VERSION_MISSING') WHERE NOT EXISTS(SELECT 1 FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id JOIN fin_journal_entry e ON e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
 WHERE v.org_id=NEW.org_id AND v.id=NEW.account_version_id AND v.is_postable AND a.book_scope IN ('SHARED',NEW.book_code)
 AND (NEW.storno_of_line_id IS NOT NULL OR (v.valid_from<=e.occurred_on AND (v.valid_to IS NULL OR v.valid_to>e.occurred_on) AND v.recorded_at<=e.posted_at AND (v.superseded_at IS NULL OR v.superseded_at>e.posted_at))));
SELECT RAISE(ABORT,'ERR_NU_NOT_TRACKED_ON_ACCOUNT') WHERE NEW.nu_amount_minor<>0 AND (NEW.book_code<>'RSBU' OR NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.tax_period_nu IS NOT NULL) OR NOT EXISTS(SELECT 1 FROM fin_account_version WHERE org_id=NEW.org_id AND id=NEW.account_version_id AND is_tax_tracked_nu));
SELECT RAISE(ABORT,'ERR_SENSITIVE_ASYMMETRY') WHERE NOT NEW.is_sensitive_entry AND EXISTS(SELECT 1 FROM ref_article WHERE org_id=NEW.org_id AND id=NEW.article_id AND is_sensitive);
END;
CREATE TRIGGER IF NOT EXISTS journal_pair_guard BEFORE INSERT ON fin_journal_corr_pair FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_ENTRY_ALREADY_SEALED') WHERE EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id);
SELECT RAISE(ABORT,'ERR_CORR_PAIR_ENDPOINT') WHERE NOT EXISTS(SELECT 1 FROM fin_journal_line d JOIN fin_journal_line c ON c.org_id=d.org_id AND c.entry_id=d.entry_id
 JOIN fin_account_version dv ON dv.org_id=d.org_id AND dv.id=d.account_version_id JOIN fin_account_version cv ON cv.org_id=c.org_id AND cv.id=c.account_version_id
 WHERE d.org_id=NEW.org_id AND d.entry_id=NEW.entry_id AND d.book_code=NEW.book_code AND c.book_code=NEW.book_code
 AND d.line_no=NEW.debit_line_no AND c.line_no=NEW.credit_line_no AND d.side='debit' AND c.side='credit' AND d.account_version_id=NEW.debit_account_ver_id AND c.account_version_id=NEW.credit_account_ver_id
 AND d.is_sensitive_entry=NEW.is_sensitive_entry AND c.is_sensitive_entry=NEW.is_sensitive_entry AND dv.account_class=cv.account_class
 AND ((d.is_red_storno AND NEW.base_amount_minor<=0 AND NEW.nu_amount_minor<=0) OR (NOT d.is_red_storno AND NEW.base_amount_minor>=0 AND NEW.nu_amount_minor>=0)));
END;
CREATE VIEW IF NOT EXISTS fin_posting_line AS SELECT * FROM fin_journal_line;
CREATE TRIGGER IF NOT EXISTS journal_posting_line_insert INSTEAD OF INSERT ON fin_posting_line BEGIN
    INSERT INTO fin_journal_line(id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, article_id, direction_id, party_id, storno_of_line_id, is_red_storno, is_sensitive_entry, contract_id, dimension_set_id, open_item_id, analytic_slice_blake3, nu_amount_minor, recon_bridge_code, pbu18_origin, tax_diff_code, tax_calculation_id)
    VALUES (NEW.id, NEW.org_id, NEW.created_at, NEW.entry_id, NEW.book_code, NEW.line_no, NEW.side, NEW.account_version_id, NEW.amount_minor, NEW.currency, NEW.base_amount_minor, NEW.qty_micro, NEW.article_id, NEW.direction_id, NEW.party_id, NEW.storno_of_line_id, NEW.is_red_storno, NEW.is_sensitive_entry, NEW.contract_id, NEW.dimension_set_id, NEW.open_item_id, NEW.analytic_slice_blake3, NEW.nu_amount_minor, NEW.recon_bridge_code, NEW.pbu18_origin, NEW.tax_diff_code, NEW.tax_calculation_id);
END;
