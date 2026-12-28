SELECT line_no,CAST(qty_scaled11 AS TEXT),amount_minor,tax_amount_minor,price_minor,ext FROM doc_line WHERE org_id=$1 AND document_id=$2 ORDER BY line_no,id;
