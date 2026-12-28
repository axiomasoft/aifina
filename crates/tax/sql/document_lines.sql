SELECT CAST(amount_minor AS TEXT) AS amount,
       product_ref,
       CAST(qty_scaled11 AS TEXT) AS qty_scaled11,
       CAST(line_no AS TEXT) AS line_no
  FROM doc_line
 WHERE org_id = $1 AND document_id = $2
 ORDER BY line_no, id
