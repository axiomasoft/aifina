SELECT s.account_code AS statutory, m.account_code AS management
FROM fin_settlement_account_role s JOIN fin_settlement_account_role m ON m.org_id=s.org_id
    AND m.book_scope='MGMT' AND m.role_code=CASE s.role_code
      WHEN 'STATUTORY_CASH' THEN 'MGMT_CASH' WHEN 'STATUTORY_AR' THEN 'MGMT_AR'
      WHEN 'STATUTORY_AR_ADVANCE' THEN 'MGMT_ADV_IN' WHEN 'STATUTORY_VAT_PAYABLE' THEN 'MGMT_VAT_PAY'
      WHEN 'STATUTORY_AR_ADVANCE_VAT' THEN 'MGMT_VAT_REC' WHEN 'STATUTORY_REVENUE' THEN 'MGMT_REVENUE' END
JOIN core_organization o ON o.id=s.org_id
WHERE s.org_id=$2 AND s.book_scope='RSBU'
  AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
