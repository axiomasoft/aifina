INSERT INTO finbridge_economic_identity(id, tenant_id, org_id, source_fact_ref, economic_content_sha256)
SELECT id, tenant_id, org_id, source_fact_ref, economic_content_sha256
FROM finbridge_quarantine
WHERE economic_content_sha256 IS NOT NULL
