INSERT INTO rpt_rollup_analytic_month(org_id,entry_id,book_code,period_id,account_version_id,analytic_slice_blake3,currency,turnover_dr,turnover_cr,committed_seq,snapshot_xmin,is_sensitive_entry,direction_id)
SELECT e.org_id,e.id,e.book_code,e.posting_period,l.account_version_id,l.analytic_slice_blake3,e.functional_currency,
 CAST(sum(CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END) AS BIGINT),e.sequence,pg_snapshot_xmin(pg_current_snapshot()),e.is_sensitive_entry,e.direction_id
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
 WHERE e.org_id=$1 AND e.posting_group_id=$2 GROUP BY e.org_id,e.id,l.account_version_id,l.analytic_slice_blake3;
