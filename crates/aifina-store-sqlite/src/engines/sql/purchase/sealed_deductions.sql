SELECT b.currency_code, b.deductible_vat_minor, e.functional_currency,
       CAST(SUM(l.amount_minor) FILTER (WHERE l.side = 'debit') AS BIGINT) AS debit_minor,
       CAST(SUM(l.base_amount_minor) FILTER (WHERE l.side = 'debit') AS BIGINT) AS base_minor,
       MAX(CASE WHEN l.currency = b.currency_code
                  AND l.amount_minor >= 0 AND l.base_amount_minor >= 0
                  AND COALESCE(c.cum_amount_minor, 0) = 0 AND COALESCE(c.cum_base_minor, 0) = 0
                THEN 0 ELSE 1 END) AS invalid_leg,
       EXISTS (
           SELECT 1 FROM ru_vat_purchase_book other
           WHERE other.org_id = b.org_id AND other.source_entry_id = b.source_entry_id
             AND other.id <> b.id
       ) AS reused
FROM ru_vat_purchase_book b
LEFT JOIN fin_entry_seal s ON s.org_id = b.org_id AND s.entry_id = b.source_entry_id
LEFT JOIN fin_journal_entry e ON e.org_id = s.org_id AND e.id = s.entry_id AND e.book_code = 'RSBU'
     AND (e.document_id IS NULL OR e.document_id = $3) AND b.filing_unit_id = $4
LEFT JOIN fin_journal_line l ON l.org_id = e.org_id AND l.entry_id = e.id AND l.book_code = e.book_code
LEFT JOIN fin_storno_ceiling c ON c.org_id = l.org_id AND c.orig_line_id = l.id
WHERE b.org_id = $1 AND b.vat_invoice_id = $2
GROUP BY b.org_id, b.id, b.source_entry_id, b.currency_code, b.deductible_vat_minor, e.functional_currency
