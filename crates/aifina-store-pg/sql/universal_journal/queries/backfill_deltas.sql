-- Backfills rpt_bucket_delta for sealed lines that have no delta yet, one organization at a
-- time and under that organization's own context (axioma.org_id and its placement epoch), so the
-- statement-level write-admission trigger on rpt_bucket_delta stays installed and admits each
-- INSERT like any tenant write. An organization that is fenced, sandboxed or lacks its epoch
-- and lineage rows fails the migration instead of being written behind the fence. A database
-- with nothing to backfill (fresh bootstrap) executes no INSERT, so no guard fires. The
-- context is transaction-local and restored afterwards.
DO $$
DECLARE
    prev_org   TEXT := COALESCE(current_setting('axioma.org_id', true), '');
    prev_epoch TEXT := COALESCE(current_setting('axioma.placement_epoch', true), '');
    pending    RECORD;
BEGIN
    FOR pending IN
        SELECT DISTINCT l.org_id
        FROM fin_journal_line l
        JOIN fin_entry_seal s ON s.org_id = l.org_id AND s.entry_id = l.entry_id
        WHERE NOT EXISTS (SELECT 1 FROM rpt_bucket_delta d WHERE d.org_id = l.org_id AND d.source_id = l.id)
        ORDER BY l.org_id
    LOOP
        PERFORM set_config('axioma.org_id', pending.org_id, true);
        PERFORM set_config('axioma.placement_epoch',
            COALESCE((SELECT o.placement_epoch FROM core_organization o WHERE o.id = pending.org_id), 0)::TEXT,
            true);
        INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,period_id,account_version_id,currency,
         turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry,direction_id)
        SELECT e.org_id,l.id,l.id,e.id,e.book_code,e.occurred_on,l.account_version_id,e.functional_currency,
         CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE 0 END,
         CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE 0 END,
         e.sequence % 16,e.sequence,e.is_sensitive_entry,e.direction_id
        FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
        JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
        WHERE e.org_id = pending.org_id
          AND NOT EXISTS (SELECT 1 FROM rpt_bucket_delta d WHERE d.org_id=l.org_id AND d.source_id=l.id);
    END LOOP;
    PERFORM set_config('axioma.org_id', prev_org, true);
    PERFORM set_config('axioma.placement_epoch', prev_epoch, true);
END
$$;
