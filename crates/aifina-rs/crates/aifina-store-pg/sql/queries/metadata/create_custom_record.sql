INSERT INTO cst_record(org_id,id,entity_key,data_json,created_at,updated_at,is_sandbox) VALUES($1,$2,$3,CAST($4 AS TEXT)::jsonb,$5,$5,$6);
