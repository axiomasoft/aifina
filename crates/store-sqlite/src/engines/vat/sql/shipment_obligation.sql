SELECT j.id, h.number
FROM fin_open_item i JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id
JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id AND j.document_id=h.id AND j.book_code=i.book_code
JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id AND p.book_code=j.book_code
JOIN fin_journal_line d ON d.org_id=p.org_id AND d.entry_id=p.entry_id AND d.line_no=p.debit_line_no AND d.book_code=j.book_code
JOIN fin_journal_line c ON c.org_id=p.org_id AND c.entry_id=p.entry_id AND c.line_no=p.credit_line_no AND c.book_code=j.book_code
JOIN fin_account_version av ON av.org_id=d.org_id AND av.id=d.account_version_id AND av.id=p.debit_account_ver_id
JOIN fin_account_version cv ON cv.org_id=c.org_id AND cv.id=c.account_version_id AND cv.id=p.credit_account_ver_id
WHERE i.org_id=$1 AND i.source_document_id=$2 AND i.item_kind='AR_INVOICE' AND i.book_code='RSBU'
  AND i.party_id=$3 AND i.contract_id=$4 AND h.party_id=i.party_id AND h.contract_id=i.contract_id
  AND i.economic_date=h.economic_date AND j.economic_date=h.economic_date AND h.status='POSTED'
  AND h.total_tax_minor=0 AND i.orig_amount_minor=$5 AND i.currency=$6 AND h.currency=i.currency AND h.total_minor=$5
  AND j.functional_currency=$7 AND p.base_amount_minor=i.orig_bu_base_minor AND i.orig_bu_base_minor=$9
  AND seal.sealed_at<=$8 AND j.posted_at<=$8 AND h.posted_at<=$8 AND i.created_at<=$8 AND j.entry_kind='regular'
  AND NOT j.is_red_storno AND j.reversal_of_id IS NULL AND av.code='62.01' AND cv.code IN ('90.01.1','98.01')
  AND d.side='debit' AND c.side='credit' AND NOT d.is_red_storno AND NOT c.is_red_storno
  AND d.currency=i.currency AND c.currency=i.currency AND d.amount_minor=$5 AND c.amount_minor=$5
  AND d.base_amount_minor=p.base_amount_minor AND c.base_amount_minor=p.base_amount_minor
  AND d.party_id=i.party_id AND d.contract_id=i.contract_id
  AND NOT EXISTS (SELECT 1 FROM fin_open_item x WHERE x.org_id=i.org_id AND x.source_document_id=h.id
                 AND x.book_code=i.book_code AND x.item_kind='AR_INVOICE' AND x.id<>i.id)
