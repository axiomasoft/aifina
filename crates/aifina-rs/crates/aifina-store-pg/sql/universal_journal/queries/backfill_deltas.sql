-- Runs inside the journal migration, which has no tenant GUC and reinstalls the
-- write-admission triggers before it commits. The statement-level guard would reject
-- this cross-tenant backfill even when it inserts no rows.
DROP TRIGGER IF EXISTS trg_rpt_bucket_delta_write_admission ON public.rpt_bucket_delta;
INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,period_id,account_version_id,currency,
 turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry,direction_id)
SELECT e.org_id,l.id,l.id,e.id,e.book_code,e.occurred_on,l.account_version_id,e.functional_currency,
 CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END,
 CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END,
 e.sequence % 16,e.sequence,e.is_sensitive_entry,e.direction_id
FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
WHERE NOT EXISTS (SELECT 1 FROM rpt_bucket_delta d WHERE d.org_id=l.org_id AND d.source_id=l.id);
