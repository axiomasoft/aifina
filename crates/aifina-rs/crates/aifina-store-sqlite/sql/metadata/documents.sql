INSERT INTO doc_header (id,org_id,created_at,doc_type,number,doc_date,economic_date,party_id,contract_id,direction_id,status,currency,total_minor,total_tax_minor,tax_calculation_id,origin,ext,posted_at,posted_by,draft_revision)
SELECT id,org_id,created_at,doc_type,doc_number,doc_date,economic_date,party_id,contract_id,direction_id,status,currency,total_minor,total_tax_minor,tax_calculation_id,origin,ext,posted_at,posted_by,0 FROM doc_document;
ALTER TABLE doc_line RENAME TO legacy_document_lines;
