SELECT DISTINCT
    b.id, b.org_id, b.book_code, b.batch_kind, b.allocation_mode, b.expected_legs,
    b.reversal_of_batch_id, b.clearing_entry_id, b.vat_deduction_entry_id,
    b.fx_realized_entry_id, b.write_off_reason, b.created_at,
    0 AS is_unallocated
FROM fin_settlement_batch b
JOIN fin_settlement_leg l ON l.org_id = b.org_id AND l.batch_id = b.id
JOIN fin_open_item oi ON oi.org_id = l.org_id AND oi.id = l.open_item_id
WHERE b.org_id = ?1
  AND b.book_code = ?2
  AND b.batch_kind <> 'UNALLOCATION'
  AND oi.party_id = ?3
  AND oi.contract_id = ?4
  AND (?5 IS NULL OR oi.currency = ?5)
  AND oi.agency_principal_party_id IS ?6
  AND NOT EXISTS (
      SELECT 1 FROM fin_settlement_batch u
      WHERE u.org_id = b.org_id AND u.reversal_of_batch_id = b.id
  )
ORDER BY b.created_at ASC, b.id COLLATE BINARY ASC;
