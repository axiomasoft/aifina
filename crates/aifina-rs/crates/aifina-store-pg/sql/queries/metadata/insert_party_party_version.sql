INSERT INTO party_party_version(org_id,party_id,id,valid_from,valid_to,recorded_at,value_json) VALUES($1,$2,$3,$4,$5,$6,CAST($7 AS TEXT)::jsonb);
