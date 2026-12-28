CREATE UNIQUE INDEX IF NOT EXISTS fin_line_number_uq ON fin_journal_line(org_id,entry_id,line_no);
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_anchor_uq ON fin_journal_entry(org_id,id,posting_group_id);
CREATE UNIQUE INDEX IF NOT EXISTS fin_entry_book_uq ON fin_journal_entry(org_id,id,book_code);
DROP INDEX IF EXISTS fin_journal_line_org_entry_idx;
