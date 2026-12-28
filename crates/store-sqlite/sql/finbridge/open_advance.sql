INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
    source_entry_id,vat_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,
    orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,orig_vat_minor,open_vat_minor,
    vat_subaccount_code,vat_rate_code,vat_rate_num,vat_rate_den,vat_rounding_mode,status,created_at,updated_at)
SELECT $3,o.id,'RSBU','AR_ADVANCE',$5,$6,h.id,$7,NULLIF($8,''),h.economic_date,$10,'NONE',$11,$11,$11,$11,$11,$11,
    $12,$12,'76.АВ',$17,$13,$14,$15,'OPEN',$16,$16
FROM core_organization o JOIN doc_header h ON h.org_id=o.id
WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5))) AND o.id=$2
  AND h.id=$4 AND h.status='POSTED' AND CAST(h.economic_date AS TEXT)=$9 AND h.party_id=$5 AND h.contract_id=$6
  AND h.currency=$10 AND h.total_minor=$11 AND h.total_tax_minor=$12
