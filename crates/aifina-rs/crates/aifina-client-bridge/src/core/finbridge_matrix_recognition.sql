SELECT r.book_code||'/'||r.recognized_minor||'/'||d.code||'/'||c.code||'/'||p.base_amount_minor||'/'||p.nu_amount_minor
FROM finbridge_recognition r
JOIN fin_journal_entry j ON j.org_id=r.org_id AND j.posting_group_id=r.posting_group_id
 AND (j.book_code=r.book_code OR (j.book_code='RSBU' AND r.book_code='NU'))
JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
JOIN fin_account_version d ON d.org_id=j.org_id AND d.id=p.debit_account_ver_id
JOIN fin_account_version c ON c.org_id=j.org_id AND c.id=p.credit_account_ver_id
ORDER BY 1
