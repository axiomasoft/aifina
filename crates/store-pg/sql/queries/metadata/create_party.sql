INSERT INTO party_party(org_id,id,kind,name,name_sort_key,is_folder,is_active,ext,hierarchy_path,pii_subject_id,created_at,parent_id,dedup_fingerprint) SELECT $1,$2,$3,$4,$5,$6,TRUE,'{}',CASE WHEN CAST($10 AS TEXT) IS NULL THEN $7 ELSE folder.hierarchy_path || $2 || '/' END,$8,$9,$10,$11
FROM (SELECT 1) seed LEFT JOIN (SELECT id,hierarchy_path FROM party_party
 WHERE org_id=$1 AND id=$10 AND is_folder AND is_active FOR SHARE) folder ON TRUE
WHERE CAST($10 AS TEXT) IS NULL OR folder.id IS NOT NULL;
