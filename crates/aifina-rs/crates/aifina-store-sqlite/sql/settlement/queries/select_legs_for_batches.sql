SELECT
    l.id, l.org_id, l.batch_id, l.leg_no, l.open_item_id, l.leg_role,
    l.delta_amount_minor, l.delta_bu_base_minor, l.delta_nu_base_minor,
    l.delta_vat_minor, l.created_at, oi.currency, e.functional_currency
FROM fin_settlement_leg l
JOIN fin_open_item oi ON oi.org_id = l.org_id AND oi.id = l.open_item_id
JOIN fin_settlement_batch b ON b.org_id = l.org_id AND b.id = l.batch_id
JOIN fin_journal_entry e ON e.org_id = b.org_id AND e.id = b.clearing_entry_id
WHERE l.org_id = ?1 AND l.batch_id IN (SELECT value FROM json_each(?2))
ORDER BY l.batch_id COLLATE BINARY ASC, l.leg_no ASC;
