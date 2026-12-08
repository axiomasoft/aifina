SELECT r.id, r.rule_jcs AS rule, i.content_sha256, i.semver,
       CASE WHEN EXISTS (
           SELECT 1 FROM fin_account_version a
           WHERE a.org_id = r.org_id AND a.code = r.gl_account_code AND a.is_postable
             AND a.valid_from <= $5 AND (a.valid_to IS NULL OR a.valid_to > $5)
             AND a.recorded_at <= $6 AND (a.superseded_at IS NULL OR a.superseded_at > $6)
       ) THEN r.gl_account_code END AS posting_account
FROM tax_rule r
JOIN tax_pack_install i ON i.id = r.pack_install_id AND i.org_id = r.org_id
WHERE r.org_id = $1 AND i.tenant_id = $2 AND i.pack_code = $3 AND r.jurisdiction_id = $4
  AND r.valid_from <= $5 AND (r.valid_to IS NULL OR r.valid_to > $5)
  AND r.recorded_at <= $6 AND (r.superseded_at IS NULL OR r.superseded_at > $6)
ORDER BY r.rule_key, r.id
