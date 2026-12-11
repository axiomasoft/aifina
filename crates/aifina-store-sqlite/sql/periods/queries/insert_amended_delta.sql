INSERT INTO fin_tax_amended_delta(
    org_id,id,source_document_id,source_entry_id,err_fiscal_year,detected_posting_period,tax_code,
    currency,base_delta_minor,err_year_rate_num,err_year_rate_den,err_year_tax_rate_bps,
    tax_delta_minor,amended_status,retro_bfo_restatement_year,pack_sha256,rule_snapshot_hash,created_at_ms,source_line_no
) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'PENDING_AMENDED_RETURN',?14,?15,?16,?17,?18)
