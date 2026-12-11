INSERT INTO fin_vat_register_entry(
    org_id,id,source_document_id,original_entry_id,source_entry_id,adjustment_kind,entry_role,
    party_role,vat_period,vat_sheet_kind,currency,vat_amount_minor,tax_point_date_override,
    applied_rate_num,applied_rate_den,applied_rule_version_id,buyer_consent_id,
    cancels_register_entry_id,snapshot_filing_unit_id,pack_sha256,rule_snapshot_hash,created_at_ms
) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)
