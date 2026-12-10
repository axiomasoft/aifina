SELECT g.code AS regime FROM doc_header h JOIN tax_filing_unit u ON u.org_id=h.org_id
JOIN tax_regime g ON g.org_id=u.org_id AND g.id=u.regime_id
WHERE u.tenant_id=$1 AND h.org_id=$2 AND h.id=$3 AND u.id=$4 AND h.status='POSTED'
  AND CAST(h.economic_date AS TEXT)=$5 AND h.currency=$6 AND h.doc_type='cash_refund' AND h.total_minor=-$7
  AND h.total_tax_minor=-$8 AND h.posted_at<=$9
