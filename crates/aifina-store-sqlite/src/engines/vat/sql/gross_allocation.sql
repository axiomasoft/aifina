SELECT l.id AS leg, -l.delta_amount_minor AS gross, -l.delta_bu_base_minor AS base_gross,
       i.currency, j.functional_currency, h.number, h.economic_date, h.id AS payment_doc, cash.idempotency_key AS source_ref, a.line_5_payment_docs_jcs AS payment_docs
FROM fin_settlement_batch b
JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id AND l.leg_role='CREDIT_SETTLEMENT'
JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id AND i.book_code=b.book_code
JOIN ru_vat_advance_ledger al ON al.org_id=i.org_id AND al.open_item_id=i.id AND al.party_id=i.party_id
JOIN ru_vat_invoice a ON a.org_id=al.org_id AND a.id=al.vat_invoice_id AND a.invoice_kind='ADVANCE_ASCHF'
JOIN tax_event e ON e.org_id=a.org_id AND e.id=a.tax_event_id AND e.source_doc_id=i.source_document_id
JOIN doc_header h ON h.org_id=i.org_id AND h.id=i.source_document_id
    AND h.party_id=i.party_id AND h.contract_id=i.contract_id AND h.total_minor=i.orig_amount_minor AND h.total_tax_minor=0
JOIN fin_journal_entry cash ON cash.org_id=i.org_id AND cash.id=i.source_entry_id AND cash.document_id=h.id AND cash.book_code=i.book_code
JOIN ru_vat_sales_book sales ON sales.org_id=a.org_id AND sales.vat_invoice_id=a.id AND sales.source_entry_id=cash.id
    AND sales.kvo_code='02' AND sales.allocation_key=cash.idempotency_key AND sales.filing_unit_id=e.filing_unit_id
JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id AND j.book_code=b.book_code
JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id
JOIN fin_settlement_leg s ON s.org_id=b.org_id AND s.batch_id=b.id AND s.leg_role='DEBIT_OBLIGATION'
JOIN fin_open_item d ON d.org_id=s.org_id AND d.id=s.open_item_id AND d.book_code=b.book_code
WHERE b.org_id=$1 AND b.id=$2 AND i.id=$3 AND i.party_id=$4 AND i.contract_id=$5 AND d.source_document_id=$6
  AND a.counterparty_id=i.party_id AND a.vat_minor=0 AND a.gross_minor=i.orig_amount_minor
  AND i.currency=a.currency_code AND i.currency=al.currency_code
  AND b.batch_kind='CLEARING' AND b.book_code='RSBU' AND NOT j.is_red_storno AND j.reversal_of_id IS NULL
  AND b.created_at<=$7 AND l.created_at<=$7 AND s.created_at<=$7 AND seal.sealed_at<=$7 AND j.posted_at<=$7
  AND a.id=$8 AND e.filing_unit_id=$9 AND e.event_status='COMMITTED' AND e.taxability_reason='TAXABLE'
  AND al.orig_vat_minor=0 AND al.open_vat_minor=0 AND i.orig_vat_minor=0 AND i.vat_entry_id IS NULL
  AND i.item_kind='AR_ADVANCE' AND l.delta_vat_minor=0 AND l.delta_amount_minor<0 AND l.delta_bu_base_minor<0
  AND -l.delta_amount_minor<=i.orig_amount_minor AND -l.delta_bu_base_minor<=i.orig_bu_base_minor
  AND d.party_id=i.party_id AND d.contract_id=i.contract_id AND d.item_kind='AR_INVOICE' AND s.delta_amount_minor<0
  AND NOT EXISTS (SELECT 1 FROM fin_settlement_leg x WHERE x.org_id=b.org_id AND x.batch_id=b.id
                  AND x.leg_role='DEBIT_OBLIGATION' AND x.id<>s.id)
  AND NOT EXISTS (SELECT 1 FROM fin_settlement_batch rev WHERE rev.org_id=b.org_id AND rev.reversal_of_batch_id=b.id)
  AND NOT EXISTS (SELECT 1 FROM fin_settlement_leg x JOIN fin_open_item xi ON xi.org_id=x.org_id AND xi.id=x.open_item_id
                  WHERE x.org_id=b.org_id AND x.batch_id=b.id AND x.leg_role='CREDIT_SETTLEMENT'
                  AND (xi.book_code<>b.book_code OR xi.party_id<>d.party_id OR xi.contract_id<>d.contract_id
                       OR xi.item_kind<>'AR_ADVANCE' OR x.delta_amount_minor>=0))
  AND NOT EXISTS (SELECT 1 FROM fin_settlement_batch other WHERE other.org_id=b.org_id AND other.id<>b.id
                  AND other.batch_kind='CLEARING' AND other.clearing_entry_id=j.id)
  AND ((b.vat_deduction_entry_id IS NULL) = (NOT EXISTS (SELECT 1 FROM fin_settlement_leg x WHERE x.org_id=b.org_id
           AND x.batch_id=b.id AND x.leg_role='CREDIT_SETTLEMENT' AND x.delta_vat_minor<0)))
  AND NOT EXISTS (SELECT 1 FROM fin_settlement_leg x JOIN fin_open_item xi ON xi.org_id=x.org_id AND xi.id=x.open_item_id
      WHERE x.org_id=b.org_id AND x.batch_id=b.id AND x.leg_role='CREDIT_SETTLEMENT' AND x.delta_vat_minor<0
        AND NOT EXISTS (SELECT 1 FROM fin_journal_entry ve JOIN fin_entry_seal vs ON vs.org_id=ve.org_id AND vs.entry_id=ve.id
          JOIN fin_journal_line vl ON vl.org_id=ve.org_id AND vl.entry_id=ve.id AND vl.book_code=ve.book_code
          JOIN fin_account_version av ON av.org_id=vl.org_id AND av.id=vl.account_version_id
          WHERE ve.org_id=b.org_id AND ve.id=b.vat_deduction_entry_id AND ve.book_code=b.book_code AND vs.sealed_at<=$7
          AND ve.posted_at<=$7 AND ve.document_id=j.document_id AND ve.reversal_of_id IS NULL
          AND vl.base_amount_minor>=0 AND NOT vl.is_red_storno AND vl.party_id=xi.party_id AND vl.contract_id=xi.contract_id
          AND EXISTS (SELECT 1 FROM fin_journal_corr_pair vp JOIN fin_account_version da
                ON da.org_id=vp.org_id AND da.id=vp.debit_account_ver_id
                WHERE vp.org_id=vl.org_id AND vp.entry_id=vl.entry_id AND vp.credit_line_no=vl.line_no
                AND vp.credit_account_ver_id=vl.account_version_id AND da.code='68.02')
          AND NOT ve.is_red_storno AND vl.side='credit' AND vl.amount_minor=-x.delta_vat_minor AND vl.currency=xi.currency
          AND av.code=xi.vat_subaccount_code AND (vl.open_item_id=xi.id OR (vl.open_item_id IS NULL AND
              1=(SELECT COUNT(*) FROM fin_settlement_leg k WHERE k.org_id=b.org_id AND k.batch_id=b.id AND k.delta_vat_minor<0)))))
  AND b.expected_legs-1=(SELECT COUNT(*) FROM fin_settlement_leg x WHERE x.org_id=b.org_id
                         AND x.batch_id=b.id AND x.leg_role='CREDIT_SETTLEMENT')
  AND EXISTS (SELECT 1 FROM fin_settlement_leg terminal WHERE terminal.org_id=b.org_id AND terminal.batch_id=b.id
              AND terminal.leg_no=b.expected_legs AND terminal.created_at<=$7)
  AND (SELECT SUM(dr.amount_minor) FROM fin_journal_line dr JOIN fin_account_version da
       ON da.org_id=dr.org_id AND da.id=dr.account_version_id
       WHERE dr.org_id=j.org_id AND dr.entry_id=j.id AND dr.book_code=j.book_code AND dr.side='debit'
         AND NOT dr.is_red_storno AND da.code='62.02' AND dr.currency=i.currency AND dr.party_id=i.party_id AND dr.contract_id=i.contract_id)
      = (SELECT -SUM(x.delta_amount_minor) FROM fin_settlement_leg x JOIN fin_open_item xi ON xi.org_id=x.org_id AND xi.id=x.open_item_id
         WHERE x.org_id=b.org_id AND x.batch_id=b.id AND x.leg_role='CREDIT_SETTLEMENT' AND xi.currency=i.currency)
  AND (SELECT SUM(p.base_amount_minor) FROM fin_journal_corr_pair p
       JOIN fin_journal_line dr ON dr.org_id=p.org_id AND dr.entry_id=p.entry_id AND dr.line_no=p.debit_line_no
       JOIN fin_account_version da ON da.org_id=p.org_id AND da.id=p.debit_account_ver_id AND da.id=dr.account_version_id
       JOIN fin_journal_line cr ON cr.org_id=p.org_id AND cr.entry_id=p.entry_id AND cr.line_no=p.credit_line_no
       JOIN fin_account_version ca ON ca.org_id=p.org_id AND ca.id=p.credit_account_ver_id AND ca.id=cr.account_version_id
       WHERE p.org_id=j.org_id AND p.entry_id=j.id AND p.book_code=j.book_code AND p.base_amount_minor>0
         AND dr.side='debit' AND cr.side='credit' AND da.code='62.02' AND ca.code='62.01'
         AND dr.party_id=i.party_id AND dr.contract_id=i.contract_id AND cr.party_id=d.party_id AND cr.contract_id=d.contract_id)
      = (SELECT -SUM(x.delta_bu_base_minor) FROM fin_settlement_leg x
         WHERE x.org_id=b.org_id AND x.batch_id=b.id AND x.leg_role='CREDIT_SETTLEMENT')
