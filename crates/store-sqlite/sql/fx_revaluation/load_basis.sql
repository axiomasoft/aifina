WITH ranked_src AS (
    SELECT
        l.org_id,
        l.entry_id,
        l.account_version_id,
        l.direction_id,
        l.article_id,
        ROW_NUMBER() OVER (
            PARTITION BY l.org_id, l.entry_id
            ORDER BY
                CASE
                    WHEN av.reporting_role IN ('receivable_asset', 'payable_liability') THEN 0
                    WHEN av.fx_reval_mode <> 'none' THEN 1
                    ELSE 2
                END ASC,
                l.line_no ASC
        ) AS rn
    FROM fin_journal_line l
    JOIN fin_account_version av
      ON av.org_id = l.org_id AND av.id = l.account_version_id
    WHERE l.org_id = ?1
)
SELECT
    oi.id, oi.org_id, oi.book_code, oi.item_kind, oi.party_id, oi.contract_id,
    oi.agency_principal_party_id, oi.source_document_id, oi.source_entry_id, oi.vat_entry_id,
    oi.economic_date, oi.currency, oi.fx_settlement_mode, oi.orig_amount_minor, oi.open_amount_minor,
    oi.orig_bu_base_minor, oi.open_bu_base_minor, oi.orig_nu_base_minor, oi.open_nu_base_minor,
    oi.vat_rate_code, oi.vat_rate_num, oi.vat_rate_den, oi.vat_rounding_mode, oi.vat_subaccount_code,
    oi.orig_vat_minor, oi.open_vat_minor, oi.advance_vat_invoice_id, oi.status, oi.created_at, oi.updated_at,
    e.functional_currency,
    src.account_version_id,
    src.direction_id,
    src.article_id
FROM fin_open_item oi
JOIN fin_journal_entry e
  ON e.org_id = oi.org_id AND e.id = oi.source_entry_id
JOIN ranked_src src
  ON src.org_id = oi.org_id AND src.entry_id = oi.source_entry_id AND src.rn = 1
WHERE oi.org_id = ?1
  AND oi.book_code = ?2
  AND oi.status = 'OPEN'
  AND oi.open_amount_minor > 0
  AND oi.economic_date <= ?3
  AND (?4 IS NULL OR oi.id = ?4)
ORDER BY oi.economic_date ASC, oi.id ASC;
