INSERT INTO finbridge_delivery(tenant_id, org_id, id, stream_id, cursor_seq, source_fact_ref,
    raw_envelope_jcs, signature_evidence_jcs, outcome, quarantine_id)
SELECT $1, $2, $3, $4, $5, NULLIF($6,''), $7, $8, $9, NULLIF($10,'')
WHERE NULLIF($10,'') IS NULL OR EXISTS (
    SELECT 1 FROM finbridge_quarantine WHERE tenant_id=$1 AND org_id=$2 AND stream_id=$4
        AND id=$10 AND status='OPEN' AND cursor_seq<=$5
        AND source_fact_ref IS NOT DISTINCT FROM NULLIF($6,'')
)
