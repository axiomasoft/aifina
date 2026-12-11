CREATE VIEW IF NOT EXISTS doc_document AS
SELECT id,org_id,created_at,doc_type,number AS doc_number,doc_date,economic_date,party_id,contract_id,direction_id,status,currency,total_minor,total_tax_minor,tax_calculation_id,origin,ext,posted_at,posted_by FROM doc_header;
