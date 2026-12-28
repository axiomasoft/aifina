SELECT g.payload FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id JOIN fin_posting_group g ON g.org_id=e.org_id AND g.id=e.posting_group_id
 WHERE e.org_id=?1 AND e.id=?2 AND (NOT g.is_sensitive_entry OR ?3) AND (g.direction_id IS NULL OR ?4='*' OR instr(',' || ?4 || ',',',' || g.direction_id || ',')>0) AND NOT EXISTS (SELECT 1 FROM json_each(g.payload,'$.posting.entries') je, json_each(je.value,'$.lines') jl
 WHERE jl.value -> 'leg' -> 'hotSlots' ->> 'directionId' IS NOT NULL AND ?4<>'*'
 AND instr(',' || ?4 || ',', ',' || (jl.value -> 'leg' -> 'hotSlots' ->> 'directionId') || ',')=0);
