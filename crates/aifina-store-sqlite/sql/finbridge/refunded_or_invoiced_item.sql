INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
    source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,
    orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,status,created_at,updated_at)
SELECT $3,h.org_id,'RSBU',$4,h.party_id,h.contract_id,h.id,j.id,h.economic_date,h.currency,
    'NONE',$8,$8,$8,$8,$8,$8,'OPEN',$9,$9
FROM doc_header h JOIN core_organization o ON o.id=h.org_id
JOIN fin_journal_entry j ON j.org_id=h.org_id AND j.id=$6 AND j.document_id=h.id AND j.book_code='RSBU'
JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5))) AND h.org_id=$2
  AND h.id=$5 AND h.status='POSTED' AND CAST(h.economic_date AS TEXT)=$7 AND j.economic_date=h.economic_date
  AND h.total_tax_minor=CASE WHEN $4='AP_OVERPAYMENT' THEN -$13 ELSE $13 END AND h.party_id=$10 AND h.contract_id=$11 AND h.currency=$12 AND h.posted_at<=$9
  AND NOT EXISTS (SELECT 1 FROM fin_open_item i WHERE i.org_id=h.org_id AND i.book_code='RSBU'
                  AND i.item_kind=$4 AND i.source_document_id=h.id)
