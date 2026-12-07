INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
VALUES($1,$2,$3,'ledger.statutory_policy',$4,'json',1,$3)
ON CONFLICT(org_id,key) DO UPDATE SET value=EXCLUDED.value,declaration_version=org_setting.declaration_version+1,updated_at=EXCLUDED.updated_at
