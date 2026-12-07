WITH visible_entries AS (
 SELECT h.id FROM fin_journal_entry h JOIN fin_posting_group g ON g.org_id=h.org_id AND g.id=h.posting_group_id
 WHERE h.org_id=?1 AND (NOT g.is_sensitive_entry OR ?3) AND NOT EXISTS (SELECT 1 FROM json_each(g.payload,'$.posting.entries') je, json_each(je.value,'$.lines') jl
 WHERE jl.value -> 'leg' -> 'hotSlots' ->> 'directionId' IS NOT NULL AND ?4<>'*'
 AND instr(',' || ?4 || ',', ',' || (jl.value -> 'leg' -> 'hotSlots' ->> 'directionId') || ',')=0)
)
SELECT e.book_code,e.recon_bridge_code,CAST(sum(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END) AS TEXT)
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
 WHERE e.id IN (SELECT id FROM visible_entries) AND e.org_id=?1 AND e.functional_currency=?2 AND (NOT e.is_sensitive_entry OR ?3) AND (e.direction_id IS NULL OR ?4='*' OR instr(',' || ?4 || ',',',' || e.direction_id || ',')>0) AND a.is_pre_tax_profit
 GROUP BY e.book_code,e.recon_bridge_code ORDER BY e.book_code,e.recon_bridge_code;
