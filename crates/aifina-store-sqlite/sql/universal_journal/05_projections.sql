CREATE INDEX IF NOT EXISTS rpt_account_day_period_idx ON rpt_rollup_account_day(org_id,book_code,period_id,account_version_id);
CREATE INDEX IF NOT EXISTS rpt_analytic_month_period_idx ON rpt_rollup_analytic_month(org_id,book_code,period_id,account_version_id);
CREATE INDEX IF NOT EXISTS rpt_corr_month_period_idx ON rpt_rollup_corr_month(org_id,book_code,period_id,account_version_id);

DROP TRIGGER IF EXISTS journal_publish_rollups;
CREATE TRIGGER journal_publish_rollups AFTER INSERT ON fin_entry_seal BEGIN
INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,period_id,account_version_id,currency,
 turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry,direction_id)
SELECT e.org_id,l.id,l.id,e.id,e.book_code,e.occurred_on,l.account_version_id,e.functional_currency,
 CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END,
 CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END,
 e.sequence % 16,e.sequence,e.is_sensitive_entry,e.direction_id
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id;
INSERT INTO rpt_rollup_account_day(org_id,entry_id,book_code,period_id,account_version_id,slice_key,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id,stripe)
SELECT e.org_id,e.id,e.book_code,e.occurred_on,l.account_version_id,'',e.functional_currency,
 CAST(sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS INTEGER),CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS INTEGER),e.sequence,CAST(e.sequence AS TEXT),e.is_sensitive_entry,e.direction_id,e.sequence % 16
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.account_version_id;
INSERT INTO rpt_rollup_analytic_month(org_id,entry_id,book_code,period_id,account_version_id,analytic_slice_blake3,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id,stripe)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.account_version_id,l.analytic_slice_blake3,e.functional_currency,
 CAST(sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS INTEGER),CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS INTEGER),e.sequence,CAST(e.sequence AS TEXT),e.is_sensitive_entry,e.direction_id,e.sequence % 16
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.account_version_id,l.analytic_slice_blake3;
INSERT INTO rpt_rollup_corr_month(org_id,entry_id,book_code,period_id,account_version_id,credit_account_ver_id,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id,stripe)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.debit_account_ver_id,l.credit_account_ver_id,e.functional_currency,
 CAST(sum(l.base_amount_minor) AS INTEGER),0,e.sequence,CAST(e.sequence AS TEXT),e.is_sensitive_entry,e.direction_id,e.sequence % 16
FROM fin_journal_entry e JOIN fin_journal_corr_pair l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id GROUP BY e.org_id,e.id,l.debit_account_ver_id,l.credit_account_ver_id;
END;

CREATE VIEW IF NOT EXISTS journal_schema_version AS SELECT 1 AS version;
