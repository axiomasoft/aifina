SELECT j.id, r.rule_jcs AS rule
FROM fin_journal_entry j
JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id AND p.book_code=j.book_code
JOIN fin_journal_line d ON d.org_id=p.org_id AND d.entry_id=p.entry_id AND d.line_no=p.debit_line_no
JOIN fin_journal_line c ON c.org_id=p.org_id AND c.entry_id=p.entry_id AND c.line_no=p.credit_line_no
JOIN fin_account_version dr ON dr.org_id=p.org_id AND dr.id=p.debit_account_ver_id
JOIN fin_account_version cr ON cr.org_id=p.org_id AND cr.id=p.credit_account_ver_id
JOIN tax_rule r ON r.org_id=j.org_id AND r.id=$9 AND r.pack_install_id=$10
WHERE j.org_id=$1 AND j.document_id=$2 AND j.posted_at<=$3 AND s.sealed_at<=$3
  AND j.id=$4 AND j.posting_group_id=$5 AND j.book_code='RSBU'
  AND j.entry_kind='regular' AND NOT j.is_red_storno AND j.reversal_of_id IS NULL
  AND dr.code=$6 AND cr.code='62.02' AND p.base_amount_minor=$7 AND p.base_amount_minor>0
  AND j.functional_currency=$8 AND d.currency=$8 AND c.currency=$8
  AND d.account_version_id=dr.id AND c.account_version_id=cr.id
  AND d.book_code=j.book_code AND c.book_code=j.book_code
  AND d.side='debit' AND c.side='credit' AND NOT d.is_red_storno AND NOT c.is_red_storno
  AND d.amount_minor=$7 AND c.amount_minor=$7
  AND r.valid_from<=$11 AND (r.valid_to IS NULL OR r.valid_to>$11)
  AND r.recorded_at<=$3 AND (r.superseded_at IS NULL OR r.superseded_at>$3)
