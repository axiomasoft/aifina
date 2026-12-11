SELECT CAST(l.booking_date AS TEXT) AS day,CASE WHEN l.is_credit THEN 'credit' ELSE 'debit' END AS side
FROM bnk_statement_tx l JOIN core_organization o ON o.id=l.org_id
WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND l.org_id=$2 AND l.provider_tx_id=$3 AND l.status='POSTED_SETTLED'
  AND l.currency_code=$4 AND l.amount_minor=$5
