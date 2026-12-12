SELECT b.tax_event_id, b.filing_unit_id, CAST(b.income_gr4_minor AS TEXT) AS inc,
       b.operation_date, b.currency_code, b.primary_doc_ref_text,
       e.pack_sha256, e.rule_snapshot_hash, e.source_doc_id
FROM ru_usn_kudir_entry b
JOIN tax_event e ON e.org_id = b.org_id AND e.id = b.tax_event_id
WHERE b.org_id = $1 AND b.source_entry_id = $2 AND b.lot_lattice_id IS NULL
  AND e.tenant_id = $3 AND e.event_status = 'COMMITTED' AND e.recorded_at_ms <= $4
