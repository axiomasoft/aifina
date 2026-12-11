SELECT id,amended_delta_id,filing_unit_id,pack_sha256,rule_snapshot_hash,linked_at_ms
FROM fin_tax_amended_snapshot_link
WHERE org_id=?1
  AND amended_delta_id IN (SELECT id FROM fin_tax_amended_delta WHERE org_id=?1 AND source_document_id=?2)
ORDER BY linked_at_ms ASC,id ASC
