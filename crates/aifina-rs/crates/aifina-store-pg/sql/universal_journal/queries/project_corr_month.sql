INSERT INTO rpt_rollup_corr_month(org_id,entry_id,book_code,period_id,account_version_id,credit_account_ver_id,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.debit_account_ver_id,l.credit_account_ver_id,e.functional_currency,
 CAST(sum(l.base_amount_minor) AS BIGINT),0,e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id
FROM fin_journal_entry e JOIN fin_journal_corr_pair l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=$1 AND e.posting_group_id=$2 GROUP BY e.org_id,e.id,l.debit_account_ver_id,l.credit_account_ver_id;
