INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
    source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,
    orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,status,created_at,updated_at)
SELECT $3,h.org_id,'RSBU','AR_CREDIT_MEMO',h.party_id,h.contract_id,h.id,j.id,h.economic_date,h.currency,'NONE',
       $6,$6,$6,$6,$6,$6,'OPEN',$7,$7
FROM doc_header h JOIN core_organization o ON o.id=h.org_id
JOIN fin_journal_entry j ON j.org_id=h.org_id AND j.id=$5 AND j.book_code='RSBU'
JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
WHERE h.org_id=$2 AND (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5)))
    AND h.id=$4 AND NOT EXISTS (SELECT 1 FROM fin_open_item i
       WHERE i.org_id=h.org_id AND i.source_document_id=h.id AND i.item_kind='AR_CREDIT_MEMO')
