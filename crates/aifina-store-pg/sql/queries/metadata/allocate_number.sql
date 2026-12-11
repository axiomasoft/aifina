INSERT INTO doc_number_sequence(org_id,doc_type,fiscal_year,node_subprefix,prefix_pattern,pad_width,last_number) VALUES ($1,$2,$3,$4,$2,6,1)
ON CONFLICT(org_id,doc_type,fiscal_year,node_subprefix) DO UPDATE SET last_number=doc_number_sequence.last_number+1
RETURNING last_number,pad_width,prefix_pattern;
