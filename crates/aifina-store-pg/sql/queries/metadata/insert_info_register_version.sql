INSERT INTO info_register_version(org_id,resource_id,id,valid_from,valid_to,recorded_at,value_json) VALUES($1,$2,$3,$4,$5,$6,CAST($7 AS TEXT)::jsonb);
