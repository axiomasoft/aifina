-- Same visibility rule as turnovers.sql: group hidden by any out-of-scope stored line `direction_id`, no posting JSON.
SELECT e.book_code,e.recon_bridge_code,CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END) AS TEXT)
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
 WHERE e.org_id=?1 AND e.functional_currency=?2 AND (NOT e.is_sensitive_entry OR ?3) AND (e.direction_id IS NULL OR ?4='*' OR instr(',' || ?4 || ',',',' || e.direction_id || ',')>0) AND (?4='*' OR NOT EXISTS (SELECT 1 FROM fin_journal_entry he JOIN fin_journal_entry ge ON ge.org_id=he.org_id AND ge.posting_group_id=he.posting_group_id JOIN fin_journal_line gl ON gl.org_id=ge.org_id AND gl.entry_id=ge.id WHERE he.org_id=e.org_id AND he.id=e.id AND gl.direction_id IS NOT NULL AND instr(',' || ?4 || ',',',' || gl.direction_id || ',')=0)) AND a.is_pre_tax_profit
 GROUP BY e.book_code,e.recon_bridge_code ORDER BY e.book_code,e.recon_bridge_code;
