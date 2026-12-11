WITH configured AS (
SELECT s.account_code AS statutory, m.account_code AS management
FROM fin_settlement_account_role s JOIN fin_settlement_account_role m ON m.org_id=s.org_id
    AND m.book_scope='MGMT' AND m.role_code=CASE s.role_code
      WHEN 'STATUTORY_CASH' THEN 'MGMT_CASH' WHEN 'STATUTORY_AR' THEN 'MGMT_AR'
      WHEN 'STATUTORY_EXPENSE' THEN 'MGMT_EXPENSE' WHEN 'STATUTORY_AP' THEN 'MGMT_AP'
      WHEN 'STATUTORY_AR_ADVANCE' THEN 'MGMT_ADV_IN' WHEN 'STATUTORY_VAT_PAYABLE' THEN 'MGMT_VAT_PAY'
      WHEN 'STATUTORY_AR_ADVANCE_VAT' THEN 'MGMT_VAT_REC' WHEN 'STATUTORY_REVENUE' THEN 'MGMT_REVENUE' END
JOIN core_organization o ON o.id=s.org_id
WHERE s.org_id=$2 AND s.book_scope='RSBU'
  AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
), defaults(statutory,management) AS (
    VALUES ('57.03','M.CASH_IN_TRANSIT'), ('98.01','M.DEFERRED_REV'),
           ('76.09',(SELECT m.account_code FROM fin_settlement_account_role m
                     WHERE m.org_id=$2 AND m.book_scope='MGMT' AND m.role_code='MGMT_AP')),
           ('63.01',(SELECT m.account_code FROM fin_settlement_account_role m
                     WHERE m.org_id=$2 AND m.book_scope='MGMT' AND m.role_code='MGMT_AR')),
           ('76.02',(SELECT m.account_code FROM fin_settlement_account_role m
                     WHERE m.org_id=$2 AND m.book_scope='MGMT' AND m.role_code='MGMT_AR')),
           ('91.01',(SELECT m.account_code FROM fin_settlement_account_role m
                     WHERE m.org_id=$2 AND m.book_scope='MGMT' AND m.role_code='MGMT_REVENUE')),
           ('90.03',(SELECT m.account_code FROM fin_settlement_account_role m
                     WHERE m.org_id=$2 AND m.book_scope='MGMT' AND m.role_code='MGMT_REVENUE'))
)
SELECT statutory, management FROM configured
UNION ALL
SELECT d.statutory, d.management FROM defaults d
JOIN fin_coa_profile p ON p.org_id=$2 AND p.book_scope='MGMT' AND p.profile_id='mgmt_baseline'
JOIN core_organization o ON o.id=p.org_id
WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND d.management IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM configured c WHERE c.statutory=d.statutory)
  AND NOT EXISTS (SELECT 1 FROM fin_account a
      WHERE a.org_id=p.org_id AND a.book_scope IN ('MGMT','SHARED') AND a.code=d.statutory)
