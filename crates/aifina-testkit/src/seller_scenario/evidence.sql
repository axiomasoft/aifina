WITH ledger AS (SELECT j.book_code,d.code AS dr,c.code AS cr,p.base_amount_minor AS amt,p.nu_amount_minor AS nu
        FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
        JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
        JOIN fin_account_version d ON d.org_id=j.org_id AND d.id=p.debit_account_ver_id
        JOIN fin_account_version c ON c.org_id=j.org_id AND c.id=p.credit_account_ver_id
        WHERE j.org_id='{org}' AND j.document_id='{doc}' AND j.functional_currency='RUB')
    SELECT book_code||':'||dr||'/'||cr||':'||amt||':'||nu AS fact FROM ledger
    UNION ALL SELECT 'sale:'||b.kvo_code||':'||b.sales_gross_minor||':'||b.vat_22_minor||':'||b.vat_5_minor
        FROM ru_vat_sales_book b JOIN mkt_seller_report r ON r.org_id=b.org_id AND r.journal_entry_id=b.source_entry_id
        WHERE b.org_id='{org}' AND b.currency_code='RUB' AND b.vat_period='2026-Q2' AND r.document_id='{doc}'
    UNION ALL SELECT 'cost:'||l.orig_cost_minor||':'||c.cost_minor||':'||l.remaining_cost_minor||':'||l.remaining_qty_micro
        FROM inv_cost_lot_state l JOIN inv_cost_consumption c ON c.org_id=l.org_id AND c.lot_id=l.id
        JOIN mkt_seller_report_line a ON a.org_id=l.org_id AND a.origin_consumption_id=c.id
        WHERE l.org_id='{org}' AND c.take_qty_micro=1000000 AND l.currency='RUB'
    UNION ALL SELECT 'book:'||entry_category||':'||operation_date||':'||income_gr4_minor||':'||expense_gr5_minor FROM ru_usn_kudir_entry WHERE org_id='{org}'
    UNION ALL SELECT 'purchase:'||kvo_code||':'||purchase_gross_minor||':'||deductible_vat_minor FROM ru_vat_purchase_book WHERE org_id='{org}'
    UNION ALL SELECT 'tax:'||entry_kind||':'||sign||':'||base_amount_minor||':'||tax_amount_minor FROM tax_ledger_entry t JOIN tax_event e ON e.org_id=t.org_id AND e.id=t.event_id
        WHERE e.org_id='{org}' AND e.source_doc_id='{doc}' AND t.currency_code='RUB'
    UNION ALL SELECT 'election:'||(json(settings) ->> 'taxRegimeCode') FROM core_organization WHERE id='{org}' AND json(settings) ->> 'taxRegimeCode' IS NOT NULL
    UNION ALL SELECT 'events:'||count(*) FROM tax_event WHERE org_id='{org}' AND source_doc_type='SELLER_REPORT'
    UNION ALL SELECT 'adjustment:'||p.base_amount_minor FROM mkt_reward_netting_period r
        JOIN fin_entry_seal s ON s.org_id=r.org_id AND s.entry_id=r.trueup_journal_entry_id
        JOIN fin_journal_corr_pair p ON p.org_id=s.org_id AND p.entry_id=s.entry_id
        JOIN tax_event t ON t.org_id=r.org_id AND t.id=r.tax_event_id
        WHERE r.org_id='{org}' AND r.upd_period_key='2026-05' AND r.seller_cabinet_id='{CAB}' AND p.book_code='RSBU'
    UNION ALL SELECT 'weeks:'||count(*)||':'||sum(b.sales_gross_minor)||':'||sum(b.vat_22_minor+b.vat_5_minor)
        FROM ru_vat_sales_book b JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.source_entry_id
        WHERE b.org_id='{org}' AND j.occurred_on LIKE '2026-05-%' AND b.kvo_code='26' HAVING count(*)>0
    UNION ALL SELECT 'inbox:'||reason||':'||status FROM sync_inbox WHERE org_id='{org}' AND item_type='DISCREPANCY_ALERT'
    UNION ALL SELECT 'links:'||count(*) FROM mkt_payout_reconciliation WHERE org_id='{org}'
        UNION ALL
    SELECT book_code||':76.09='||sum(CASE WHEN dr='76.09' THEN amt WHEN cr='76.09' THEN -amt ELSE 0 END) FROM ledger GROUP BY book_code
    UNION ALL SELECT 'purchase01='||coalesce(sum(purchase_gross_minor),0)||'/'||coalesce(sum(deductible_vat_minor),0)
        FROM ru_vat_purchase_book WHERE org_id='{org}' AND kvo_code='01'
    UNION ALL SELECT 'columns4/5='||coalesce(sum(income_gr4_minor),0)||'/'||coalesce(sum(expense_gr5_minor),0)
        FROM ru_usn_kudir_entry WHERE org_id='{org}' AND operation_date LIKE '2026-04-%'
    UNION ALL SELECT j.book_code||':'||CASE WHEN j.is_red_storno THEN 'reversal' ELSE 'posting' END
      ||':'||count(DISTINCT j.posting_group_id)||':'||count(DISTINCT j.id)||':'||count(*)
      ||':'||sum(CASE WHEN d.code='76.09' AND c.code='91.01' THEN p.base_amount_minor ELSE 0 END)
      ||':'||sum(CASE WHEN d.code='44.01' AND c.code='60.01' THEN p.base_amount_minor ELSE 0 END)
      FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
      JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
      JOIN fin_account_version d ON d.org_id=j.org_id AND d.id=p.debit_account_ver_id
      JOIN fin_account_version c ON c.org_id=j.org_id AND c.id=p.credit_account_ver_id
      WHERE j.org_id='{org}' AND j.occurred_on LIKE '2026-05-%' AND j.functional_currency='RUB'
      GROUP BY j.book_code, j.is_red_storno ORDER BY 1
