owned AS (
    SELECT s.* FROM scope s JOIN core_organization o
      ON o.id = s.org AND o.deleted_at IS NULL AND o.tenant_account_id = s.tenant
), matches AS (
    SELECT s.ordinal, s.instant, l.*, NULL AS alias_id, NULL AS merged_at
    FROM owned s JOIN ext_identity_link l
      ON l.org_id = s.org AND l.external_system = s.system AND l.entity_kind = s.kind
     AND l.external_id = s.external
    UNION ALL
    SELECT s.ordinal, s.instant, l.*, a.id AS alias_id, a.merged_at
    FROM owned s JOIN ext_identity_alias a
      ON a.org_id = s.org AND a.external_system = s.system AND a.entity_kind = s.kind
     AND a.alias_external_id = s.external AND a.merged_at <= s.instant
    JOIN ext_identity_link l
      ON l.org_id = a.org_id AND l.external_system = a.external_system AND l.entity_kind = a.entity_kind
     AND l.id = a.canonical_link_id AND l.internal_id = a.canonical_internal_ulid
), links AS (
    SELECT ordinal, org_id, id, external_id, internal_id, COALESCE(valid_from, created_at) AS start,
           valid_to AS stop, alias_id, merged_at
    FROM matches
    WHERE COALESCE(valid_from, created_at) <= instant AND (valid_to IS NULL OR valid_to > instant)
)
