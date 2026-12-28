SELECT CAST(COALESCE(SUM(-c.delta_amount_minor),0) AS TEXT) AS used
FROM fin_settlement_leg c JOIN fin_settlement_batch b ON b.org_id=c.org_id AND b.id=c.batch_id
JOIN fin_settlement_leg d ON d.org_id=b.org_id AND d.batch_id=b.id AND d.leg_role='DEBIT_OBLIGATION'
JOIN core_organization o ON o.id=b.org_id
WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND c.org_id=$2 AND c.open_item_id=$3 AND d.open_item_id=$4 AND c.leg_role='CREDIT_SETTLEMENT'
  AND b.batch_kind='CLEARING' AND NOT EXISTS (SELECT 1 FROM fin_settlement_batch r
    WHERE r.org_id=b.org_id AND r.reversal_of_batch_id=b.id)
