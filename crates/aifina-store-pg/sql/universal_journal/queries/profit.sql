SELECT e.book_code,e.recon_bridge_code,CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END) AS TEXT)
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
 WHERE e.org_id=$1 AND e.functional_currency=$2 AND (NOT e.is_sensitive_entry OR $3) AND (e.direction_id IS NULL OR $4='*' OR e.direction_id=ANY(string_to_array($4,','))) AND a.is_pre_tax_profit
 GROUP BY e.book_code,e.recon_bridge_code ORDER BY e.book_code,e.recon_bridge_code;
