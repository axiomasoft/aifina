INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
    source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,
    orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,status,created_at,updated_at)
SELECT $3,i.org_id,'RSBU',$4,i.party_id,i.contract_id,i.source_document_id,j.id,j.occurred_on,
       i.currency,'NONE',$7,$7,$7,$7,$7,$7,'OPEN',$8,$8
FROM fin_open_item i JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=$6
    AND j.document_id=i.source_document_id AND j.book_code=i.book_code
JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
JOIN core_organization o ON o.id=i.org_id
WHERE i.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
  AND i.id=$5 AND i.item_kind='AR_ADVANCE' AND i.status='OPEN' AND i.open_amount_minor=$9 AND i.open_vat_minor=$10
  AND i.open_bu_base_minor=$9 AND i.open_nu_base_minor=$9 AND i.open_amount_minor>=$7
