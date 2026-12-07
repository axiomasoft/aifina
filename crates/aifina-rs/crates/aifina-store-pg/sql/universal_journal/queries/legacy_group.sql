SELECT id FROM fin_journal_entry WHERE posting_group_id IS NULL
UNION ALL SELECT l.entry_id FROM fin_journal_line l WHERE NOT EXISTS(SELECT 1 FROM fin_journal_entry e WHERE e.org_id=l.org_id AND e.id=l.entry_id)
LIMIT 1;
