CREATE TEMP TABLE journal_upgrade_groups ON COMMIT DROP AS SELECT * FROM fin_posting_group;
CREATE TEMP TABLE journal_upgrade_headers ON COMMIT DROP AS SELECT * FROM fin_journal_entry;
CREATE TEMP TABLE journal_upgrade_lines ON COMMIT DROP AS SELECT * FROM fin_journal_line;
