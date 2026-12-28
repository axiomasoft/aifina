INSERT INTO finbridge_economic_identity(tenant_id, org_id, id, source_fact_ref, economic_content_sha256)
SELECT $1, $2, $3, $5, $6 FROM finbridge_stream
WHERE tenant_id=$1 AND org_id=$2 AND id=$4 AND NOT EXISTS (
    SELECT 1 FROM finbridge_economic_identity
    WHERE tenant_id=$1 AND org_id=$2 AND source_fact_ref=$5 AND economic_content_sha256=$6
)
ON CONFLICT(org_id, source_fact_ref, economic_content_sha256) DO NOTHING
