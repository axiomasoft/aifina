CREATE TABLE journal_upgrade_groups AS SELECT * FROM fin_posting_group;
CREATE TABLE journal_upgrade_headers AS SELECT * FROM fin_journal_entry;
CREATE TABLE journal_upgrade_lines AS SELECT * FROM fin_journal_line;
