SELECT b.filing_unit_id, b.tax_event_id, b.source_entry_id, b.operation_date,
       CAST(b.income_gr4_minor AS TEXT) AS income, b.vat_mode,
       e.pack_sha256, e.rule_snapshot_hash
FROM ru_usn_kudir_entry b
JOIN tax_event e ON e.org_id = b.org_id AND e.id = b.tax_event_id
WHERE b.org_id = $1 AND e.tenant_id = $2 AND b.vat_mode IS NOT NULL
  AND b.tax_year = $3 AND b.operation_date > $4
ORDER BY b.operation_date ASC, b.id ASC
