SELECT e.book_code,da.code,ca.code,p.base_amount_minor
FROM finbridge_inbox_fact f
JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id AND m.org_id=f.org_id AND m.source_fact_ref=f.source_fact_ref
JOIN fin_journal_entry e ON e.org_id=m.org_id AND e.posting_group_id=m.posting_group_id
JOIN fin_entry_seal seal ON seal.org_id=e.org_id AND seal.entry_id=e.id
JOIN fin_journal_corr_pair p ON p.org_id=e.org_id AND p.entry_id=e.id AND p.book_code=e.book_code
JOIN fin_account_version da ON da.org_id=p.org_id AND da.id=p.debit_account_ver_id
JOIN fin_account_version ca ON ca.org_id=p.org_id AND ca.id=p.credit_account_ver_id
JOIN fin_journal_line dl ON dl.org_id=e.org_id AND dl.entry_id=e.id AND dl.line_no=p.debit_line_no
JOIN fin_journal_line cl ON cl.org_id=e.org_id AND cl.entry_id=e.id AND cl.line_no=p.credit_line_no
JOIN finbridge_posting_provenance dp ON dp.tenant_id=m.tenant_id AND dp.org_id=m.org_id AND dp.source_fact_ref=m.source_fact_ref
  AND dp.posting_group_id=m.posting_group_id AND dp.entry_id=e.id AND dp.line_id=dl.id
JOIN finbridge_posting_provenance cp ON cp.tenant_id=dp.tenant_id AND cp.org_id=dp.org_id AND cp.source_fact_ref=dp.source_fact_ref
  AND cp.posting_group_id=dp.posting_group_id AND cp.entry_id=e.id AND cp.line_id=cl.id
WHERE f.source_fact_ref=?1 AND cp.cursor_seq=dp.cursor_seq AND cp.effect_version=dp.effect_version
  AND dl.side='debit' AND cl.side='credit' AND dl.currency='RUB' AND cl.currency='RUB'
  AND dl.amount_minor=p.base_amount_minor AND cl.amount_minor=dl.amount_minor
