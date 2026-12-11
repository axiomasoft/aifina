CREATE TRIGGER IF NOT EXISTS journal_storno_allocation BEFORE INSERT ON fin_entry_seal
WHEN EXISTS(SELECT 1 FROM fin_journal_entry e JOIN fin_open_item i ON i.org_id=e.org_id AND i.source_entry_id=e.reversal_of_id
 WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.storno_scope='full' AND i.open_amount_minor<i.orig_amount_minor)
BEGIN SELECT RAISE(ABORT,'ERR_STORNO_REQUIRES_UNALLOCATION'); END;
