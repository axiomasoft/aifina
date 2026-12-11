INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by)
SELECT org_id,id,posted_at,posted_by FROM fin_journal_entry WHERE org_id=?1 AND posting_group_id=?2 ORDER BY book_code;
