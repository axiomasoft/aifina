SELECT id, source_fact_ref, economic_content_sha256, raw_bytes_sha256, raw_envelope_jcs,
    signature_evidence_jcs, quarantine_reason_code, currency, CAST(ar_delta_minor AS TEXT) AS ar_delta_minor,
    CAST(cash_delta_minor AS TEXT) AS cash_delta_minor, delta_basis_jcs
FROM finbridge_quarantine
WHERE tenant_id=$1
  AND org_id=$2
  AND stream_id=$3
  AND cursor_seq<=$4
  AND effect_version<=$5
  AND (resolved_cursor IS NULL OR resolved_cursor>$4 OR resolved_version>$5)
ORDER BY cursor_seq, id
