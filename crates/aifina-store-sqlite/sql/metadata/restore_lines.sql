INSERT INTO doc_line(id,org_id,created_at,document_id,line_no,product_ref,qty_scaled11,price_minor,amount_minor,tax_rule_version_id,tax_amount_minor,ext)
SELECT id,org_id,created_at,document_id,line_no,product_ref,qty_scaled11,price_minor,amount_minor,tax_rule_version_id,tax_amount_minor,ext FROM legacy_document_lines;
DROP TABLE legacy_document_lines;
DROP TABLE doc_document;
