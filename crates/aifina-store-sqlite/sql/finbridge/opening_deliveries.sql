SELECT CAST(cursor_seq AS TEXT) AS cursor_seq, source_fact_ref, raw_envelope_jcs,
    signature_evidence_jcs, outcome, quarantine_id
FROM finbridge_delivery
WHERE tenant_id=$1 AND org_id=$2 AND stream_id=$3 AND quarantine_id=$4
ORDER BY cursor_seq
