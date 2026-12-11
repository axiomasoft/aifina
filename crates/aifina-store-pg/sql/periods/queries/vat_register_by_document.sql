SELECT id,source_document_id,original_entry_id,source_entry_id,adjustment_kind,entry_role,
       party_role,vat_period,vat_sheet_kind,currency,vat_amount_minor,tax_point_date_override,
       applied_rate_num,applied_rate_den,applied_rule_version_id,buyer_consent_id,
       cancels_register_entry_id,snapshot_filing_unit_id,pack_sha256,rule_snapshot_hash,created_at_ms
FROM fin_vat_register_entry
WHERE org_id=$1
  AND source_document_id=$5
  AND ($6::text IS NULL OR vat_period=$6)
  AND (created_at_ms, id) > ($2, $3)
ORDER BY created_at_ms ASC,id ASC
LIMIT $4;
