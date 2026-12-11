ALTER TABLE public.doc_header NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.doc_number_sequence NO FORCE ROW LEVEL SECURITY;
INSERT INTO doc_header (id,org_id,created_at,doc_type,number,doc_date,economic_date,party_id,contract_id,direction_id,status,currency,total_minor,total_tax_minor,tax_calculation_id,origin,ext,posted_at,posted_by,draft_revision)
SELECT id,org_id,created_at,doc_type,doc_number,doc_date,economic_date,party_id,contract_id,direction_id,status,currency,total_minor,total_tax_minor,tax_calculation_id,origin,ext,posted_at,posted_by,0 FROM doc_document;
DROP TABLE doc_document;
ALTER TABLE doc_line ADD CONSTRAINT doc_line_header_fk FOREIGN KEY (org_id,document_id) REFERENCES doc_header(org_id,id) ON DELETE RESTRICT;
