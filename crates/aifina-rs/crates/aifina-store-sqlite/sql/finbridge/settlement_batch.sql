INSERT INTO fin_settlement_batch(id,org_id,book_code,batch_kind,allocation_mode,expected_legs,
    reversal_of_batch_id,clearing_entry_id,vat_deduction_entry_id,created_at)
SELECT $3,o.id,'RSBU',CASE WHEN $4='' THEN 'CLEARING' ELSE 'UNALLOCATION' END,
    CASE WHEN $4='' THEN 'clearing_entry' ELSE 'unallocation_storno' END,2,NULLIF($4,''),$5,NULLIF($6,''),$7
FROM core_organization o WHERE o.id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
