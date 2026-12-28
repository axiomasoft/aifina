INSERT INTO fin_settlement_batch(id,org_id,book_code,batch_kind,allocation_mode,expected_legs,
    clearing_entry_id,write_off_reason,created_at)
SELECT $3,o.id,'RSBU','WRITE_OFF','clearing_entry',1,$4,$5,$6 FROM core_organization o
WHERE o.id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
