WITH movements(document, statutory_debit, statutory_credit, mgmt_debit, mgmt_credit, minor) AS (
    VALUES ('FB-1','51','62.02','M.CASH','M.ADV_IN',1),
           ('FB-2','57.03','62.02','M.CASH_IN_TRANSIT','M.ADV_IN',122),
           ('FB-2','76.АВ','68.02','M.VAT_REC','M.VAT_PAY',22),
           ('SHIP-1','62.01',CASE WHEN ?1 THEN '98.01' ELSE '90.01.1' END,'M.AR',
               CASE WHEN ?1 THEN 'M.DEFERRED_REV' ELSE 'M.REV' END,123),
           ('SHIP-1',CASE WHEN ?1 THEN '98.01' ELSE '90.03' END,'68.02',
               CASE WHEN ?1 THEN 'M.DEFERRED_REV' ELSE 'M.REV' END,'M.VAT_PAY',22),
           ('RF-1','62.02','51','M.ADV_IN','M.CASH',1),
           ('RF-2','62.02','57.03','M.ADV_IN','M.CASH_IN_TRANSIT',122),
           ('RF-2','68.02','76.АВ','M.VAT_PAY','M.VAT_REC',22)
), expected AS (
    SELECT document,'RSBU',statutory_debit,statutory_credit,minor FROM movements
    UNION ALL SELECT document,'MGMT',mgmt_debit,mgmt_credit,minor FROM movements
), actual AS (
    SELECT h.number,j.book_code,debit.code,credit.code,p.base_amount_minor
    FROM finbridge_inbox_fact f
    JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id
    JOIN doc_header h ON h.org_id=j.org_id AND h.id=j.document_id
    JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
    JOIN fin_account_version dv ON dv.org_id=p.org_id AND dv.id=p.debit_account_ver_id
    JOIN fin_account_version cv ON cv.org_id=p.org_id AND cv.id=p.credit_account_ver_id
    JOIN fin_account debit ON debit.org_id=dv.org_id AND debit.id=dv.account_id AND debit.book_scope=j.book_code
    JOIN fin_account credit ON credit.org_id=cv.org_id AND credit.id=cv.account_id AND credit.book_scope=j.book_code
    WHERE f.fact_kind IN ('payment.captured','invoice.issued','refund.succeeded')
)
SELECT COUNT(*) FROM (SELECT * FROM expected EXCEPT SELECT * FROM actual)
