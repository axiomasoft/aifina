SELECT av.id FROM fin_account_version av
LEFT JOIN fin_account a ON a.org_id = av.org_id AND a.id = av.account_id
WHERE a.id IS NULL OR a.code <> av.code
LIMIT 1;
