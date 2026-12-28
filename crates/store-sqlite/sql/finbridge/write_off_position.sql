SELECT j.id AS entry,i.id AS item,h.id AS document,f.source_fact_ref
FROM finbridge_inbox_fact f
JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id AND j.book_code='RSBU'
JOIN fin_open_item i ON i.org_id=j.org_id AND i.source_entry_id=j.id AND i.source_document_id=j.document_id
JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id AND h.status='POSTED'
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.fact_kind='invoice.issued'
  AND ($3<>'' OR $4<>'') AND ($3='' OR f.source_fact_ref=$3) AND ($4='' OR h.id=$4)
  AND i.item_kind='AR_INVOICE' AND i.book_code='RSBU' AND i.status='OPEN' AND i.fx_settlement_mode='NONE'
  AND i.party_id=$5 AND i.contract_id=$6 AND i.currency=$7 AND i.open_amount_minor>=$8
  AND i.open_bu_base_minor=i.open_amount_minor AND i.open_nu_base_minor=i.open_amount_minor
  AND CAST(i.economic_date AS TEXT)<=$9
