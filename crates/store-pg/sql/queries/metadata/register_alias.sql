INSERT INTO ext_identity_alias(org_id,id,external_system,entity_kind,alias_external_id,canonical_link_id,canonical_internal_ulid,merged_at,created_at)
SELECT org_id,$2,external_system,entity_kind,$5,id,internal_id,$8,$8 FROM ext_identity_link
WHERE org_id=$1 AND external_system=$3 AND entity_kind=$4 AND id=$6 AND internal_id=$7 AND external_id<>$5 AND COALESCE(valid_from,created_at)<=$8 AND (valid_to IS NULL OR valid_to>$8);
