SELECT status FROM doc_header WHERE org_id=?1 AND id=?2 AND (direction_id IS NULL OR ?3 = '*' OR instr(',' || ?3 || ',', ',' || direction_id || ',')>0);
