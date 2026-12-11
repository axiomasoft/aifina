SELECT status FROM doc_header WHERE org_id=$1 AND id=$2 AND (direction_id IS NULL OR $3 = '*' OR direction_id = ANY(string_to_array($3, ','))) FOR UPDATE;
