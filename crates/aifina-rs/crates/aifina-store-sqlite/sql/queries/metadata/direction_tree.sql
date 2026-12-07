SELECT child.id FROM ref_direction parent JOIN ref_direction child ON child.org_id=parent.org_id
 AND child.hierarchy_path >= parent.hierarchy_path AND child.hierarchy_path < substr(parent.hierarchy_path,1,length(parent.hierarchy_path)-1) || '0'
 WHERE parent.org_id=?1 AND parent.id=?2 AND child.is_active AND (?3 = '*' OR instr(',' || ?3 || ',', ',' || parent.id || ',') > 0) AND (?3 = '*' OR instr(',' || ?3 || ',', ',' || child.id || ',') > 0) ORDER BY child.hierarchy_path;
