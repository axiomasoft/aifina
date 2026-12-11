SELECT id,source_document_id,source_entry_id,err_fiscal_year,detected_posting_period,tax_code,
       currency,base_delta_minor,err_year_rate_num,err_year_rate_den,err_year_tax_rate_bps,
       tax_delta_minor,amended_status,retro_bfo_restatement_year,pack_sha256,rule_snapshot_hash,source_line_no
FROM fin_tax_amended_delta WHERE org_id=?1 AND source_document_id=?2 ORDER BY created_at_ms ASC,id ASC
