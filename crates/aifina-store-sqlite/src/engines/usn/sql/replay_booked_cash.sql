SELECT b.tax_event_id, b.filing_unit_id,
       CASE WHEN b.income_gr4_minor = $11 AND b.operation_date = $4 AND b.currency_code = $5
             AND b.primary_doc_ref_text = $6 AND e.pack_sha256 = $7
             AND e.rule_snapshot_hash = $8 AND e.source_doc_id = $9
            THEN '1' ELSE '0' END AS ok
FROM ru_usn_kudir_entry b
JOIN tax_event e ON e.org_id = b.org_id AND e.id = b.tax_event_id
WHERE b.org_id = $1 AND b.source_entry_id = $2 AND b.lot_lattice_id IS NULL
  AND e.tenant_id = $3 AND e.event_status = 'COMMITTED' AND e.recorded_at_ms <= $10
