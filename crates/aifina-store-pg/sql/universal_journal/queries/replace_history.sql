DO $$ BEGIN
 IF EXISTS(SELECT 1 FROM journal_upgrade_headers WHERE posting_group_id IS NULL)
 OR EXISTS(SELECT 1 FROM fin_group_anchor) OR EXISTS(SELECT 1 FROM fin_journal_corr_pair) THEN
   RAISE EXCEPTION 'incomplete or partially migrated journal history';
 END IF;
END $$;
ALTER TABLE fin_posting_group DISABLE TRIGGER USER;
ALTER TABLE fin_journal_entry DISABLE TRIGGER USER;
ALTER TABLE fin_journal_line DISABLE TRIGGER USER;
ALTER TABLE fin_group_anchor DISABLE TRIGGER USER;
ALTER TABLE fin_journal_corr_pair DISABLE TRIGGER USER;
TRUNCATE fin_posting_group,fin_journal_entry,fin_journal_line,fin_group_anchor,fin_journal_corr_pair;
INSERT INTO fin_posting_group SELECT * FROM journal_upgrade_groups;
INSERT INTO fin_journal_entry SELECT * FROM journal_upgrade_headers;
INSERT INTO fin_journal_line SELECT * FROM journal_upgrade_lines;
SET CONSTRAINTS ALL IMMEDIATE;
SET CONSTRAINTS ALL DEFERRED;
ALTER TABLE fin_posting_group ENABLE TRIGGER USER;
ALTER TABLE fin_journal_entry ENABLE TRIGGER USER;
ALTER TABLE fin_journal_line ENABLE TRIGGER USER;
ALTER TABLE fin_group_anchor ENABLE TRIGGER USER;
ALTER TABLE fin_journal_corr_pair ENABLE TRIGGER USER;
