INSERT INTO doc_line(org_id,document_id,id,line_no,qty_scaled11,amount_minor,tax_amount_minor,ext,price_minor,created_at) VALUES($1,$2,$3,$4,CAST($5 AS TEXT)::numeric,$6,$7,$8,$9,$10);
