UPDATE doc_line SET line_no=$4,qty_scaled11=CAST($5 AS TEXT)::numeric,amount_minor=$6,tax_amount_minor=$7,ext=$8 WHERE org_id=$1 AND document_id=$2 AND id=$3;
