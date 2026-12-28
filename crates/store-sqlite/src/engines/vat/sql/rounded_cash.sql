SELECT i.id, j.id AS entry_id, h.number, i.orig_bu_base_minor AS reporting_gross,
       j.functional_currency, i.vat_rate_num, i.vat_rate_den, i.vat_rounding_mode,
       i.vat_rate_code
FROM fin_open_item i
JOIN cat_contract ct ON ct.org_id=i.org_id AND ct.id=i.contract_id AND ct.party_id=i.party_id AND ct.currency=i.currency
JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id
    AND h.party_id=i.party_id AND h.contract_id=i.contract_id AND h.currency=i.currency
    AND h.total_minor=i.orig_amount_minor AND h.total_tax_minor=0 AND h.economic_date=i.economic_date
JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id
    AND j.document_id=h.id AND j.economic_date=h.economic_date AND j.book_code=i.book_code
JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id AND p.book_code=j.book_code
JOIN fin_journal_line d ON d.org_id=p.org_id AND d.entry_id=p.entry_id AND d.line_no=p.debit_line_no
JOIN fin_journal_line c ON c.org_id=p.org_id AND c.entry_id=p.entry_id AND c.line_no=p.credit_line_no
JOIN fin_account_version dr ON dr.org_id=p.org_id AND dr.id=p.debit_account_ver_id AND dr.id=d.account_version_id
JOIN fin_account_version cr ON cr.org_id=p.org_id AND cr.id=p.credit_account_ver_id AND cr.id=c.account_version_id
WHERE i.org_id=$1 AND i.source_document_id=$2 AND i.party_id=$3 AND i.contract_id=$4
  AND i.book_code='RSBU' AND i.item_kind='AR_ADVANCE' AND i.vat_entry_id IS NULL
  AND i.orig_vat_minor=0 AND i.orig_amount_minor=$5 AND i.currency=$6
  AND i.open_vat_minor=0 AND i.vat_subaccount_code='76.АВ'
  AND ((i.status='OPEN' AND i.open_amount_minor=i.orig_amount_minor AND i.open_bu_base_minor=i.orig_bu_base_minor)
       OR EXISTS (SELECT 1 FROM ru_vat_advance_ledger al WHERE al.org_id=i.org_id AND al.open_item_id=i.id))
  AND i.economic_date=$7 AND h.status='POSTED' AND h.posted_at<=$8 AND i.created_at<=$8
  AND j.entry_kind='regular' AND NOT j.is_red_storno AND j.reversal_of_id IS NULL
  AND j.idempotency_key=$9 AND j.posted_at<=$8 AND seal.sealed_at<=$8
  AND j.posting_group_id=$10 AND j.id=$11 AND dr.code=$12 AND cr.code='62.02'
  AND p.base_amount_minor=i.orig_bu_base_minor AND p.base_amount_minor>0
  AND d.side='debit' AND c.side='credit' AND NOT d.is_red_storno AND NOT c.is_red_storno
  AND d.book_code=j.book_code AND c.book_code=j.book_code
  AND d.party_id=i.party_id AND c.party_id=i.party_id AND d.contract_id=i.contract_id AND c.contract_id=i.contract_id
  AND d.currency=i.currency AND c.currency=i.currency AND d.amount_minor=$5 AND c.amount_minor=$5
  AND d.base_amount_minor=p.base_amount_minor AND c.base_amount_minor=p.base_amount_minor
  AND NOT EXISTS (SELECT 1 FROM fin_journal_corr_pair other WHERE other.org_id=p.org_id AND other.entry_id=p.entry_id AND other.id<>p.id)
  AND NOT EXISTS (SELECT 1 FROM fin_open_item other WHERE other.org_id=i.org_id AND other.source_document_id=h.id
                  AND other.book_code='RSBU' AND other.item_kind='AR_ADVANCE' AND other.id<>i.id)
