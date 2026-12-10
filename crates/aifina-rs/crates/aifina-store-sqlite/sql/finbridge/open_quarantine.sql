INSERT INTO finbridge_quarantine(tenant_id, org_id, id, stream_id, cursor_seq, source_fact_ref,
    economic_content_sha256, raw_bytes_sha256, raw_envelope_jcs, signature_evidence_jcs,
    quarantine_reason_code, currency, ar_delta_minor, cash_delta_minor, delta_basis_jcs, opened_at_utc_ms,
    effect_version, status)
SELECT $1, $2, $3, $4, $5, NULLIF($6,''), NULLIF($7,''), NULLIF($8,''), $9, $10, $11, NULLIF($12,''),
    CAST(NULLIF($13,'') AS BIGINT), CAST(NULLIF($14,'') AS BIGINT), NULLIF($15,''), $16, $17,
    'OPEN'
FROM finbridge_stream
WHERE tenant_id=$1 AND org_id=$2 AND id=$4 AND NOT EXISTS (
    SELECT 1 FROM finbridge_quarantine
    WHERE tenant_id=$1 AND org_id=$2 AND stream_id=$4 AND status='OPEN'
        AND source_fact_ref=$6 AND economic_content_sha256=$7
)
ON CONFLICT(tenant_id, org_id, stream_id, source_fact_ref, economic_content_sha256)
WHERE economic_content_sha256 IS NOT NULL AND status='OPEN' DO NOTHING
