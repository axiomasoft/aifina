WITH direct_link AS (
    SELECT internal_id FROM ext_identity_link
    WHERE org_id=$2 AND external_system='BILLIUM' AND entity_kind=$3 AND external_id=$4
      AND COALESCE(valid_from, created_at)<=$5 AND (valid_to IS NULL OR valid_to>$5)
), matching AS (
    SELECT internal_id FROM direct_link
    UNION ALL
    SELECT l.internal_id FROM ext_identity_alias a
    JOIN ext_identity_link l ON l.org_id=a.org_id AND l.id=a.canonical_link_id
      AND l.external_system=a.external_system AND l.entity_kind=a.entity_kind
      AND l.internal_id=a.canonical_internal_ulid
    WHERE a.org_id=$2 AND a.external_system='BILLIUM' AND a.entity_kind=$3
      AND a.alias_external_id=$4 AND a.merged_at<=$5
      AND NOT EXISTS (SELECT 1 FROM direct_link)
)
SELECT internal_id FROM matching JOIN core_organization o ON o.id=$2
WHERE o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5))
