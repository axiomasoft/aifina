SELECT b.id AS batch,j.id AS entry,j.document_id AS document,d.open_item_id AS debt
FROM finbridge_inbox_fact f
JOIN fin_journal_entry j ON j.org_id=f.org_id AND j.posting_group_id=f.posting_group_id AND j.book_code='RSBU'
JOIN fin_settlement_batch b ON b.org_id=j.org_id AND b.clearing_entry_id=j.id AND b.batch_kind='CLEARING'
JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id AND l.leg_role='CREDIT_SETTLEMENT'
JOIN fin_settlement_leg d ON d.org_id=b.org_id AND d.batch_id=b.id AND d.leg_role='DEBIT_OBLIGATION'
WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3 AND f.fact_kind='allocation.applied'
  AND j.economic_date<=$7 AND b.expected_legs=2 AND l.open_item_id=$4 AND l.delta_amount_minor=-$5 AND l.delta_vat_minor=-$6
  AND NOT EXISTS (SELECT 1 FROM fin_settlement_batch r WHERE r.org_id=b.org_id AND r.reversal_of_batch_id=b.id)
