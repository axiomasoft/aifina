SELECT COUNT(*) FROM fin_settlement_batch b JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id
JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id
JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id AND j.book_code='RSBU'
JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id AND f.fact_kind='write_off.recorded'
JOIN finbridge_fact_posting_group obs ON obs.org_id=f.org_id AND obs.source_fact_ref=f.source_fact_ref
    AND obs.posting_group_id=b.write_off_reason->>'observationGroupId' AND obs.posting_group_id<>j.posting_group_id
WHERE b.batch_kind='WRITE_OFF' AND b.expected_legs=1 AND b.vat_deduction_entry_id IS NULL
  AND i.open_amount_minor=0 AND i.status='WRITTEN_OFF' AND l.delta_vat_minor=0 AND l.delta_amount_minor=-610000
  AND b.write_off_reason->>'invoiceFactRef'=?1 AND b.write_off_reason->>'sourceFactRef'=f.source_fact_ref
  AND b.write_off_reason->>'observeFrom'='2026-04-07' AND b.write_off_reason->>'observeUntil'='2031-04-07'
